//! 从压缩包内直接把文件拖到外部（资源管理器 / 桌面 / 其他程序）。
//!
//! 思路：把选中的条目解压到 `%TEMP%\BunnyZip\drag\<时间戳>`（顶层就是被拖出项目的名字，
//! 多选重名时自动加 ` (2)`），再在主线程用系统 OLE 拖放（`SHDoDragDrop` + `IDataObject` CF_HDROP +
//! `IDropSource`）发起原生拖放；落盘后延迟清理临时目录（目标程序可能还在复制/读取）。
//!
//! 拖放期间通过 `native_drop::set_dragout_active(true)` 让本窗口自己的 `IDropTarget` 拒收，
//! 这样拖回压缩包窗口/松手在窗口里不会误触发「拖入压缩包」逻辑。

use std::{
    collections::{HashMap, HashSet},
    ffi::c_void,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use tauri::{AppHandle, Manager};
use windows::core::{implement, Interface, BOOL, Error, HRESULT};
use windows::Win32::{
    Foundation::{
        DV_E_FORMATETC, E_NOTIMPL, E_OUTOFMEMORY, GlobalFree, HGLOBAL, HWND,
        OLE_E_ADVISENOTSUPPORTED, POINT, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP,
        DRAGDROP_S_USEDEFAULTCURSORS, S_OK,
    },
    System::{
        Com::{
            DATADIR_GET, DVASPECT_CONTENT, FORMATETC, IAdviseSink, IDataObject, IDataObject_Impl,
            IEnumFORMATETC, IEnumSTATDATA, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
        },
        Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT},
        Ole::{
            CF_HDROP, DoDragDrop, IDropSource, IDropSource_Impl, OleInitialize, OleUninitialize,
            DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE,
        },
        SystemServices::MODIFIERKEYS_FLAGS,
    },
    UI::{
        Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON},
        Shell::{DROPFILES, SHCreateStdEnumFmtEtc, SHDoDragDrop},
    },
};

use crate::sevenz;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// 解压到临时目录后的待拖动内容
pub struct Prepared {
    /// 本次临时根目录（清理用）
    pub dir: PathBuf,
    /// 真正交给系统拖放的顶层路径（文件/文件夹）
    pub roots: Vec<PathBuf>,
}

fn drag_base() -> PathBuf {
    std::env::temp_dir().join("BunnyZip").join("drag")
}

fn make_temp_dir() -> Result<PathBuf, String> {
    let base = drag_base();
    std::fs::create_dir_all(&base).map_err(|e| format!("无法准备临时目录：{}", e))?;
    // 顺手清理过期的上次残留（超过 2 小时的）
    if let Ok(rd) = std::fs::read_dir(&base) {
        for ent in rd.flatten() {
            let stale = ent
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| SystemTime::now().duration_since(t).ok())
                .map(|d| d.as_secs() > 7200)
                .unwrap_or(false);
            if stale {
                let _ = std::fs::remove_dir_all(ent.path());
            }
        }
    }
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = base.join(format!("{}-{}-{}", stamp, std::process::id(), seq));
    std::fs::create_dir_all(&dir).map_err(|e| format!("无法创建临时目录：{}", e))?;
    Ok(dir)
}

/// 为拖出的顶层项目生成不冲突的名字（多选同名时 ` (2)`、` (3)`…；文件保留扩展名）
fn unique_top_name(base: &str, is_file: bool, used: &mut HashSet<String>) -> String {
    let mut candidate = base.to_string();
    let mut n = 2usize;
    while used.contains(&candidate.to_lowercase()) {
        candidate = if is_file {
            match base.rfind('.') {
                Some(i) if i > 0 => format!("{} ({}){}", &base[..i], n, &base[i..]),
                _ => format!("{} ({})", base, n),
            }
        } else {
            format!("{} ({})", base, n)
        };
        n += 1;
    }
    used.insert(candidate.to_lowercase());
    candidate
}

