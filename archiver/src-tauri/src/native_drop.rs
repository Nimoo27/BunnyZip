//! Windows 原生文件拖放（替代 wry 的 DragDropController）。
//!
//! 背景（对应上游 wry #1639 / #1638 结论，本机也已实测复现）：
//! - 光标实际落在 `Chrome_RenderWidgetHostHWND`，属主是 WebView2 浏览器进程（与主程序不同 pid）；
//! - OLE 命中查找只在「同一进程」内向上找已注册的 IDropTarget，注册在宿主窗口上的 target 收不到；
//! - `Chrome_WidgetWin_1` 稍后 reparent、`Chrome_RenderWidgetHostHWND` 稍后创建，
//!   wry 只在启动时枚举一次子窗口，导致真正的落点没注册上；
//! - 同时 wry 调用 `SetAllowExternalDrop(false)` 关掉了 WebView2 自身接收，最终两边都不收。
//!
//! 方案：
//! 1. `tauri.conf.json` 中 main 窗口 `dragDropEnabled: false`，不让 wry 接管；
//! 2. 关闭 WebView2 自身外部拖放（`SetAllowExternalDrop(false)`），避免抢占；
//! 3. 在主线程用 `SetWinEventHook`（CREATE / SHOW / PARENTCHANGE）+ 多次延迟补扫，
//!    把自定义 `IDropTarget` 注册到主窗口所有后代 HWND（含跨进程渲染窗口）与根窗口上；
//! 4. 发出与 Tauri `emit_to_webview` 完全一致的 `tauri://drag-enter/over/drop/leave`，
//!    前端现有 `onDragDropEvent` 无需改动。

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ffi::OsString,
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    ptr,
    sync::atomic::{AtomicBool, Ordering},
};

use tauri::{AppHandle, Emitter, EventTarget, Manager, WebviewWindow};
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Controller4;
use windows::core::{implement, BOOL, Interface, Ref};
use windows::Win32::{
    Foundation::{HWND, LPARAM, POINT, POINTL},
    Graphics::Gdi::ScreenToClient,
    System::{
        Com::{CoTaskMemFree, DVASPECT_CONTENT, FORMATETC, IDataObject, TYMED_HGLOBAL},
        Ole::{
            CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE, IDropTarget, IDropTarget_Impl,
            RegisterDragDrop, ReleaseStgMedium, RevokeDragDrop,
        },
        SystemServices::MODIFIERKEYS_FLAGS,
    },
    UI::{
        Accessibility::{SetWinEventHook, HWINEVENTHOOK},
        Shell::{
            DragFinish, DragQueryFileW, HDROP, IShellItemArray, SHCreateShellItemArrayFromDataObject,
            SIGDN_FILESYSPATH,
        },
        WindowsAndMessaging::{EnumChildWindows, GetAncestor, IsWindow, GA_ROOT},
    },
};

/// 正在从本程序向外拖出文件（dragout.rs）：此期间本窗口自己的 IDropTarget 必须拒收，
/// 否则拖回压缩包窗口会误触发「拖入打开」逻辑、并把拖放效果变成 COPY 造成回灌。
static DRAGOUT_ACTIVE: AtomicBool = AtomicBool::new(false);

pub fn set_dragout_active(on: bool) {
    DRAGOUT_ACTIVE.store(on, Ordering::SeqCst);
}

thread_local! {
    static ROOT_HWND: Cell<Option<HWND>> = const { Cell::new(None) };
    static IN_WALK: Cell<bool> = const { Cell::new(false) };
    static TARGETS: RefCell<HashMap<isize, IDropTarget>> = RefCell::new(HashMap::new());
    static WALK_LIST: RefCell<Vec<HWND>> = const { RefCell::new(Vec::new()) };
    static APP_HANDLE: RefCell<Option<AppHandle>> = const { RefCell::new(None) };
}

#[derive(Clone, serde::Serialize)]
struct Pos {
    x: f64,
    y: f64,
}

#[derive(Clone, serde::Serialize)]
struct DragPayload {
    #[serde(skip_serializing_if = "Option::is_none")]
    paths: Option<Vec<String>>,
    position: Pos,
}

