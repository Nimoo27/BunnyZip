//! BunnyZip 的 Windows 11 新式右键菜单命令（IExplorerCommand + 级联子菜单）。
//!
//! 由稀疏 MSIX 包通过 `windows.comServer` / `windows.fileExplorerContextMenus` 注册。
//! 两个 COM 类都是子菜单根：
//!   - CLSID_OPEN      ：文件 / 文件夹右键 → BunnyZip 子菜单
//!   - CLSID_COMPRESS  ：文件夹空白处右键 → BunnyZip 子菜单
//! 子项通过 EnumSubCommands 动态返回，点击后拼命令行拉起同目录的 BunnyZip.exe。

#![allow(non_snake_case)]

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

const S_OK: i32 = 0;
const S_FALSE: i32 = 1;
const E_NOINTERFACE: i32 = 0x8000_4002u32 as i32;
const E_FAIL: i32 = 0x8000_4005u32 as i32;
const E_NOTIMPL: i32 = 0x8000_4001u32 as i32;
const E_INVALIDARG: i32 = 0x8000_7000u32 as i32;

const ECS_ENABLED: u32 = 0;
const ECS_HIDDEN: u32 = 2;
const ECF_DEFAULT: u32 = 0;
const ECF_HASSUBCOMMANDS: u32 = 1;

const SIGDN_FILESYSPATH: u32 = 0x8005_8000;
const INVALID_FILE_ATTRIBUTES: u32 = 0xFFFF_FFFF;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;

const ARCHIVE_EXTS: &[&str] = &[
    "7z", "zip", "rar", "tar", "gz", "tgz", "xz", "txz", "bz2", "tbz2", "zst", "iso", "cab", "wim",
    "lzma", "jar", "apk",
];

/* ---------------- 命令种类 ---------------- */

const K_OPEN: u8 = 0;
const K_EXTRACT_HERE: u8 = 1;
const K_EXTRACT_TO: u8 = 2;
const K_COMPRESS: u8 = 3;
const K_QUICK7Z: u8 = 4;
const K_QUICKZIP: u8 = 5;
const K_BG_OPEN: u8 = 6;
const K_ROOT_FILE: u8 = 7;
const K_ROOT_BG: u8 = 8;

/* ---------------- GUID ---------------- */

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Guid {
    d1: u32,
    d2: u16,
    d3: u16,
    d4: [u8; 8],
}