/// 把选中的条目解压到临时目录：被选中的每个顶层项在临时根目录下以自己的名字出现
/// （文件夹保留整棵子树；选中文件则只看文件名）。
pub fn prepare(
    archive_path: &Path,
    password: Option<&str>,
    selected: &[String],
) -> Result<Prepared, String> {
    let archive = sevenz::open_with_password(archive_path, password)?;

    let mut wanted: Vec<String> = selected
        .iter()
        .map(|p| p.trim().replace('\\', "/").trim_matches('/').to_string())
        .filter(|p| !p.is_empty())
        .collect();
    wanted.sort();
    wanted.dedup();
    if wanted.is_empty() {
        return Err("没有选中文件".into());
    }
    // 选中文件夹时又同时选中了它里面的东西：只保留最外层
    let tops: Vec<String> = wanted
        .iter()
        .filter(|p| {
            !wanted
                .iter()
                .any(|q| q != *p && p.starts_with(&format!("{}/", q)))
        })
        .cloned()
        .collect();

    let mut names: HashMap<u32, String> = HashMap::new();
    let mut roots: Vec<String> = Vec::new();
    let mut used: HashSet<String> = HashSet::new();

    for p in &tops {
        let is_dir_sel = archive.entries.iter().any(|e| e.is_dir && e.path == *p);
        let is_file_sel = archive.entries.iter().any(|e| !e.is_dir && e.path == *p);
        if !is_dir_sel && !is_file_sel {
            continue;
        }
        let base = p.rsplit('/').next().unwrap_or(p.as_str());
        let out_name = unique_top_name(base, is_file_sel, &mut used);
        let prefix = format!("{}/", p);
        let mut found = 0usize;
        for e in archive.entries.iter() {
            let suffix = if e.path == *p {
                Some(String::new())
            } else if e.path.starts_with(&prefix) {
                Some(e.path[p.len() + 1..].to_string())
            } else {
                None
            };
            let Some(sfx) = suffix else { continue };
            let out = if sfx.is_empty() {
                out_name.clone()
            } else {
                format!("{}/{}", out_name, sfx)
            };
            names.insert(e.index, out);
            found += 1;
        }
        if found == 0 {
            continue;
        }
        roots.push(out_name);
    }
    if roots.is_empty() || names.is_empty() {
        return Err("选中的内容在压缩包里找不到".into());
    }

    let tmp = make_temp_dir()?;
    let mut indices: Vec<u32> = names.keys().copied().collect();
    indices.sort_unstable();
    let cancel = std::sync::Arc::new(AtomicBool::new(false));
    let res = archive.extract_flat_cancel(&indices, &tmp, &names, cancel, |_, _, _, _| {});
    if let Err(e) = res {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(e);
    }

    let mut root_paths = Vec::new();
    for r in &roots {
        let p = tmp.join(r);
        if p.exists() {
            root_paths.push(p);
        }
    }
    if root_paths.is_empty() {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err("没有可拖出的文件".into());
    }
    Ok(Prepared { dir: tmp, roots: root_paths })
}

/// 拖放结束后清理临时目录：先等一会（目标程序可能还在复制/读取），失败则持续重试一段时间。
pub fn schedule_cleanup(dir: PathBuf) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(10));
        for i in 0..300 {
            if !dir.exists() {
                break;
            }
            match std::fs::remove_dir_all(&dir) {
                Ok(_) => {
                    crate::dev_log(format!("drag_out: cleaned {}", dir.display()));
                    break;
                }
                Err(e) => {
                    if i == 0 || i % 10 == 0 {
                        crate::dev_log(format!("drag_out: cleanup retry[{}] {}: {}", i, dir.display(), e));
                    }
                }
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    });
}

/// 立即清理（取消/没开始拖动时，临时目录里没有外部引用）
pub fn remove_now(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir);
}

/// 发起原生拖放。必须在主线程执行（内部切主线程阻塞等待拖放结束）。
/// 返回 `"dropped"` / `"cancelled"` / `"again"`（调用前左键已松开，未启动拖放）。
pub fn run_drag(app: &AppHandle, roots: Vec<PathBuf>) -> Result<String, String> {
    // 用户可能已经松手（解压用了点时间）：此时再启动拖放会立刻把文件丢在光标下的位置，不能这么做
    let down = unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) } as u16 & 0x8000 != 0;
    if !down {
        return Ok("again".into());
    }

    let (tx, rx) = mpsc::channel::<String>();
    let main_app = app.clone();
    app.run_on_main_thread(move || {
        let hwnd: Option<HWND> = main_app
            .get_webview_window("main")
            .and_then(|w| w.hwnd().ok())
            .map(|h| HWND(h.0 as *mut c_void));
        let ole_inited = unsafe { OleInitialize(None) }.is_ok();
        crate::native_drop::set_dragout_active(true);
        let data: IDataObject = FileDataObject { roots }.into();
        let src: IDropSource = DragSource.into();
        let mut out = "cancelled".to_string();
        match unsafe { SHDoDragDrop(hwnd, &data, &src, DROPEFFECT_COPY) } {
            Ok(eff) => {
                if (eff.0 & DROPEFFECT_COPY.0) != 0 {
                    out = "dropped".into();
                }
            }
            Err(_) => {
                // 极端情况下 shell 的拖放图生成失败，退回基础 DoDragDrop（只有光标反馈）
                let mut eff = DROPEFFECT_NONE;
                let hr = unsafe { DoDragDrop(&data, &src, DROPEFFECT_COPY, &mut eff) };
                if hr.is_ok() && (eff.0 & DROPEFFECT_COPY.0) != 0 {
                    out = "dropped".into();
                }
            }
        }
        crate::native_drop::set_dragout_active(false);
        if ole_inited {
            unsafe { OleUninitialize() };
        }
        let _ = tx.send(out);
    })
    .map_err(|e| format!("无法启动拖放：{}", e))?;

    rx.recv().map_err(|_| "拖放意外中断".to_string())
}