/// 读取 IDataObject 中的文件路径；`is_drop=true` 时用 DragFinish 释放 HDROP，否则 ReleaseStgMedium。
unsafe fn read_paths(
    data_obj: Ref<'_, IDataObject>,
    is_drop: bool,
    mut cb: impl FnMut(PathBuf),
) -> bool {
    let Some(obj) = data_obj.as_ref() else {
        return false;
    };
    let fmt = FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    if let Ok(mut medium) = unsafe { obj.GetData(&fmt) } {
        let hdrop = HDROP(medium.u.hGlobal.0 as _);
        let count = unsafe { DragQueryFileW(hdrop, 0xFFFF_FFFF, None) };
        for i in 0..count {
            let n = unsafe { DragQueryFileW(hdrop, i, None) } as usize;
            let mut buf = vec![0u16; n + 1];
            unsafe { DragQueryFileW(hdrop, i, Some(&mut buf)) };
            cb(OsString::from_wide(&buf[..n]).into());
        }
        if is_drop {
            unsafe { DragFinish(hdrop) };
        } else {
            unsafe { ReleaseStgMedium(&mut medium) };
        }
        return count > 0;
    }

    // 长路径（>=MAX_PATH）回退：SHCreateShellItemArrayFromDataObject
    unsafe {
        if let Ok(items) = SHCreateShellItemArrayFromDataObject::<_, IShellItemArray>(obj) {
            let count = items.GetCount().unwrap_or(0);
            let mut found = false;
            for i in 0..count {
                let Ok(item) = items.GetItemAt(i) else { continue };
                let Ok(name) = item.GetDisplayName(SIGDN_FILESYSPATH) else { continue };
                cb(OsString::from_wide(name.as_wide()).into());
                CoTaskMemFree(Some(name.0 as _));
                found = true;
            }
            return found;
        }
    }
    false
}

#[implement(IDropTarget)]
struct NativeDropTarget {
    hwnd: HWND,
    valid: AtomicBool,
}

impl NativeDropTarget {
    fn pos(&self, pt: &POINTL) -> Pos {
        let mut p = POINT { x: pt.x, y: pt.y };
        unsafe { let _ = ScreenToClient(self.hwnd, &mut p); };
        Pos { x: p.x as f64, y: p.y as f64 }
    }
}

fn emit_for_main<S: serde::Serialize + Clone>(event: &str, payload: S) {
    APP_HANDLE.with(|cell| {
        if let Some(app) = cell.borrow().as_ref() {
            let _ = app.emit_filter(event, payload, |t| match t {
                EventTarget::Webview { label } | EventTarget::WebviewWindow { label } => {
                    label.as_str() == "main"
                }
                _ => false,
            });
        }
    });
}

#[allow(non_snake_case)]
impl IDropTarget_Impl for NativeDropTarget_Impl {
    fn DragEnter(
        &self,
        pDataObj: Ref<'_, IDataObject>,
        _grfKeyState: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdwEffect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        self.valid.store(false, Ordering::Relaxed);
        unsafe { *pdwEffect = DROPEFFECT_NONE };
        if DRAGOUT_ACTIVE.load(Ordering::Relaxed) {
            return Ok(());
        }
        let mut paths: Vec<String> = Vec::new();
        let ok = unsafe { read_paths(pDataObj, false, |p| paths.push(p.to_string_lossy().into_owned())) };
        if !ok || paths.is_empty() {
            return Ok(());
        }
        self.valid.store(true, Ordering::Relaxed);
        emit_for_main(
            "tauri://drag-enter",
            DragPayload { paths: Some(paths), position: self.pos(pt) },
        );
        unsafe { *pdwEffect = DROPEFFECT_COPY };
        Ok(())
    }

    fn DragOver(
        &self,
        _grfKeyState: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdwEffect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        if self.valid.load(Ordering::Relaxed) && !DRAGOUT_ACTIVE.load(Ordering::Relaxed) {
            emit_for_main("tauri://drag-over", DragPayload { paths: None, position: self.pos(pt) });
            unsafe { *pdwEffect = DROPEFFECT_COPY };
        } else {
            unsafe { *pdwEffect = DROPEFFECT_NONE };
        }
        Ok(())
    }

    fn DragLeave(&self) -> windows::core::Result<()> {
        if self.valid.swap(false, Ordering::Relaxed) && !DRAGOUT_ACTIVE.load(Ordering::Relaxed) {
            emit_for_main("tauri://drag-leave", ());
        }
        Ok(())
    }