impl Guid {
    const fn new(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> Self {
        Guid { d1, d2, d3, d4 }
    }
    fn is(&self, o: &Guid) -> bool {
        self.d1 == o.d1
            && self.d2 == o.d2
            && self.d3 == o.d3
            && self.d4 == o.d4
    }
}

const IID_IUNKNOWN: Guid = Guid::new(0, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_ICLASSFACTORY: Guid = Guid::new(1, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_IEXPLORERCOMMAND: Guid =
    Guid::new(0xA08CE4D0, 0xFA25, 0x44AB, [0xB5, 0x7C, 0xC7, 0xB1, 0xC3, 0x23, 0xE0, 0xB9]);
const IID_IENUMEXPLORERCOMMAND: Guid =
    Guid::new(0xA88826F8, 0x186F, 0x4987, [0xAA, 0xDE, 0xEA, 0x0C, 0xEF, 0x8F, 0xBF, 0xE8]);

pub const CLSID_OPEN: Guid =
    Guid::new(0x7B1E2C4A, 0x9D3F, 0x4A6B, [0x8E, 0x51, 0x2F, 0x4C, 0x6D, 0x8A, 0x1B, 0x01]);
pub const CLSID_COMPRESS: Guid =
    Guid::new(0x7B1E2C4A, 0x9D3F, 0x4A6B, [0x8E, 0x51, 0x2F, 0x4C, 0x6D, 0x8A, 0x1B, 0x02]);

/* ---------------- Win32 ---------------- */

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleExW(flags: u32, name: *const u16, out: *mut usize) -> i32;
    fn GetModuleFileNameW(hmod: usize, buf: *mut u16, size: u32) -> u32;
    fn GetFileAttributesW(name: *const u16) -> u32;
    fn CreateProcessW(
        app: *const u16,
        cmd: *mut u16,
        pa: *mut c_void,
        ta: *mut c_void,
        inherit: i32,
        flags: u32,
        env: *mut c_void,
        cwd: *const u16,
        si: *mut StartupInfo,
        pi: *mut ProcInfo,
    ) -> i32;
    fn CloseHandle(h: usize) -> i32;
}

#[link(name = "ole32")]
extern "system" {
    fn CoTaskMemAlloc(cb: usize) -> *mut c_void;
    fn CoTaskMemFree(p: *mut c_void);
}

/// 等价于 SHStrDupW：用 CoTaskMemAlloc 分配一份 UTF-16 字符串交给调用方
unsafe fn dup_str(s: &str, out: *mut *mut u16) -> i32 {
    let w: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = w.len() * 2;
    let p = CoTaskMemAlloc(bytes) as *mut u16;
    if p.is_null() {
        *out = ptr::null_mut();
        return 0x8007_000Eu32 as i32; // E_OUTOFMEMORY
    }
    ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
    *out = p;
    S_OK
}

#[repr(C)]
struct StartupInfo {
    cb: u32,
    lpReserved: *mut u16,
    lpDesktop: *mut u16,
    lpTitle: *mut u16,
    dwX: u32,
    dwY: u32,
    dwXSize: u32,
    dwYSize: u32,
    dwXCountChars: u32,
    dwYCountChars: u32,
    dwFillAttribute: u32,
    dwFlags: u32,
    wShowWindow: u16,
    cbReserved2: u16,
    lpReserved2: *mut u8,
    hStdInput: usize,
    hStdOutput: usize,
    hStdError: usize,
}

#[repr(C)]
struct ProcInfo {
    hProcess: usize,
    hThread: usize,
    dwProcessId: u32,
    dwThreadId: u32,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn module_dir() -> String {
    unsafe {
        let mut h: usize = 0;
        let addr = DllGetClassObject as *const () as *const u16;
        // FROM_ADDRESS | UNCHANGED_REFCOUNT
        if GetModuleHandleExW(0x4 | 0x2, addr, &mut h) == 0 || h == 0 {
            return String::new();
        }
        let mut buf = [0u16; 520];
        let n = GetModuleFileNameW(h, buf.as_mut_ptr(), 520) as usize;
        let n = n.min(520);
        let s = String::from_utf16_lossy(&buf[..n]);
        match s.rfind('\\') {
            Some(i) => s[..i].to_string(),
            None => s,
        }
    }
}

fn exe_path() -> String {
    format!("{}\\BunnyZip.exe", module_dir())
}

fn quote_arg(s: &str) -> String {
    let mut out = String::from("\"");
    let mut bs = 0usize;
    for ch in s.chars() {
        match ch {
            '\\' => bs += 1,
            '"' => {
                for _ in 0..(bs * 2 + 1) {
                    out.push('\\');
                }
                out.push('"');
                bs = 0;
            }
            c => {
                for _ in 0..bs {
                    out.push('\\');
                }
                bs = 0;
                out.push(c);
            }
        }
    }
    for _ in 0..(bs * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

/* ---------------- 路径工具 ---------------- */

fn file_name(path: &str) -> String {
    let t = path.trim_end_matches(['\\', '/']);
    match t.rsplit(['\\', '/']).next() {
        Some(s) => s.to_string(),
        None => t.to_string(),
    }
}

fn parent_dir(path: &str) -> String {
    let t = path.trim_end_matches(['\\', '/']);
    match t.rfind(['\\', '/']) {
        Some(i) => {
            if i == 0 {
                t[..1].to_string()
            } else {
                t[..i].to_string()
            }
        }
        None => String::new(),
    }
}

fn strip_ext(name: &str) -> String {
    match name.rfind('.') {
        Some(i) if i > 0 => name[..i].to_string(),
        _ => name.to_string(),
    }
}

fn is_dir(path: &str) -> bool {
    let w = wide(path);
    unsafe {
        let a = GetFileAttributesW(w.as_ptr());
        a != INVALID_FILE_ATTRIBUTES && (a & FILE_ATTRIBUTE_DIRECTORY) != 0
    }
}

fn is_archive(path: &str) -> bool {
    let name = file_name(path);
    match name.rfind('.') {
        Some(i) => {
            let ext = name[i + 1..].to_ascii_lowercase();
            ARCHIVE_EXTS.iter().any(|e| *e == ext)
        }
        None => false,
    }
}

/// 压缩包基础名：单文件取去扩展名，单文件夹取文件夹名，多选取所在目录名
fn archive_base(paths: &[String]) -> String {
    if paths.len() == 1 {
        let p = &paths[0];
        let name = file_name(p);
        if is_dir(p) {
            name
        } else {
            strip_ext(&name)
        }
    } else if let Some(first) = paths.first() {
        let n = file_name(&parent_dir(first));
        if n.is_empty() {
            "压缩包".to_string()
        } else {
            n
        }
    } else {
        "压缩包".to_string()
    }
}

/* ---------------- IShellItem / IShellItemArray ---------------- */

#[repr(C)]
struct IShellItemVtbl {
    qi: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    bind_to_handler: unsafe extern "system" fn(*mut c_void) -> i32,
    get_parent: unsafe extern "system" fn(*mut c_void) -> i32,
    get_display_name: unsafe extern "system" fn(*mut c_void, u32, *mut *mut u16) -> i32,
    get_attributes: unsafe extern "system" fn(*mut c_void) -> i32,
    compare: unsafe extern "system" fn(*mut c_void) -> i32,
}

#[repr(C)]
struct IShellItemArrayVtbl {
    qi: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    bind_to_handler: unsafe extern "system" fn(*mut c_void) -> i32,
    get_property_store: unsafe extern "system" fn(*mut c_void) -> i32,
    get_property_description_list: unsafe extern "system" fn(*mut c_void) -> i32,
    get_attributes: unsafe extern "system" fn(*mut c_void) -> i32,
    get_count: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32,
    get_item_at: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32,
    enum_items: unsafe extern "system" fn(*mut c_void) -> i32,
}

unsafe fn vtbl<'a, T>(obj: *mut c_void) -> &'a T {
    &**(obj as *mut *const T)
}

/// 取选中项的本地文件系统路径；失败返回 None
unsafe fn item_path(items: *mut c_void, index: u32) -> Option<String> {
    if items.is_null() {
        return None;
    }
    let arr = vtbl::<IShellItemArrayVtbl>(items);
    let mut si: *mut c_void = ptr::null_mut();
    if (arr.get_item_at)(items, index, &mut si) < 0 || si.is_null() {
        return None;
    }
    let item = vtbl::<IShellItemVtbl>(si);
    let mut name: *mut u16 = ptr::null_mut();
    let hr = (item.get_display_name)(si, SIGDN_FILESYSPATH, &mut name);
    let mut out = None;
    if hr >= 0 && !name.is_null() {
        let mut len = 0usize;
        while *name.add(len) != 0 {
            len += 1;
        }
        out = Some(String::from_utf16_lossy(std::slice::from_raw_parts(name, len)));
        CoTaskMemFree(name as *mut c_void);
    }
    (item.release)(si);
    out
}

unsafe fn item_count(items: *mut c_void) -> u32 {
    if items.is_null() {
        return 0;
    }
    let arr = vtbl::<IShellItemArrayVtbl>(items);
    let mut n: u32 = 0;
    if (arr.get_count)(items, &mut n) < 0 {
        return 0;
    }
    n
}

unsafe fn item_paths(items: *mut c_void) -> Vec<String> {
    let n = item_count(items).min(200);
    let mut v = Vec::with_capacity(n as usize);
    for i in 0..n {
        if let Some(p) = item_path(items, i) {
            v.push(p);
        }
    }
    v
}

/* ---------------- IExplorerCommand 实现 ---------------- */

#[repr(C)]
struct Command {
    vtbl: *const IExplorerCommandVtbl,
    refs: AtomicU32,
    kind: u8,
    /// 仅子菜单根使用：子命令对象地址（持有各 1 个引用）
    children: Mutex<Vec<usize>>,
}

#[repr(C)]
struct IExplorerCommandVtbl {
    qi: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    get_title: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut *mut u16) -> i32,
    get_icon: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut *mut u16) -> i32,
    get_tooltip: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut *mut u16) -> i32,
    get_canonical_name: unsafe extern "system" fn(*mut c_void, *mut Guid) -> i32,
    get_state: unsafe extern "system" fn(*mut c_void, *mut c_void, i32, *mut u32) -> i32,
    invoke: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void) -> i32,
    get_flags: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32,
    enum_sub_commands: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32,
}

static CMD_VTBL: IExplorerCommandVtbl = IExplorerCommandVtbl {
    qi: cmd_qi,
    add_ref: cmd_add_ref,
    release: cmd_release,
    get_title: cmd_get_title,
    get_icon: cmd_get_icon,
    get_tooltip: cmd_get_tooltip,
    get_canonical_name: cmd_get_canonical_name,
    get_state: cmd_get_state,
    invoke: cmd_invoke,
    get_flags: cmd_get_flags,
    enum_sub_commands: cmd_enum_sub_commands,
};

fn new_command(kind: u8) -> *mut c_void {
    let cmd = Box::new(Command {
        vtbl: &CMD_VTBL as *const IExplorerCommandVtbl,
        refs: AtomicU32::new(1),
        kind,
        children: Mutex::new(Vec::new()),
    });
    Box::into_raw(cmd) as *mut c_void
}

unsafe extern "system" fn cmd_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> i32 {
    if riid.is_null() || ppv.is_null() {
        return E_INVALIDARG;
    }
    let r = &*riid;
    if r.is(&IID_IUNKNOWN) || r.is(&IID_IEXPLORERCOMMAND) {
        *ppv = this;
        cmd_add_ref(this);
        S_OK
    } else {
        *ppv = ptr::null_mut();
        E_NOINTERFACE
    }
}

unsafe extern "system" fn cmd_add_ref(this: *mut c_void) -> u32 {
    let c = &*(this as *const Command);
    c.refs.fetch_add(1, Ordering::SeqCst) + 1
}

unsafe extern "system" fn cmd_release(this: *mut c_void) -> u32 {
    let c = &*(this as *const Command);
    let prev = c.refs.fetch_sub(1, Ordering::SeqCst);
    if prev <= 1 {
        let kids: Vec<usize> = {
            let mut g = c.children.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *g)
        };
        for addr in kids {
            cmd_release(addr as *mut c_void);
        }
        drop(Box::from_raw(this as *mut Command));
        0
    } else {
        prev - 1
    }
}