/* ======================= OLE 数据对象与拖放源 ======================= */

fn hdrop_format() -> FORMATETC {
    FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}

/// 构造 CF_HDROP 需要的 HGLOBAL（DROPFILES + UTF-16 双 \0 结尾路径列表）
fn build_hdrop(paths: &[PathBuf]) -> windows::core::Result<HGLOBAL> {
    let mut units: Vec<u16> = Vec::new();
    for p in paths {
        units.extend(p.as_os_str().encode_wide());
        units.push(0);
    }
    if paths.is_empty() {
        units.push(0);
    }
    units.push(0);
    let header = std::mem::size_of::<DROPFILES>();
    let bytes = header + units.len() * 2;
    unsafe {
        let h = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes)?;
        let p = GlobalLock(h) as *mut u8;
        if p.is_null() {
            let _ = GlobalFree(Some(h));
            return Err(Error::from(E_OUTOFMEMORY));
        }
        let df = DROPFILES {
            pFiles: header as u32,
            pt: POINT { x: 0, y: 0 },
            fNC: BOOL(0),
            fWide: BOOL(1),
        };
        std::ptr::write_unaligned(p as *mut DROPFILES, df);
        std::ptr::copy_nonoverlapping(units.as_ptr() as *const u8, p.add(header), units.len() * 2);
        let _ = GlobalUnlock(h);
        Ok(h)
    }
}

#[implement(IDataObject)]
struct FileDataObject {
    roots: Vec<PathBuf>,
}

#[allow(non_snake_case)]
impl IDataObject_Impl for FileDataObject_Impl {
    fn GetData(&self, pformatetcin: *const FORMATETC) -> windows::core::Result<STGMEDIUM> {
        let fmt = unsafe { &*pformatetcin };
        if fmt.cfFormat != CF_HDROP.0 || (fmt.tymed & TYMED_HGLOBAL.0 as u32) == 0 {
            return Err(Error::from(DV_E_FORMATETC));
        }
        let h = build_hdrop(&self.roots)?;
        Ok(STGMEDIUM {
            tymed: TYMED_HGLOBAL.0 as u32,
            u: STGMEDIUM_0 { hGlobal: h },
            pUnkForRelease: std::mem::ManuallyDrop::new(None),
        })
    }

    fn GetDataHere(
        &self,
        _pformatetc: *const FORMATETC,
        _pmedium: *mut STGMEDIUM,
    ) -> windows::core::Result<()> {
        Err(Error::from(E_NOTIMPL))
    }

    fn QueryGetData(&self, pformatetc: *const FORMATETC) -> HRESULT {
        let Some(fmt) = (unsafe { pformatetc.as_ref() }) else {
            return DV_E_FORMATETC;
        };
        if fmt.cfFormat == CF_HDROP.0 && (fmt.tymed & TYMED_HGLOBAL.0 as u32) != 0 {
            S_OK
        } else {
            DV_E_FORMATETC
        }
    }

    fn GetCanonicalFormatEtc(
        &self,
        pformatectin: *const FORMATETC,
        pformatetcout: *mut FORMATETC,
    ) -> HRESULT {
        unsafe {
            *pformatetcout = *pformatectin;
        }
        S_OK
    }

    fn SetData(
        &self,
        _pformatetc: *const FORMATETC,
        _pmedium: *const STGMEDIUM,
        _frelease: BOOL,
    ) -> windows::core::Result<()> {
        Err(Error::from(E_NOTIMPL))
    }

    fn EnumFormatEtc(&self, dwdirection: u32) -> windows::core::Result<IEnumFORMATETC> {
        if dwdirection != DATADIR_GET.0 as u32 {
            return Err(Error::from(E_NOTIMPL));
        }
        let fmt = hdrop_format();
        unsafe { SHCreateStdEnumFmtEtc(&[fmt]) }
    }

