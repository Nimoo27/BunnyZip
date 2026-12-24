//! 本地自测：通过 HKCU 注册的 CLSID 激活 bunnyzip_ctx.dll，遍历子菜单并调用 IExplorerCommand。
//! 用法：comtest <路径> [--invoke 子项序号]
//! 例：comtest "C:/.../test.7z" --invoke 1

use std::ffi::c_void;
use std::ptr;

#[repr(C)]
#[derive(Clone, Copy)]
struct Guid {
    d1: u32,
    d2: u16,
    d3: u16,
    d4: [u8; 8],
}

const CLSID_OPEN: Guid = Guid { d1: 0x7B1E2C4A, d2: 0x9D3F, d3: 0x4A6B, d4: [0x8E, 0x51, 0x2F, 0x4C, 0x6D, 0x8A, 0x1B, 0x01] };
const CLSID_COMPRESS: Guid = Guid { d1: 0x7B1E2C4A, d2: 0x9D3F, d3: 0x4A6B, d4: [0x8E, 0x51, 0x2F, 0x4C, 0x6D, 0x8A, 0x1B, 0x02] };
const IID_IEXPLORERCOMMAND: Guid = Guid { d1: 0xA08CE4D0, d2: 0xFA25, d3: 0x44AB, d4: [0xB5, 0x7C, 0xC7, 0xB1, 0xC3, 0x23, 0xE0, 0xB9] };
const IID_IENUMEXPLORERCOMMAND: Guid = Guid { d1: 0xA88826F8, d2: 0x186F, d3: 0x4987, d4: [0xAA, 0xDE, 0xEA, 0x0C, 0xEF, 0x8F, 0xBF, 0xE8] };

#[link(name = "ole32")]
extern "system" {
    fn CoInitializeEx(pv: *mut c_void, coinit: u32) -> i32;
    fn CoCreateInstance(rclsid: *const Guid, outer: *mut c_void, clsctx: u32, riid: *const Guid, ppv: *mut *mut c_void) -> i32;
    fn CoTaskMemFree(p: *mut c_void);
}

#[link(name = "shell32")]
extern "system" {
    fn SHCreateShellItemArrayFromIDLists(cidl: u32, rgpidl: *const *const c_void, out: *mut *mut c_void) -> i32;
    fn ILCreateFromPathW(psz: *const u16) -> *mut c_void;
    fn ILFree(pidl: *mut c_void);
}

#[repr(C)]
struct CmdVtbl {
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
    enum_sub: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32,
}

#[repr(C)]
struct EnumVtbl {
    qi: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    next: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void, *mut u32) -> i32,
    skip: unsafe extern "system" fn(*mut c_void, u32) -> i32,
    reset: unsafe extern "system" fn(*mut c_void) -> i32,
    clone: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn wstr(p: *mut u16) -> String {
    if p.is_null() {
        return "(null)".into();
    }
    let mut n = 0;
    while *p.add(n) != 0 {
        n += 1;
    }
    let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
    CoTaskMemFree(p as *mut c_void);
    s
}