/// 根据当前选中项决定子菜单内容
unsafe fn root_kinds(kind: u8, items: *mut c_void) -> Vec<u8> {
    match kind {
        K_ROOT_FILE => {
            let paths = item_paths(items);
            let mut v = Vec::new();
            if paths.len() == 1 && is_archive(&paths[0]) && !is_dir(&paths[0]) {
                v.push(K_OPEN);
                v.push(K_EXTRACT_HERE);
                v.push(K_EXTRACT_TO);
            }
            v.push(K_COMPRESS);
            v.push(K_QUICK7Z);
            v.push(K_QUICKZIP);
            v
        }
        K_ROOT_BG => vec![K_BG_OPEN, K_COMPRESS, K_QUICK7Z, K_QUICKZIP],
        _ => Vec::new(),
    }
}

unsafe fn set_children(root: *mut c_void, kinds: &[u8]) {
    let c = &*(root as *const Command);
    let mut new_ptrs: Vec<usize> = Vec::with_capacity(kinds.len());
    for k in kinds {
        new_ptrs.push(new_command(*k) as usize);
    }
    let old: Vec<usize> = {
        let mut g = c.children.lock().unwrap_or_else(|e| e.into_inner());
        let old = std::mem::replace(&mut *g, new_ptrs);
        old
    };
    for addr in old {
        cmd_release(addr as *mut c_void);
    }
}