    fn DAdvise(
        &self,
        _pformatetc: *const FORMATETC,
        _advf: u32,
        _padvsink: windows::core::Ref<IAdviseSink>,
    ) -> windows::core::Result<u32> {
        Err(Error::from(OLE_E_ADVISENOTSUPPORTED))
    }

    fn DUnadvise(&self, _dwconnection: u32) -> windows::core::Result<()> {
        Err(Error::from(OLE_E_ADVISENOTSUPPORTED))
    }

    fn EnumDAdvise(&self) -> windows::core::Result<IEnumSTATDATA> {
        Err(Error::from(OLE_E_ADVISENOTSUPPORTED))
    }
}

#[implement(IDropSource)]
struct DragSource;

#[allow(non_snake_case)]
impl IDropSource_Impl for DragSource_Impl {
    fn QueryContinueDrag(&self, fescapepressed: BOOL, grfkeystate: MODIFIERKEYS_FLAGS) -> HRESULT {
        if fescapepressed.as_bool() {
            DRAGDROP_S_CANCEL
        } else if (grfkeystate.0 & 0x0001) == 0 {
            // 左键松开 → 放下
            DRAGDROP_S_DROP
        } else {
            S_OK
        }
    }

    fn GiveFeedback(&self, _dweffect: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

/* ======================= 松手落点识别 & 直接解压复制到目标文件夹 ======================= */

use windows::Win32::{
    System::{
        Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED},
        Variant::{VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_I4},
    },
    UI::{
        Shell::{IWebBrowser2, IShellWindows, ShellWindows, FOLDERID_Desktop, KF_FLAG_DEFAULT, SHGetKnownFolderPath},
        WindowsAndMessaging::{GetAncestor, GetClassNameW, GetCursorPos, GetWindowThreadProcessId, WindowFromPoint, GA_ROOT},
    },
};

/// 等待左键松开并判断落点：
/// - `"cancel"`：松手在本程序自己的窗口里（视作取消）
/// - `"dir:<路径>"`：落在资源管理器文件夹窗口 / 桌面（可直接解压写入该目录）
/// - `"other"`：其他窗口（拿不到目录，前端回退为“验证密码后重新拖动”）
pub fn wait_release_target(main_hwnd: isize) -> String {
    let t0 = std::time::Instant::now();
    loop {
        let down = unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) } as u16 & 0x8000 != 0;
        if !down {
            break;
        }
        if t0.elapsed() > Duration::from_secs(180) {
            return "cancel".into();
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    // 给系统一点收尾时间（贴着窗口边缘松手时窗口关系可能刚切换）
    std::thread::sleep(Duration::from_millis(40));
    unsafe {
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_err() {
            return "other".into();
        }
        let under = WindowFromPoint(pt);
        if under.0.is_null() {
            return "other".into();
        }
        let root = GetAncestor(under, GA_ROOT);
        if root.0.is_null() {
            return "other".into();
        }
        if root.0 as isize == main_hwnd {
            return "cancel".into();
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(root, Some(&mut pid));
        if pid == std::process::id() {
            return "cancel".into();
        }
        let mut buf = [0u16; 128];
        let n = GetClassNameW(root, &mut buf);
        let cls = String::from_utf16_lossy(&buf[..n.max(0) as usize]);
        if cls == "CabinetWClass" || cls == "ExploreWClass" {
            if let Some(dir) = explorer_folder_path(root) {
                crate::dev_log(format!("drag_out: release target dir={}", dir.display()));
                return format!("dir:{}", dir.display());
            }
            return "other".into();
        }
        if cls == "Progman" || cls == "WorkerW" {
            if let Some(dir) = desktop_path() {
                return format!("dir:{}", dir.display());
            }
            return "other".into();
        }
        "other".into()
    }
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// `file:///C:/Users/x/%E6%B5%8B%E8%AF%95` → `C:/Users/x/测试`
fn file_url_to_path(url: &str) -> Option<PathBuf> {
    let rest = url
        .strip_prefix("file:///")
        .or_else(|| url.strip_prefix("file://"))?;
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    let s = String::from_utf8(out).ok()?;
    let mut s = s.trim_end_matches('/').replace('/', "\\");
    let b = s.as_bytes();
    if b.len() < 2 || b[1] != b':' || !b[0].is_ascii_alphabetic() {
        return None;
    }
    if b.len() == 2 {
        s.push('\\');
    }
    Some(PathBuf::from(s))
}

/// 资源管理器文件夹窗口当前所在目录
unsafe fn explorer_folder_path(hwnd: HWND) -> Option<PathBuf> {
    let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    let inited = hr.is_ok();
    let res = (|| -> Option<PathBuf> {
        let sw: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL).ok()?;
        let count = sw.Count().ok()?;
        for i in 0..count {
            let mut v = VARIANT::default();
            v.Anonymous = VARIANT_0 {
                Anonymous: std::mem::ManuallyDrop::new(VARIANT_0_0 {
                    vt: VT_I4,
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: VARIANT_0_0_0 { lVal: i },
                }),
            };
            let Ok(disp) = sw.Item(&v) else { continue };
            let Ok(wb) = disp.cast::<IWebBrowser2>() else { continue };
            let Ok(h) = wb.HWND() else { continue };
            if h.0 as isize != hwnd.0 as isize {
                continue;
            }
            let url = wb.LocationURL().ok()?.to_string();
            crate::dev_log(format!("drag_out: explorer url={}", url));
            return file_url_to_path(&url);
        }
        None
    })();
    if inited {
        CoUninitialize();
    }
    res
}

/// 桌面目录（当前用户真实桌面，兼容 OneDrive 重定向）
unsafe fn desktop_path() -> Option<PathBuf> {
    let pw = SHGetKnownFolderPath(&FOLDERID_Desktop, KF_FLAG_DEFAULT, None).ok()?;
    let s = pw.to_string().ok()?;
    CoTaskMemFree(Some(pw.0 as *const c_void));
    if s.is_empty() {
        None
    } else {
        Some(PathBuf::from(s))
    }
}

fn unique_dest(dest_dir: &Path, name: &str, is_dir: bool) -> PathBuf {
    let mut target = dest_dir.join(name);
    if !target.exists() {
        return target;
    }
    let (stem, ext) = if is_dir {
        (name.to_string(), String::new())
    } else {
        match name.rfind('.') {
            Some(i) if i > 0 => (name[..i].to_string(), name[i..].to_string()),
            _ => (name.to_string(), String::new()),
        }
    };
    let mut n = 2usize;
    loop {
        let cand = if ext.is_empty() {
            format!("{} ({})", stem, n)
        } else {
            format!("{} ({}){}", stem, n, ext)
        };
        target = dest_dir.join(&cand);
        if !target.exists() {
            return target;
        }
        n += 1;
    }
}

fn copy_any(src: &Path, dst: &Path) -> Result<(), String> {
    if src.is_dir() {
        std::fs::create_dir_all(dst).map_err(|e| format!("无法创建文件夹：{}", e))?;
        let rd = std::fs::read_dir(src).map_err(|e| format!("读取文件夹失败：{}", e))?;
        for ent in rd {
            let ent = ent.map_err(|e| format!("读取文件夹失败：{}", e))?;
            copy_any(&ent.path(), &dst.join(ent.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(src, dst).map_err(|e| format!("复制文件失败：{}", e))?;
        Ok(())
    }
}

fn move_into_dir(src: &Path, dest_dir: &Path) -> Result<PathBuf, String> {
    let name = src
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| "文件名无效".to_string())?;
    let target = unique_dest(dest_dir, name, src.is_dir());
    match std::fs::rename(src, &target) {
        Ok(_) => Ok(target),
        Err(_) => {
            // 跨盘等情况：复制后删源
            copy_any(src, &target)?;
            if src.is_dir() {
                let _ = std::fs::remove_dir_all(src);
            } else {
                let _ = std::fs::remove_file(src);
            }
            Ok(target)
        }
    }
}

/// 把拖出的选中内容解压并放入目标文件夹（同名自动加 ` (2)` 不覆盖）。
/// 先解压到临时目录再移动，避免中途失败在目标文件夹留下半成品。
pub fn extract_into_folder(
    archive_path: &Path,
    password: Option<&str>,
    selected: &[String],
    dest_dir: &Path,
) -> Result<Vec<String>, String> {
    if !dest_dir.is_dir() {
        return Err("目标文件夹不存在或无法访问".into());
    }
    let prepared = prepare(archive_path, password, selected)?;
    let mut out = Vec::new();
    for src in &prepared.roots {
        match move_into_dir(src, dest_dir) {
            Ok(dst) => out.push(dst.to_string_lossy().to_string()),
            Err(e) => {
                remove_now(&prepared.dir);
                return Err(e);
            }
        }
    }
    remove_now(&prepared.dir);
    crate::dev_log(format!(
        "drag_out: to_folder dest={} items={:?}",
        dest_dir.display(),
        out
    ));
    Ok(out)
}