    fn Drop(
        &self,
        pDataObj: Ref<'_, IDataObject>,
        _grfKeyState: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdwEffect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        let was_valid = self.valid.swap(false, Ordering::Relaxed);
        if was_valid && !DRAGOUT_ACTIVE.load(Ordering::Relaxed) {
            let mut paths: Vec<String> = Vec::new();
            let _ = unsafe {
                read_paths(pDataObj, true, |p| paths.push(p.to_string_lossy().into_owned()))
            };
            emit_for_main(
                "tauri://drag-drop",
                DragPayload { paths: Some(paths), position: self.pos(pt) },
            );
            unsafe { *pdwEffect = DROPEFFECT_COPY };
        } else {
            unsafe { *pdwEffect = DROPEFFECT_NONE };
        }
        Ok(())
    }
}

unsafe extern "system" fn enum_child_cb(h: HWND, _lp: LPARAM) -> BOOL {
    WALK_LIST.with(|l| l.borrow_mut().push(h));
    BOOL(1)
}

fn ensure_targets() {
    let root = ROOT_HWND.with(|r| r.get());
    let Some(root) = root else {
        return;
    };
    if IN_WALK.with(|f| f.replace(true)) {
        return;
    }

    WALK_LIST.with(|l| l.borrow_mut().clear());
    unsafe {
        let _ = EnumChildWindows(Some(root), Some(enum_child_cb), LPARAM(0));
    }
    let mut list: Vec<HWND> = Vec::new();
    WALK_LIST.with(|l| list.extend_from_slice(&l.borrow()));
    list.push(root);

    TARGETS.with(|m| {
        let mut map = m.borrow_mut();
        for h in list {
            if h.is_invalid() || !unsafe { IsWindow(Some(h)).as_bool() } {
                continue;
            }
            let key = h.0 as isize;
            if map.contains_key(&key) {
                continue;
            }
            unsafe {
                let _ = RevokeDragDrop(h);
            }
            let target: IDropTarget = NativeDropTarget {
                hwnd: h,
                valid: AtomicBool::new(false),
            }
            .into();
            if unsafe { RegisterDragDrop(h, &target) }.is_ok() {
                map.insert(key, target);
            }
        }
    });
    IN_WALK.with(|f| f.set(false));
}

unsafe extern "system" fn on_win_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    _id_child: i32,
    _tid: u32,
    _time: u32,
) {
    const EVENT_OBJECT_CREATE: u32 = 0x8000;
    const EVENT_OBJECT_SHOW: u32 = 0x8002;
    const EVENT_OBJECT_PARENTCHANGE: u32 = 0x800A;
    if hwnd.is_invalid() || id_object != 0 {
        return;
    }
    if event != EVENT_OBJECT_CREATE && event != EVENT_OBJECT_SHOW && event != EVENT_OBJECT_PARENTCHANGE {
        return;
    }
    let Some(root) = ROOT_HWND.with(|r| r.get()) else {
        return;
    };
    unsafe {
        let anc = GetAncestor(hwnd, GA_ROOT);
        if anc.0 != root.0 {
            return;
        }
    }
    ensure_targets();
}

fn disable_webview_external_drop(window: &WebviewWindow) {
    let _ = window.with_webview(|webview| unsafe {
        let controller = webview.controller();
        if let Ok(c4) = controller.cast::<ICoreWebView2Controller4>() {
            let _ = c4.SetAllowExternalDrop(false);
        }
    });
}

/// 在 setup（主线程）中调用，为 main 窗口安装稳健的文件拖放。
pub fn init(window: &WebviewWindow) {
    let Ok(hwnd) = window.hwnd() else {
        return;
    };
    let hwnd = HWND(hwnd.0 as *mut std::ffi::c_void);
    ROOT_HWND.with(|r| r.set(Some(hwnd)));
    APP_HANDLE.with(|a| {
        *a.borrow_mut() = Some(window.app_handle().clone());
    });

    disable_webview_external_drop(window);
    ensure_targets();

    // 监听后续浏览器子窗口创建 / 挂载（WINEVENT_OUTOFCONTEXT = 0，回调在主线程消息循环执行）
    unsafe {
        let _ = SetWinEventHook(0x8000, 0x800A, None, Some(on_win_event), 0, 0, 0);
    }

    // 延迟多次补扫，覆盖 WebView2 异步 reparent 与初始化时序
    for delay_ms in [300u64, 900, 2000, 4500, 8000] {
        let app = window.app_handle().clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(delay_ms));
            let app_inner = app.clone();
            let _ = app.run_on_main_thread(move || {
                if let Some(w) = app_inner.get_webview_window("main") {
                    disable_webview_external_drop(&w);
                }
                ensure_targets();
            });
        });
    }
}