unsafe extern "system" fn cmd_get_title(
    this: *mut c_void,
    items: *mut c_void,
    out: *mut *mut u16,
) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let c = &*(this as *const Command);
    if c.kind == K_ROOT_FILE || c.kind == K_ROOT_BG {
        let kinds = root_kinds(c.kind, items);
        set_children(this, &kinds);
        return dup_str("BunnyZip", out);
    }
    let paths = item_paths(items);
    let title = match c.kind {
        K_OPEN => "用 BunnyZip 打开".to_string(),
        K_EXTRACT_HERE => "解压到当前文件夹".to_string(),
        K_EXTRACT_TO => match paths.first() {
            Some(p) => format!("解压到 \"{}\\\"", strip_ext(&file_name(p))),
            None => "解压到同名文件夹".to_string(),
        },
        K_COMPRESS => "添加到压缩包…".to_string(),
        K_QUICK7Z => {
            if paths.is_empty() {
                "压缩当前文件夹为 .7z".to_string()
            } else {
                format!("添加到 \"{}.7z\"", archive_base(&paths))
            }
        }
        K_QUICKZIP => {
            if paths.is_empty() {
                "压缩当前文件夹为 .zip".to_string()
            } else {
                format!("添加到 \"{}.zip\"", archive_base(&paths))
            }
        }
        K_BG_OPEN => "打开 BunnyZip".to_string(),
        _ => "BunnyZip".to_string(),
    };
    dup_str(&title, out)
}