unsafe fn test(clsid: &Guid, label: &str, item_path: &str, invoke_idx: Option<usize>) {
    let mut obj: *mut c_void = ptr::null_mut();
    let hr = CoCreateInstance(clsid, ptr::null_mut(), 1, &IID_IEXPLORERCOMMAND, &mut obj);
    if hr < 0 || obj.is_null() {
        println!("{}: CoCreateInstance FAILED hr=0x{:08X}", label, hr as u32);
        return;
    }
    let v = &**(obj as *mut *const CmdVtbl);
    let mut arr: *mut c_void = ptr::null_mut();
    let w = wide(item_path);
    let pidl = ILCreateFromPathW(w.as_ptr());
    if pidl.is_null() {
        println!("  ILCreateFromPathW failed for {:?}", item_path);
    } else {
        let pidls: [*const c_void; 1] = [pidl as *const c_void];
        let h2 = SHCreateShellItemArrayFromIDLists(1, pidls.as_ptr(), &mut arr);
        if h2 < 0 || arr.is_null() {
            println!("  SHCreateShellItemArrayFromIDLists failed 0x{:08X}", h2 as u32);
        }
        ILFree(pidl);
    }

    let mut t: *mut u16 = ptr::null_mut();
    let ht = (v.get_title)(obj, arr, &mut t);
    let mut ic: *mut u16 = ptr::null_mut();
    let hi = (v.get_icon)(obj, arr, &mut ic);
    let mut fl: u32 = 0;
    let hf = (v.get_flags)(obj, &mut fl);
    let mut st: u32 = 99;
    let hs = (v.get_state)(obj, arr, 0, &mut st);
    println!(
        "{}: title(hr=0x{:08X})={:?} icon(hr=0x{:08X})={:?} flags(hr=0x{:08X})={} state(hr=0x{:08X})={}",
        label, ht as u32, wstr(t), hi as u32, wstr(ic), hf as u32, fl, hs as u32, st
    );

    let mut en: *mut c_void = ptr::null_mut();
    let he = (v.enum_sub)(obj, &mut en);
    if he < 0 || en.is_null() {
        println!("  EnumSubCommands hr=0x{:08X}", he as u32);
    } else {
        // 确认 QI IEnumExplorerCommand
        let ev = &**(en as *mut *const EnumVtbl);
        let mut q: *mut c_void = ptr::null_mut();
        let hq = (ev.qi)(en, &IID_IENUMEXPLORERCOMMAND, &mut q);
        println!("  Enum QI IEnumExplorerCommand hr=0x{:08X}", hq as u32);
        if !q.is_null() {
            (ev.release)(q);
        }
        let mut idx = 0usize;
        loop {
            let mut child: *mut c_void = ptr::null_mut();
            let mut fetched: u32 = 0;
            let hn = (ev.next)(en, 1, &mut child, &mut fetched);
            if fetched == 0 || child.is_null() {
                println!("  Next end hr=0x{:08X}", hn as u32);
                break;
            }
            let cv = &**(child as *mut *const CmdVtbl);
            let mut ct: *mut u16 = ptr::null_mut();
            (cv.get_title)(child, arr, &mut ct);
            let mut cic: *mut u16 = ptr::null_mut();
            let hic = (cv.get_icon)(child, arr, &mut cic);
            let mut cfl: u32 = 0;
            (cv.get_flags)(child, &mut cfl);
            let mut cst: u32 = 99;
            (cv.get_state)(child, arr, 0, &mut cst);
            let mut inv_s = String::new();
            if invoke_idx == Some(idx) {
                let hi2 = (cv.invoke)(child, arr, ptr::null_mut());
                inv_s = format!("  <-- invoke hr=0x{:08X}", hi2 as u32);
            }
            println!(
                "  [{}] {:?} flags={} state={} icon_hr=0x{:08X}{}",
                idx,
                wstr(ct),
                cfl,
                cst,
                hic as u32,
                inv_s
            );
            (cv.release)(child);
            idx += 1;
        }
        (ev.release)(en);
    }
    (v.release)(obj);
}

fn main() {
    unsafe {
        CoInitializeEx(ptr::null_mut(), 0x2);
        let args: Vec<String> = std::env::args().skip(1).collect();
        let mut item = String::new();
        let mut invoke_idx: Option<usize> = None;
        let mut i = 0;
        while i < args.len() {
            if args[i] == "--invoke" && i + 1 < args.len() {
                invoke_idx = args[i + 1].parse().ok();
                i += 2;
            } else {
                item = args[i].replace('/', "\\");
                i += 1;
            }
        }
        if item.is_empty() {
            println!("usage: comtest <path> [--invoke N]");
            return;
        }
        println!("== item: {}", item);
        test(&CLSID_OPEN, "FILE-MENU", &item, invoke_idx);
        test(&CLSID_COMPRESS, "BG-MENU", &item, invoke_idx);
    }
}