unsafe extern "system" fn cmd_get_icon(
    this: *mut c_void,
    _items: *mut c_void,
    out: *mut *mut u16,
) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let c = &*(this as *const Command);
    if c.kind == K_ROOT_FILE || c.kind == K_ROOT_BG {
        let p = exe_path();
        return dup_str(&p, out);
    }
    *out = ptr::null_mut();
    E_NOTIMPL
}

unsafe extern "system" fn cmd_get_tooltip(
    _this: *mut c_void,
    _items: *mut c_void,
    out: *mut *mut u16,
) -> i32 {
    if !out.is_null() {
        *out = ptr::null_mut();
    }
    E_NOTIMPL
}

unsafe extern "system" fn cmd_get_canonical_name(_this: *mut c_void, out: *mut Guid) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    *out = Guid::new(0, 0, 0, [0; 8]);
    S_OK
}

unsafe extern "system" fn cmd_get_state(
    this: *mut c_void,
    items: *mut c_void,
    _slow: i32,
    out: *mut u32,
) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let c = &*(this as *const Command);
    match c.kind {
        K_ROOT_FILE | K_ROOT_BG => {
            *out = ECS_ENABLED;
        }
        K_OPEN | K_EXTRACT_HERE | K_EXTRACT_TO => {
            let paths = item_paths(items);
            if paths.len() == 1 && is_archive(&paths[0]) && !is_dir(&paths[0]) {
                *out = ECS_ENABLED;
            } else {
                *out = ECS_HIDDEN;
            }
        }
        _ => {
            if item_count(items) == 0 && c.kind != K_BG_OPEN {
                *out = ECS_HIDDEN;
            } else {
                *out = ECS_ENABLED;
            }
        }
    }
    S_OK
}

unsafe fn spawn_exe(cmdline: &str) -> i32 {
    let exe = exe_path();
    let app_w = wide(&exe);
    let mut cmd_w = wide(cmdline);
    let mut si = StartupInfo {
        cb: std::mem::size_of::<StartupInfo>() as u32,
        lpReserved: ptr::null_mut(),
        lpDesktop: ptr::null_mut(),
        lpTitle: ptr::null_mut(),
        dwX: 0,
        dwY: 0,
        dwXSize: 0,
        dwYSize: 0,
        dwXCountChars: 0,
        dwYCountChars: 0,
        dwFillAttribute: 0,
        dwFlags: 0,
        wShowWindow: 0,
        cbReserved2: 0,
        lpReserved2: ptr::null_mut(),
        hStdInput: 0,
        hStdOutput: 0,
        hStdError: 0,
    };
    let mut pi = ProcInfo { hProcess: 0, hThread: 0, dwProcessId: 0, dwThreadId: 0 };
    let cwd_w = wide(&module_dir());
    let ok = CreateProcessW(
        app_w.as_ptr(),
        cmd_w.as_mut_ptr(),
        ptr::null_mut(),
        ptr::null_mut(),
        0,
        0x0800_0000, // CREATE_NO_WINDOW
        ptr::null_mut(),
        cwd_w.as_ptr(),
        &mut si,
        &mut pi,
    );
    if ok == 0 {
        return E_FAIL;
    }
    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);
    S_OK
}

unsafe extern "system" fn cmd_invoke(
    this: *mut c_void,
    items: *mut c_void,
    _bind: *mut c_void,
) -> i32 {
    let c = &*(this as *const Command);
    let exe = exe_path();
    let mut cmdline = quote_arg(&exe);

    if c.kind == K_ROOT_FILE || c.kind == K_ROOT_BG {
        return E_FAIL;
    }
    if c.kind == K_BG_OPEN {
        return spawn_exe(&cmdline);
    }

    let paths = item_paths(items);
    if paths.is_empty() {
        if c.kind == K_COMPRESS {
            cmdline.push_str(" --compress");
            return spawn_exe(&cmdline);
        }
        return E_FAIL;
    }

    match c.kind {
        K_OPEN => {
            cmdline.push_str(" --open ");
            cmdline.push_str(&quote_arg(&paths[0]));
        }
        K_EXTRACT_HERE => {
            cmdline.push_str(" --extract-here ");
            cmdline.push_str(&quote_arg(&paths[0]));
        }
        K_EXTRACT_TO => {
            cmdline.push_str(" --extract-to ");
            cmdline.push_str(&quote_arg(&paths[0]));
        }
        K_COMPRESS => {
            cmdline.push_str(" --compress");
            for p in &paths {
                cmdline.push(' ');
                cmdline.push_str(&quote_arg(p));
            }
        }
        K_QUICK7Z => {
            cmdline.push_str(" --quick7z");
            for p in &paths {
                cmdline.push(' ');
                cmdline.push_str(&quote_arg(p));
            }
        }
        K_QUICKZIP => {
            cmdline.push_str(" --quickzip");
            for p in &paths {
                cmdline.push(' ');
                cmdline.push_str(&quote_arg(p));
            }
        }
        _ => return E_FAIL,
    }
    spawn_exe(&cmdline)
}

unsafe extern "system" fn cmd_get_flags(this: *mut c_void, out: *mut u32) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let c = &*(this as *const Command);
    *out = if c.kind == K_ROOT_FILE || c.kind == K_ROOT_BG {
        ECF_HASSUBCOMMANDS
    } else {
        ECF_DEFAULT
    };
    S_OK
}

unsafe extern "system" fn cmd_enum_sub_commands(
    this: *mut c_void,
    out: *mut *mut c_void,
) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    *out = ptr::null_mut();
    let c = &*(this as *const Command);
    if c.kind != K_ROOT_FILE && c.kind != K_ROOT_BG {
        return E_NOTIMPL;
    }
    let empty = {
        let g = c.children.lock().unwrap_or_else(|e| e.into_inner());
        g.is_empty()
    };
    if empty {
        let kinds = root_kinds(c.kind, ptr::null_mut());
        set_children(this, &kinds);
    }
    let en = Box::new(Enum {
        vtbl: &ENUM_VTBL as *const IEnumExplorerCommandVtbl,
        refs: AtomicU32::new(1),
        parent: this,
        pos: 0,
    });
    cmd_add_ref(this);
    *out = Box::into_raw(en) as *mut c_void;
    S_OK
}

/* ---------------- IEnumExplorerCommand ---------------- */

#[repr(C)]
struct Enum {
    vtbl: *const IEnumExplorerCommandVtbl,
    refs: AtomicU32,
    parent: *mut c_void,
    pos: usize,
}

#[repr(C)]
struct IEnumExplorerCommandVtbl {
    qi: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    next: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void, *mut u32) -> i32,
    skip: unsafe extern "system" fn(*mut c_void, u32) -> i32,
    reset: unsafe extern "system" fn(*mut c_void) -> i32,
    clone: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32,
}

static ENUM_VTBL: IEnumExplorerCommandVtbl = IEnumExplorerCommandVtbl {
    qi: enum_qi,
    add_ref: enum_add_ref,
    release: enum_release,
    next: enum_next,
    skip: enum_skip,
    reset: enum_reset,
    clone: enum_clone,
};

unsafe extern "system" fn enum_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> i32 {
    if riid.is_null() || ppv.is_null() {
        return E_INVALIDARG;
    }
    let r = &*riid;
    if r.is(&IID_IUNKNOWN) || r.is(&IID_IENUMEXPLORERCOMMAND) {
        *ppv = this;
        enum_add_ref(this);
        S_OK
    } else {
        *ppv = ptr::null_mut();
        E_NOINTERFACE
    }
}

unsafe extern "system" fn enum_add_ref(this: *mut c_void) -> u32 {
    let e = &*(this as *const Enum);
    e.refs.fetch_add(1, Ordering::SeqCst) + 1
}

unsafe extern "system" fn enum_release(this: *mut c_void) -> u32 {
    let e = &*(this as *const Enum);
    let prev = e.refs.fetch_sub(1, Ordering::SeqCst);
    if prev <= 1 {
        let parent = e.parent;
        drop(Box::from_raw(this as *mut Enum));
        cmd_release(parent);
        0
    } else {
        prev - 1
    }
}

unsafe extern "system" fn enum_next(
    this: *mut c_void,
    celt: u32,
    out: *mut *mut c_void,
    fetched: *mut u32,
) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let e = &mut *(this as *mut Enum);
    let root = &*(e.parent as *const Command);
    let kids = root.children.lock().unwrap_or_else(|err| err.into_inner());
    let mut count = 0u32;
    for i in 0..celt as usize {
        if e.pos + i < kids.len() {
            let child = kids[e.pos + i] as *mut c_void;
            cmd_add_ref(child);
            *out.add(i) = child;
            count += 1;
        } else {
            *out.add(i) = ptr::null_mut();
        }
    }
    e.pos += count as usize;
    if !fetched.is_null() {
        *fetched = count;
    }
    if count == celt {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "system" fn enum_skip(this: *mut c_void, celt: u32) -> i32 {
    let e = &mut *(this as *mut Enum);
    e.pos += celt as usize;
    S_OK
}

unsafe extern "system" fn enum_reset(this: *mut c_void) -> i32 {
    let e = &mut *(this as *mut Enum);
    e.pos = 0;
    S_OK
}

unsafe extern "system" fn enum_clone(_this: *mut c_void, out: *mut *mut c_void) -> i32 {
    if !out.is_null() {
        *out = ptr::null_mut();
    }
    E_NOTIMPL
}

/* ---------------- IClassFactory ---------------- */

#[repr(C)]
struct Factory {
    vtbl: *const IClassFactoryVtbl,
    refs: AtomicU32,
    kind: u8,
}

#[repr(C)]
struct IClassFactoryVtbl {
    qi: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    create_instance: unsafe extern "system" fn(
        *mut c_void,
        *mut c_void,
        *const Guid,
        *mut *mut c_void,
    ) -> i32,
    lock_server: unsafe extern "system" fn(*mut c_void, i32) -> i32,
}

static FACTORY_VTBL: IClassFactoryVtbl = IClassFactoryVtbl {
    qi: fac_qi,
    add_ref: fac_add_ref,
    release: fac_release,
    create_instance: fac_create_instance,
    lock_server: fac_lock_server,
};

unsafe extern "system" fn fac_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> i32 {
    if riid.is_null() || ppv.is_null() {
        return E_INVALIDARG;
    }
    let r = &*riid;
    if r.is(&IID_IUNKNOWN) || r.is(&IID_ICLASSFACTORY) {
        *ppv = this;
        fac_add_ref(this);
        S_OK
    } else {
        *ppv = ptr::null_mut();
        E_NOINTERFACE
    }
}

unsafe extern "system" fn fac_add_ref(this: *mut c_void) -> u32 {
    let f = &*(this as *const Factory);
    f.refs.fetch_add(1, Ordering::SeqCst) + 1
}

unsafe extern "system" fn fac_release(this: *mut c_void) -> u32 {
    let f = &*(this as *const Factory);
    let prev = f.refs.fetch_sub(1, Ordering::SeqCst);
    if prev <= 1 {
        drop(Box::from_raw(this as *mut Factory));
        0
    } else {
        prev - 1
    }
}

unsafe extern "system" fn fac_create_instance(
    this: *mut c_void,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> i32 {
    if ppv.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    if !outer.is_null() {
        return 0x8004_011Au32 as i32; // CLASS_E_NOAGGREGATION
    }
    let f = &*(this as *const Factory);
    let raw = new_command(f.kind);
    let hr = cmd_qi(raw, riid, ppv);
    if hr < 0 {
        cmd_release(raw);
    }
    hr
}

unsafe extern "system" fn fac_lock_server(_this: *mut c_void, _lock: i32) -> i32 {
    S_OK
}

/* ---------------- DLL 导出 ---------------- */

#[no_mangle]
pub extern "system" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> i32 {
    if rclsid.is_null() || riid.is_null() || ppv.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        *ppv = ptr::null_mut();
        let clsid = &*rclsid;
        let kind = if clsid.is(&CLSID_OPEN) {
            K_ROOT_FILE
        } else if clsid.is(&CLSID_COMPRESS) {
            K_ROOT_BG
        } else {
            return 0x8004_0154u32 as i32; // CLASS_E_CLASSNOTAVAILABLE
        };
        let fac = Box::new(Factory {
            vtbl: &FACTORY_VTBL as *const IClassFactoryVtbl,
            refs: AtomicU32::new(1),
            kind,
        });
        let raw = Box::into_raw(fac) as *mut c_void;
        let hr = fac_qi(raw, riid, ppv);
        if hr < 0 {
            fac_release(raw);
        }
        hr
    }
}

#[no_mangle]
pub extern "system" fn DllCanUnloadNow() -> i32 {
    // 常驻，不主动卸载，避免 Explorer 侧重新加载的边界问题
    S_FALSE
}
