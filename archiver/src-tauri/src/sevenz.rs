//! 7z.dll 的 FFI 封装：打开压缩包、列出条目、解压（带进度回调）。
//! 接口与 GUID 对照 7-Zip 26.06 源码（CPP/7zip/Archive/IArchive.h、IStream.h、IProgress.h、PropID.h）。
#![allow(non_snake_case)]

use serde::Serialize;
use std::collections::HashMap;
use std::ffi::c_void;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

pub type HRESULT = i32;
const S_OK: HRESULT = 0;
const E_FAIL: HRESULT = -2147467259;
const E_NOINTERFACE: HRESULT = -2147467262;
const E_ABORT: HRESULT = -2147467260;
const E_INVALIDARG: HRESULT = -2147024809;
const E_NOTIMPL: HRESULT = -2147467263;

/* ---------------- GUID ---------------- */

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Guid {
    d1: u32,
    d2: u16,
    d3: u16,
    d4: [u8; 8],
}

const fn iid_7zip(group: u8, sub: u8) -> Guid {
    Guid { d1: 0x23170F69, d2: 0x40C1, d3: 0x278A, d4: [0, 0, 0, group, 0, sub, 0, 0] }
}

const fn clsid_format(id: u8) -> Guid {
    // {23170F69-40C1-278A-1000-000110<id>0000}；ArchiveExports.cpp 的 CLS_ARC_ID_ITEM = Data4[5]
    Guid { d1: 0x23170F69, d2: 0x40C1, d3: 0x278A, d4: [0x10, 0x00, 0x00, 0x01, 0x10, id, 0x00, 0x00] }
}

const IID_IUNKNOWN: Guid = Guid { d1: 0, d2: 0, d3: 0, d4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46] };
const IID_IINARCHIVE: Guid = iid_7zip(0x06, 0x60);
const IID_ISETPROPERTIES: Guid = iid_7zip(0x06, 0x03);
const IID_IARCHIVE_EXTRACT_CALLBACK: Guid = iid_7zip(0x06, 0x20);
const IID_ISEQUENTIAL_IN_STREAM: Guid = iid_7zip(0x03, 0x01);
const IID_ISEQUENTIAL_OUT_STREAM: Guid = iid_7zip(0x03, 0x02);
const IID_IINSTREAM: Guid = iid_7zip(0x03, 0x03);
const IID_ISTREAM_GET_SIZE: Guid = iid_7zip(0x03, 0x06);
const IID_IOUTARCHIVE: Guid = iid_7zip(0x06, 0xA0);
const IID_IARCHIVE_UPDATE_CALLBACK: Guid = iid_7zip(0x06, 0x80);
const IID_IPROGRESS: Guid = iid_7zip(0x00, 0x05);
const IID_IOUTSTREAM: Guid = iid_7zip(0x03, 0x04);
const IID_ICRYPTOGETTEXTPASSWORD: Guid = iid_7zip(0x05, 0x10);
const IID_ICRYPTOGETTEXTPASSWORD2: Guid = iid_7zip(0x05, 0x11);
const IID_IARCHIVE_OPEN_CALLBACK: Guid = iid_7zip(0x06, 0x10);

/* ---------------- Win32 ---------------- */

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
}

#[link(name = "oleaut32")]
extern "system" {
    fn SysFreeString(bstr: *mut u16);
    fn SysAllocString(s: *const u16) -> *mut u16;
}

fn dll_handle() -> Result<*mut c_void, String> {
    static HANDLE: OnceLock<usize> = OnceLock::new();
    let h = *HANDLE.get_or_init(|| unsafe {
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Ok(p) = std::env::var("ARCHIVER_7Z_DLL") {
            candidates.push(PathBuf::from(p));
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                candidates.push(dir.join("7z.dll"));
                candidates.push(dir.join("vendor").join("7zip").join("7z.dll"));
            }
        }
        candidates.push(PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../vendor/7zip/7z.dll"
        )));
        for c in candidates {
            if c.exists() {
                let wide: Vec<u16> = c.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
                let h = LoadLibraryW(wide.as_ptr());
                if !h.is_null() {
                    return h as usize;
                }
            }
        }
        0
    });
    if h == 0 {
        Err("找不到 7z.dll，请把它放在程序目录下".into())
    } else {
        Ok(h as *mut c_void)
    }
}

type CreateObjectFn = unsafe extern "system" fn(*const Guid, *const Guid, *mut *mut c_void) -> HRESULT;

fn create_object(clsid: &Guid, iid: &Guid) -> Result<*mut c_void, HRESULT> {
    let dll = dll_handle().map_err(|_| E_FAIL)?;
    let proc = unsafe { GetProcAddress(dll, b"CreateObject\0".as_ptr()) };
    if proc.is_null() {
        return Err(E_FAIL);
    }
    let f: CreateObjectFn = unsafe { std::mem::transmute(proc) };
    let mut obj: *mut c_void = std::ptr::null_mut();
    let hr = unsafe { f(clsid, iid, &mut obj) };
    if hr < 0 || obj.is_null() {
        Err(hr)
    } else {
        Ok(obj)
    }
}

unsafe fn vtbl<'a, T>(obj: *mut c_void) -> &'a T {
    &**(obj as *mut *const T)
}

/* ---------------- PROPVARIANT ---------------- */

const VT_EMPTY: u16 = 0;
const VT_I4: u16 = 3;
const VT_BSTR: u16 = 8;
const VT_BOOL: u16 = 11;
const VT_UI4: u16 = 19;
const VT_I8: u16 = 20;
const VT_UI8: u16 = 21;
const VT_FILETIME: u16 = 64;

#[repr(C)]
struct PropVariant {
    vt: u16,
    r1: u16,
    r2: u16,
    r3: u16,
    data: u64,
    /// PROPVARIANT 在 x64 上共 24 字节（联合体按 DECIMAL 16 字节对齐），数组传参时步长必须一致
    pad: u64,
}

impl PropVariant {
    fn empty() -> Self {
        Self { vt: VT_EMPTY, r1: 0, r2: 0, r3: 0, data: 0, pad: 0 }
    }
}

unsafe fn bstr_to_string(b: *mut u16) -> String {
    if b.is_null() {
        return String::new();
    }
    let byte_len = *(b as *const u32).offset(-1) as usize;
    let len = byte_len / 2;
    let s = String::from_utf16_lossy(std::slice::from_raw_parts(b, len));
    SysFreeString(b);
    s
}

fn wide16(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn alloc_bstr(s: &str) -> *mut u16 {
    let w = wide16(s);
    unsafe { SysAllocString(w.as_ptr()) }
}

/* ---------------- 密码回调对象（ICryptoGetTextPassword / ICryptoGetTextPassword2） ---------------- */

#[repr(C)]
struct ICrypto1Vtbl {
    qi: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    get_password: unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> HRESULT,
}

#[repr(C)]
struct Crypto1 {
    vtbl: *const ICrypto1Vtbl,
    refs: AtomicU32,
    password: String,
}

static CRYPTO1_VTBL: ICrypto1Vtbl = ICrypto1Vtbl {
    qi: c1_qi,
    add_ref: c1_add_ref,
    release: c1_release,
    get_password: c1_get_password,
};

unsafe extern "system" fn c1_qi(this: *mut c_void, iid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    let iid = &*iid;
    if *iid == IID_IUNKNOWN || *iid == IID_ICRYPTOGETTEXTPASSWORD {
        *out = this;
        (*(this as *mut Crypto1)).refs.fetch_add(1, Ordering::SeqCst);
        S_OK
    } else {
        *out = std::ptr::null_mut();
        E_NOINTERFACE
    }
}
unsafe extern "system" fn c1_add_ref(this: *mut c_void) -> u32 {
    (*(this as *mut Crypto1)).refs.fetch_add(1, Ordering::SeqCst) + 1
}
unsafe extern "system" fn c1_release(this: *mut c_void) -> u32 {
    let s = &*(this as *mut Crypto1);
    let prev = s.refs.fetch_sub(1, Ordering::SeqCst);
    if prev == 1 {
        drop(Box::from_raw(this as *mut Crypto1));
        0
    } else {
        prev - 1
    }
}
unsafe extern "system" fn c1_get_password(this: *mut c_void, out: *mut *mut u16) -> HRESULT {
    let s = &*(this as *mut Crypto1);
    *out = alloc_bstr(&s.password);
    if (*out).is_null() { E_FAIL } else { S_OK }
}

fn new_crypto1(password: &str) -> *mut Crypto1 {
    Box::into_raw(Box::new(Crypto1 {
        vtbl: &CRYPTO1_VTBL,
        refs: AtomicU32::new(1),
        password: password.to_string(),
    }))
}

#[repr(C)]
struct ICrypto2Vtbl {
    qi: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    get_password2: unsafe extern "system" fn(*mut c_void, *mut i32, *mut *mut u16) -> HRESULT,
}

#[repr(C)]
struct Crypto2 {
    vtbl: *const ICrypto2Vtbl,
    refs: AtomicU32,
    password: Option<String>,
}

static CRYPTO2_VTBL: ICrypto2Vtbl = ICrypto2Vtbl {
    qi: c2_qi,
    add_ref: c2_add_ref,
    release: c2_release,
    get_password2: c2_get_password2,
};

unsafe extern "system" fn c2_qi(this: *mut c_void, iid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    let iid = &*iid;
    if *iid == IID_IUNKNOWN || *iid == IID_ICRYPTOGETTEXTPASSWORD2 {
        *out = this;
        (*(this as *mut Crypto2)).refs.fetch_add(1, Ordering::SeqCst);
        S_OK
    } else {
        *out = std::ptr::null_mut();
        E_NOINTERFACE
    }
}
unsafe extern "system" fn c2_add_ref(this: *mut c_void) -> u32 {
    (*(this as *mut Crypto2)).refs.fetch_add(1, Ordering::SeqCst) + 1
}
unsafe extern "system" fn c2_release(this: *mut c_void) -> u32 {
    let s = &*(this as *mut Crypto2);
    let prev = s.refs.fetch_sub(1, Ordering::SeqCst);
    if prev == 1 {
        drop(Box::from_raw(this as *mut Crypto2));
        0
    } else {
        prev - 1
    }
}
unsafe extern "system" fn c2_get_password2(this: *mut c_void, defined: *mut i32, out: *mut *mut u16) -> HRESULT {
    let s = &*(this as *mut Crypto2);
    match &s.password {
        Some(p) => {
            if !defined.is_null() {
                *defined = 1;
            }
            *out = alloc_bstr(p);
            if (*out).is_null() { E_FAIL } else { S_OK }
        }
        None => {
            if !defined.is_null() {
                *defined = 0;
            }
            *out = std::ptr::null_mut();
            S_OK
        }
    }
}

fn new_crypto2(password: Option<&str>) -> *mut Crypto2 {
    Box::into_raw(Box::new(Crypto2 {
        vtbl: &CRYPTO2_VTBL,
        refs: AtomicU32::new(1),
        password: password.filter(|s| !s.is_empty()).map(|s| s.to_string()),
    }))
}

/* ---------------- IArchiveOpenCallback（提供打开加密头所需的密码） ---------------- */

#[repr(C)]
struct IOpenCbVtbl {
    qi: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    set_total: unsafe extern "system" fn(*mut c_void, *const u64, *const u64) -> HRESULT,
    set_completed: unsafe extern "system" fn(*mut c_void, *const u64, *const u64) -> HRESULT,
}

#[repr(C)]
struct OpenCallback {
    vtbl: *const IOpenCbVtbl,
    refs: AtomicU32,
    crypto: *mut Crypto1,
}

static OPEN_CB_VTBL: IOpenCbVtbl = IOpenCbVtbl {
    qi: ocb_qi,
    add_ref: ocb_add_ref,
    release: ocb_release,
    set_total: ocb_set_total,
    set_completed: ocb_set_completed,
};

unsafe extern "system" fn ocb_qi(this: *mut c_void, iid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    let iid = &*iid;
    let s = &*(this as *mut OpenCallback);
    if *iid == IID_ICRYPTOGETTEXTPASSWORD && !s.crypto.is_null() {
        c1_add_ref(s.crypto as *mut c_void);
        *out = s.crypto as *mut c_void;
        S_OK
    } else if *iid == IID_IUNKNOWN || *iid == IID_IARCHIVE_OPEN_CALLBACK {
        *out = this;
        s.refs.fetch_add(1, Ordering::SeqCst);
        S_OK
    } else {
        *out = std::ptr::null_mut();
        E_NOINTERFACE
    }
}
unsafe extern "system" fn ocb_add_ref(this: *mut c_void) -> u32 {
    (*(this as *mut OpenCallback)).refs.fetch_add(1, Ordering::SeqCst) + 1
}
unsafe extern "system" fn ocb_release(this: *mut c_void) -> u32 {
    let s = &*(this as *mut OpenCallback);
    let prev = s.refs.fetch_sub(1, Ordering::SeqCst);
    if prev == 1 {
        if !s.crypto.is_null() {
            c1_release(s.crypto as *mut c_void);
        }
        drop(Box::from_raw(this as *mut OpenCallback));
        0
    } else {
        prev - 1
    }
}
unsafe extern "system" fn ocb_set_total(_this: *mut c_void, _files: *const u64, _bytes: *const u64) -> HRESULT {
    S_OK
}
unsafe extern "system" fn ocb_set_completed(_this: *mut c_void, _files: *const u64, _bytes: *const u64) -> HRESULT {
    S_OK
}

/* ---------------- IInArchive ---------------- */

#[repr(C)]
struct IInArchiveVtbl {
    qi: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    open: unsafe extern "system" fn(*mut c_void, *mut c_void, *const u64, *mut c_void) -> HRESULT,
    close: unsafe extern "system" fn(*mut c_void) -> HRESULT,
    get_number_of_items: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT,
    get_property: unsafe extern "system" fn(*mut c_void, u32, u32, *mut PropVariant) -> HRESULT,
    extract: unsafe extern "system" fn(*mut c_void, *const u32, u32, i32, *mut c_void) -> HRESULT,
    get_archive_property: unsafe extern "system" fn(*mut c_void, u32, *mut PropVariant) -> HRESULT,
    get_number_of_properties: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT,
    get_property_info: unsafe extern "system" fn(*mut c_void, u32, *mut *mut u16, *mut u32, *mut u16) -> HRESULT,
    get_number_of_archive_properties: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT,
    get_archive_property_info: unsafe extern "system" fn(*mut c_void, u32, *mut *mut u16, *mut u32, *mut u16) -> HRESULT,
}

// PROPID（CPP/7zip/PropID.h）
const KPID_PATH: u32 = 3;
const KPID_ISDIR: u32 = 6;
const KPID_SIZE: u32 = 7;
const KPID_PACKSIZE: u32 = 8;
const KPID_ATTRIB: u32 = 9;
const KPID_MTIME: u32 = 12;
const KPID_ENCRYPTED: u32 = 15;
const KPID_CRC: u32 = 19;
const KPID_METHOD: u32 = 22;
const KPID_HOSTOS: u32 = 23;
const KPID_COMMENT: u32 = 28;

unsafe fn prop_str(obj: *mut c_void, index: u32, prop: u32) -> String {
    let v = vtbl::<IInArchiveVtbl>(obj);
    let mut pv = PropVariant::empty();
    if (v.get_property)(obj, index, prop, &mut pv) < 0 {
        return String::new();
    }
    if pv.vt == VT_BSTR {
        bstr_to_string(pv.data as *mut u16)
    } else {
        String::new()
    }
}

unsafe fn prop_u64(obj: *mut c_void, index: u32, prop: u32) -> u64 {
    let v = vtbl::<IInArchiveVtbl>(obj);
    let mut pv = PropVariant::empty();
    if (v.get_property)(obj, index, prop, &mut pv) < 0 {
        return 0;
    }
    match pv.vt {
        VT_UI8 | VT_I8 | VT_FILETIME => pv.data,
        VT_UI4 => (pv.data & 0xFFFF_FFFF) as u32 as u64,
        VT_I4 => ((pv.data & 0xFFFF_FFFF) as u32 as i32) as i64 as u64,
        VT_BOOL => {
            if (pv.data & 0xFFFF) != 0 {
                1
            } else {
                0
            }
        }
        _ => 0,
    }
}

/* ---------------- IInStream（读取本地文件） ---------------- */

#[repr(C)]
struct IInStreamVtbl {
    qi: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    read: unsafe extern "system" fn(*mut c_void, *mut c_void, u32, *mut u32) -> HRESULT,
    seek: unsafe extern "system" fn(*mut c_void, i64, u32, *mut u64) -> HRESULT,
}

#[repr(C)]
struct FileInStream {
    vtbl: *const IInStreamVtbl,
    refs: AtomicU32,
    file: Mutex<File>,
}

static IN_STREAM_VTBL: IInStreamVtbl = IInStreamVtbl {
    qi: stream_qi,
    add_ref: stream_add_ref,
    release: stream_release,
    read: stream_read,
    seek: stream_seek,
};

unsafe extern "system" fn stream_qi(this: *mut c_void, iid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    let iid = &*iid;
    if *iid == IID_IUNKNOWN || *iid == IID_ISEQUENTIAL_IN_STREAM || *iid == IID_IINSTREAM {
        *out = this;
        (*(this as *mut FileInStream)).refs.fetch_add(1, Ordering::SeqCst);
        S_OK
    } else {
        *out = std::ptr::null_mut();
        E_NOINTERFACE
    }
}
unsafe extern "system" fn stream_add_ref(this: *mut c_void) -> u32 {
    (*(this as *mut FileInStream)).refs.fetch_add(1, Ordering::SeqCst) + 1
}
unsafe extern "system" fn stream_release(this: *mut c_void) -> u32 {
    let s = &*(this as *mut FileInStream);
    let prev = s.refs.fetch_sub(1, Ordering::SeqCst);
    if prev == 1 {
        drop(Box::from_raw(this as *mut FileInStream));
        0
    } else {
        prev - 1
    }
}
unsafe extern "system" fn stream_read(this: *mut c_void, data: *mut c_void, size: u32, processed: *mut u32) -> HRESULT {
    let s = &*(this as *mut FileInStream);
    let mut f = s.file.lock().unwrap_or_else(|e| e.into_inner());
    let buf = std::slice::from_raw_parts_mut(data as *mut u8, size as usize);
    match f.read(buf) {
        Ok(n) => {
            if !processed.is_null() {
                *processed = n as u32;
            }
            S_OK
        }
        Err(_) => {
            if !processed.is_null() {
                *processed = 0;
            }
            E_FAIL
        }
    }
}
unsafe extern "system" fn stream_seek(this: *mut c_void, offset: i64, origin: u32, new_pos: *mut u64) -> HRESULT {
    let s = &*(this as *mut FileInStream);
    let mut f = s.file.lock().unwrap_or_else(|e| e.into_inner());
    let from = match origin {
        0 => SeekFrom::Start(offset as u64),
        1 => SeekFrom::Current(offset),
        2 => SeekFrom::End(offset),
        _ => return E_INVALIDARG,
    };
    match f.seek(from) {
        Ok(p) => {
            if !new_pos.is_null() {
                *new_pos = p;
            }
            S_OK
        }
        Err(_) => E_FAIL,
    }
}

fn new_in_stream(file: File) -> *mut c_void {
    let b = Box::new(FileInStream {
        vtbl: &IN_STREAM_VTBL,
        refs: AtomicU32::new(1),
        file: Mutex::new(file),
    });
    Box::into_raw(b) as *mut c_void
}

/* ---------------- ISequentialOutStream（写入解压文件） ---------------- */

#[repr(C)]
struct IOutStreamVtbl {
    qi: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    write: unsafe extern "system" fn(*mut c_void, *const c_void, u32, *mut u32) -> HRESULT,
}

#[repr(C)]
struct FileOutStream {
    vtbl: *const IOutStreamVtbl,
    refs: AtomicU32,
    file: Mutex<File>,
    cb: *mut ExtractCallback,
}

static OUT_STREAM_VTBL: IOutStreamVtbl = IOutStreamVtbl {
    qi: out_qi,
    add_ref: out_add_ref,
    release: out_release,
    write: out_write,
};

unsafe extern "system" fn out_qi(this: *mut c_void, iid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    let iid = &*iid;
    if *iid == IID_IUNKNOWN || *iid == IID_ISEQUENTIAL_OUT_STREAM {
        *out = this;
        (*(this as *mut FileOutStream)).refs.fetch_add(1, Ordering::SeqCst);
        S_OK
    } else {
        *out = std::ptr::null_mut();
        E_NOINTERFACE
    }
}
unsafe extern "system" fn out_add_ref(this: *mut c_void) -> u32 {
    (*(this as *mut FileOutStream)).refs.fetch_add(1, Ordering::SeqCst) + 1
}
unsafe extern "system" fn out_release(this: *mut c_void) -> u32 {
    let s = &*(this as *mut FileOutStream);
    let prev = s.refs.fetch_sub(1, Ordering::SeqCst);
    if prev == 1 {
        drop(Box::from_raw(this as *mut FileOutStream));
        0
    } else {
        prev - 1
    }
}
unsafe extern "system" fn out_write(this: *mut c_void, data: *const c_void, size: u32, processed: *mut u32) -> HRESULT {
    let s = &*(this as *mut FileOutStream);
    let mut f = s.file.lock().unwrap_or_else(|e| e.into_inner());
    let buf = std::slice::from_raw_parts(data as *const u8, size as usize);
    match f.write(buf) {
        Ok(n) => {
            if !processed.is_null() {
                *processed = n as u32;
            }
            let cb = &*s.cb;
            if let Ok(mut inner) = cb.inner.try_lock() {
                inner.cur_written += n as u64;
                inner.emit(false);
            }
            S_OK
        }
        Err(_) => {
            if !processed.is_null() {
                *processed = 0;
            }
            E_FAIL
        }
    }
}

/* ---------------- IArchiveExtractCallback ---------------- */

#[repr(C)]
struct IExtractCbVtbl {
    qi: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    set_total: unsafe extern "system" fn(*mut c_void, u64) -> HRESULT,
    set_completed: unsafe extern "system" fn(*mut c_void, *const u64) -> HRESULT,
    get_stream: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void, i32) -> HRESULT,
    prepare_operation: unsafe extern "system" fn(*mut c_void, i32) -> HRESULT,
    set_operation_result: unsafe extern "system" fn(*mut c_void, i32) -> HRESULT,
}

type ProgressFn = Box<dyn Fn(u64, u64, Option<&str>, bool) + Send>;

struct ExtractInner {
    entries: Vec<Entry>,
    out_dir: PathBuf,
    /// 指定时按该映射把条目平铺成 out_dir 下的文件名（预览图片用），不再保留目录结构
    flat: Option<HashMap<u32, String>>,
    /// true 时只校验数据与 CRC，不写任何文件（测试压缩包）
    test_mode: bool,
    total: u64,
    done: u64,
    /// 7z 通过 SetCompleted 回报的累计已处理字节数
    cb_done: u64,
    cur_index: Option<u32>,
    cur_written: u64,
    cur_total: u64,
    conflict: Conflict,
    progress: Option<ProgressFn>,
    errors: Vec<String>,
    cancelled: Arc<AtomicBool>,
    last_emit: Instant,
}

impl ExtractInner {
    fn emit(&mut self, force: bool) {
        let Some(p) = &self.progress else { return };
        if !force && self.last_emit.elapsed().as_millis() < 40 {
            return;
        }
        self.last_emit = Instant::now();
        let done = (self.done + self.cur_written).max(self.cb_done).min(self.total.max(1));
        let cur = self
            .cur_index
            .and_then(|i| self.entries.get(i as usize))
            .map(|e| e.path.clone());
        p(done, self.total, cur.as_deref(), force);
    }
}

#[repr(C)]
struct ExtractCallback {
    vtbl: *const IExtractCbVtbl,
    refs: AtomicU32,
    /// 提供密码的对象（ICryptoGetTextPassword），没有密码时为 null
    crypto: *mut Crypto1,
    inner: Mutex<ExtractInner>,
}

static EXTRACT_CB_VTBL: IExtractCbVtbl = IExtractCbVtbl {
    qi: cb_qi,
    add_ref: cb_add_ref,
    release: cb_release,
    set_total: cb_set_total,
    set_completed: cb_set_completed,
    get_stream: cb_get_stream,
    prepare_operation: cb_prepare,
    set_operation_result: cb_result,
};

unsafe extern "system" fn cb_qi(this: *mut c_void, iid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    let iid = &*iid;
    let s = &*(this as *mut ExtractCallback);
    if *iid == IID_ICRYPTOGETTEXTPASSWORD && !s.crypto.is_null() {
        c1_add_ref(s.crypto as *mut c_void);
        *out = s.crypto as *mut c_void;
        S_OK
    } else if *iid == IID_IUNKNOWN || *iid == IID_IARCHIVE_EXTRACT_CALLBACK {
        *out = this;
        s.refs.fetch_add(1, Ordering::SeqCst);
        S_OK
    } else {
        *out = std::ptr::null_mut();
        E_NOINTERFACE
    }
}
unsafe extern "system" fn cb_add_ref(this: *mut c_void) -> u32 {
    (*(this as *mut ExtractCallback)).refs.fetch_add(1, Ordering::SeqCst) + 1
}
unsafe extern "system" fn cb_release(this: *mut c_void) -> u32 {
    let s = &*(this as *mut ExtractCallback);
    let prev = s.refs.fetch_sub(1, Ordering::SeqCst);
    if prev == 1 {
        if !s.crypto.is_null() {
            c1_release(s.crypto as *mut c_void);
        }
        drop(Box::from_raw(this as *mut ExtractCallback));
        0
    } else {
        prev - 1
    }
}
unsafe extern "system" fn cb_set_total(this: *mut c_void, total: u64) -> HRESULT {
    let cb = &*(this as *mut ExtractCallback);
    if let Ok(mut inner) = cb.inner.try_lock() {
        if inner.total == 0 {
            inner.total = total;
        }
    }
    S_OK
}
unsafe extern "system" fn cb_set_completed(this: *mut c_void, complete: *const u64) -> HRESULT {
    let cb = &*(this as *mut ExtractCallback);
    if let Ok(mut inner) = cb.inner.try_lock() {
        if inner.cancelled.load(Ordering::Relaxed) {
            return E_ABORT;
        }
        if !complete.is_null() {
            let c = *complete;
            if c > inner.cb_done {
                inner.cb_done = c;
            }
        }
        inner.emit(false);
    }
    S_OK
}
unsafe extern "system" fn cb_prepare(_this: *mut c_void, _mode: i32) -> HRESULT {
    S_OK
}
unsafe extern "system" fn cb_result(this: *mut c_void, op_res: i32) -> HRESULT {
    let cb = &*(this as *mut ExtractCallback);
    if let Ok(mut inner) = cb.inner.try_lock() {
        if op_res != 0 {
            let msg = match op_res {
                1 => "不支持的压缩方法",
                2 => "数据错误",
                3 => "CRC 校验错误",
                4 => "数据不可用",
                5 => "数据意外结束",
                6 => "数据后有多余内容",
                7 => "不是压缩包",
                8 => "压缩包头损坏",
                9 => "密码错误",
                _ => "解压错误",
            };
            let name = inner
                .cur_index
                .and_then(|i| inner.entries.get(i as usize))
                .map(|e| e.path.clone())
                .unwrap_or_default();
            inner.errors.push(format!("{}: {}", name, msg));
        }
        if inner.cur_index.take().is_some() {
            let w = if inner.test_mode && inner.cur_written == 0 { inner.cur_total } else { inner.cur_written };
            inner.done += w;
            inner.cur_written = 0;
            inner.cur_total = 0;
        }
        inner.emit(true);
    }
    S_OK
}
unsafe extern "system" fn cb_get_stream(
    this: *mut c_void,
    index: u32,
    out_stream: *mut *mut c_void,
    ask_mode: i32,
) -> HRESULT {
    *out_stream = std::ptr::null_mut();
    let cb = &*(this as *mut ExtractCallback);
    let mut inner = cb.inner.lock().unwrap_or_else(|e| e.into_inner());
    if inner.cancelled.load(Ordering::Relaxed) {
        return E_ABORT;
    }
    if ask_mode != 0 {
        // 测试模式：只记录当前条目，不写文件；7z 会解码并校验 CRC
        if inner.test_mode {
            let size = inner.entries.get(index as usize).filter(|e| !e.is_dir).map(|e| e.size);
            if let Some(size) = size {
                inner.cur_index = Some(index);
                inner.cur_written = 0;
                inner.cur_total = size;
                inner.emit(true);
            }
        }
        return S_OK;
    }
    let entry = match inner.entries.get(index as usize) {
        Some(e) => e.clone(),
        None => return E_FAIL,
    };
    let rel = sanitize_path(&entry.path);
    if rel.as_os_str().is_empty() {
        return S_OK;
    }
    let mut out_path = match &inner.flat {
        Some(map) => match map.get(&index) {
            Some(n) => inner.out_dir.join(n),
            None => inner.out_dir.join(&rel),
        },
        None => inner.out_dir.join(&rel),
    };
    if entry.is_dir {
        let _ = fs::create_dir_all(&out_path);
        return S_OK;
    }
    if inner.flat.is_none() && inner.conflict != Conflict::Overwrite && out_path.exists() {
        match inner.conflict {
            Conflict::Skip => {
                inner.cur_index = Some(index);
                inner.cur_written = 0;
                inner.cur_total = entry.size;
                inner.emit(true);
                return S_OK;
            }
            Conflict::Rename => {
                out_path = unique_path(&out_path);
            }
            Conflict::Overwrite => {}
        }
    }
    if let Some(parent) = out_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let file = match File::create(&out_path) {
        Ok(f) => f,
        Err(e) => {
            inner.errors.push(format!("无法创建 {}: {}", out_path.display(), e));
            return E_FAIL;
        }
    };
    inner.cur_index = Some(index);
    inner.cur_written = 0;
    inner.cur_total = entry.size;
    inner.emit(true);

    let os = Box::new(FileOutStream {
        vtbl: &OUT_STREAM_VTBL,
        refs: AtomicU32::new(1),
        file: Mutex::new(file),
        cb: this as *mut ExtractCallback,
    });
    *out_stream = Box::into_raw(os) as *mut c_void;
    S_OK
}

/* ---------------- 路径处理 ---------------- */

pub fn sanitize_path(rel: &str) -> PathBuf {
    let mut out = PathBuf::new();
    for part in rel.replace('\\', "/").split('/') {
        if part.is_empty() || part == "." || part == ".." {
            continue;
        }
        let clean: String = part
            .chars()
            .filter(|c| !matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|'))
            .collect();
        if clean.is_empty() {
            continue;
        }
        out.push(clean);
    }
    out
}

/* ---------------- 对外 API ---------------- */

#[derive(Clone, Debug, Serialize)]
pub struct Entry {
    pub index: u32,
    pub path: String,
    pub name: String,
    pub size: u64,
    pub packed: u64,
    /// Unix 毫秒；0 表示未知
    pub mtime: i64,
    pub is_dir: bool,
    pub encrypted: bool,
    pub crc: u32,
    /// 压缩方式（7z.dll kpidMethod），如 "LZMA2:24"、"Deflate"
    pub method: String,
    /// 文件属性位（FILE_ATTRIBUTE_*）
    pub attrib: u32,
    /// 条目备注（kpidComment），多数压缩包为空
    pub comment: String,
    /// 来源系统（kpidHostOS），如 "FAT"、"NTFS"、"Unix"
    pub host_os: String,
}

#[derive(Serialize)]
pub struct ArchiveInfo {
    pub path: String,
    pub name: String,
    pub format: String,
    pub entries: Vec<Entry>,
    pub total_size: u64,
    pub packed_size: u64,
    pub encrypted: bool,
}

/// 解压时目标文件已存在时的处理方式
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Conflict {
    Overwrite,
    Rename,
    Skip,
}

/// 生成不冲突的文件名：name (2).ext、name (3).ext …
fn unique_path(path: &Path) -> PathBuf {
    let parent = path.parent().unwrap_or_else(|| Path::new(""));
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let ext = path.extension().map(|s| s.to_string_lossy().to_string());
    for i in 2..10000u32 {
        let name = match &ext {
            Some(e) if !e.is_empty() => format!("{} ({}).{}", stem, i, e),
            _ => format!("{} ({})", stem, i),
        };
        let cand = parent.join(name);
        if !cand.exists() {
            return cand;
        }
    }
    path.to_path_buf()
}

pub struct Archive {
    obj: *mut c_void,
    pub format_id: u8,
    pub entries: Vec<Entry>,
    pub path: PathBuf,
    password: Option<String>,
}

unsafe impl Send for Archive {}

impl Drop for Archive {
    fn drop(&mut self) {
        unsafe {
            let v = vtbl::<IInArchiveVtbl>(self.obj);
            (v.close)(self.obj);
            (v.release)(self.obj);
        }
    }
}

const FORMAT_NAMES: &[(u8, &str)] = &[
    (7, "7z"),
    (1, "zip"),
    (0xCC, "rar"),
    (3, "rar"),
    (0xEE, "tar"),
    (0xEF, "gzip"),
    (0xC, "xz"),
    (2, "bzip2"),
    (0xE, "zstd"),
    (0xF, "zstd"),
    (0xE7, "iso"),
    (8, "cab"),
    (0xE6, "wim"),
    (0xA, "lzma"),
];

fn ext_to_id(ext: &str) -> Option<u8> {
    Some(match ext {
        "7z" => 7,
        "zip" | "jar" | "apk" | "docx" | "xlsx" | "pptx" | "epub" | "odt" | "ods" => 1,
        "rar" => 0xCC,
        "tar" | "ova" => 0xEE,
        "gz" | "tgz" | "gzip" => 0xEF,
        "xz" | "txz" => 0xC,
        "bz2" | "tbz2" | "tbz" | "bzip2" => 2,
        "zst" | "tzst" => 0xE,
        "iso" | "img" => 0xE7,
        "cab" => 8,
        "wim" | "swm" | "esd" => 0xE6,
        "lzma" => 0xA,
        _ => return None,
    })
}

fn filetime_to_unix_ms(ft: u64) -> i64 {
    if ft == 0 {
        return 0;
    }
    const EPOCH_DIFF: i64 = 116_444_736_000_000_000;
    let v = ft as i64;
    if v <= EPOCH_DIFF {
        0
    } else {
        (v - EPOCH_DIFF) / 10_000
    }
}

pub fn open(path: &Path) -> Result<Archive, String> {
    open_with_password(path, None)
}

/// 打开压缩包；密码用于加密头的压缩包（如勾选“加密文件名”的 7z）
pub fn open_with_password(path: &Path, password: Option<&str>) -> Result<Archive, String> {
    let dll = dll_handle()?;
    let _ = dll;
    let file = File::open(path).map_err(|e| format!("无法打开文件：{}", e))?;
    let pw: Option<String> = password.filter(|s| !s.is_empty()).map(|s| s.to_string());

    let mut order: Vec<u8> = Vec::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        if let Some(id) = ext_to_id(&ext.to_ascii_lowercase()) {
            order.push(id);
            if id == 0xCC {
                order.push(3);
            }
        }
    }
    for (id, _) in FORMAT_NAMES {
        if !order.contains(id) {
            order.push(*id);
        }
    }

    for id in order {
        let clsid = clsid_format(id);
        let obj = match create_object(&clsid, &IID_IINARCHIVE) {
            Ok(o) => o,
            Err(hr) => {
                eprintln!("[7z] CreateObject id=0x{:02X} hr=0x{:08X}", id, hr as u32);
                continue;
            }
        };
        let stream = new_in_stream(match file.try_clone() {
            Ok(f) => f,
            Err(e) => return Err(format!("无法读取文件：{}", e)),
        });
        let max_pos: u64 = 1 << 20;
        let v = unsafe { vtbl::<IInArchiveVtbl>(obj) };
        let open_cb = match &pw {
            Some(p) => Box::into_raw(Box::new(OpenCallback {
                vtbl: &OPEN_CB_VTBL,
                refs: AtomicU32::new(1),
                crypto: new_crypto1(p),
            })) as *mut c_void,
            None => std::ptr::null_mut(),
        };
        let hr = unsafe {
            (v.open)(
                obj,
                stream,
                &max_pos as *const u64,
                open_cb as *mut c_void,
            )
        };
        if !open_cb.is_null() {
            unsafe {
                let cv = vtbl::<IOpenCbVtbl>(open_cb);
                (cv.release)(open_cb);
            }
        }
        unsafe {
            let sv = vtbl::<IInStreamVtbl>(stream);
            (sv.release)(stream);
        }
        if hr == S_OK {
            eprintln!("[7z] Open ok id=0x{:02X}", id);
            let mut entries = Vec::new();
            let mut n: u32 = 0;
            unsafe {
                (v.get_number_of_items)(obj, &mut n);
            }
            for i in 0..n {
                unsafe {
                    let raw_path = prop_str(obj, i, KPID_PATH);
                    let path_norm = raw_path.replace('\\', "/");
                    let name = path_norm
                        .rsplit('/')
                        .next()
                        .unwrap_or("")
                        .to_string();
                    let is_dir = prop_u64(obj, i, KPID_ISDIR) != 0;
                    let size = prop_u64(obj, i, KPID_SIZE);
                    let packed = prop_u64(obj, i, KPID_PACKSIZE);
                    let mtime = filetime_to_unix_ms(prop_u64(obj, i, KPID_MTIME));
                    let encrypted = prop_u64(obj, i, KPID_ENCRYPTED) != 0;
                    let crc = prop_u64(obj, i, KPID_CRC) as u32;
                    let method = prop_str(obj, i, KPID_METHOD);
                    let attrib = prop_u64(obj, i, KPID_ATTRIB) as u32;
                    let comment = prop_str(obj, i, KPID_COMMENT);
                    let host_os = prop_str(obj, i, KPID_HOSTOS);
                    entries.push(Entry {
                        index: i,
                        path: path_norm,
                        name,
                        size,
                        packed,
                        mtime,
                        is_dir,
                        encrypted,
                        crc,
                        method,
                        attrib,
                        comment,
                        host_os,
                    });
                }
            }
            return Ok(Archive {
                obj,
                format_id: id,
                entries,
                path: path.to_path_buf(),
                password: pw,
            });
        } else {
            eprintln!("[7z] Open fail id=0x{:02X} hr=0x{:08X}", id, hr as u32);
            unsafe {
                (v.release)(obj);
            }
        }
    }
    if pw.is_some() {
        Err("密码错误或压缩包已损坏".into())
    } else {
        Err("无法识别的压缩包格式，或文件已损坏".into())
    }
}

impl Archive {
    pub fn format_name(&self) -> &'static str {
        FORMAT_NAMES
            .iter()
            .find(|(id, _)| *id == self.format_id)
            .map(|(_, n)| *n)
            .unwrap_or("未知")
    }

    pub fn info(&self) -> ArchiveInfo {
        let total_size: u64 = self
            .entries
            .iter()
            .filter(|e| !e.is_dir)
            .map(|e| e.size)
            .sum();
        let packed_size: u64 = self
            .entries
            .iter()
            .filter(|e| !e.is_dir)
            .map(|e| e.packed)
            .sum();
        let encrypted = self.entries.iter().any(|e| e.encrypted);
        ArchiveInfo {
            path: self.path.to_string_lossy().to_string(),
            name: self
                .path
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default(),
            format: self.format_name().to_string(),
            entries: self.entries.clone(),
            total_size,
            packed_size,
            encrypted,
        }
    }

    pub fn password(&self) -> Option<&str> {
        self.password.as_deref()
    }

    pub fn set_password(&mut self, password: Option<String>) {
        self.password = password.filter(|s| !s.is_empty());
    }

    pub fn extract_all<F>(
        &self,
        out_dir: &Path,
        cancelled: Arc<AtomicBool>,
        conflict: Conflict,
        progress: F,
    ) -> Result<Vec<String>, String>
    where
        F: Fn(u64, u64, Option<&str>, bool) + Send + 'static,
    {
        self.extract_indices(None, None, out_dir, false, conflict, cancelled, progress)
    }

    /// 只解压指定下标的条目（保持压缩包内目录结构，写到 out_dir 下）
    pub fn extract_some<F>(&self, indices: &[u32], out_dir: &Path, progress: F) -> Result<(), String>
    where
        F: Fn(u64, u64, Option<&str>, bool) + Send + 'static,
    {
        if indices.is_empty() {
            return Ok(());
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        self.extract_indices(Some(indices), None, out_dir, false, Conflict::Overwrite, cancelled, progress)
            .map(|_| ())
    }

    /// 解压指定条目（保留压缩包内目录结构），支持取消与同名冲突策略
    pub fn extract_selected<F>(
        &self,
        indices: &[u32],
        out_dir: &Path,
        cancelled: Arc<AtomicBool>,
        conflict: Conflict,
        progress: F,
    ) -> Result<(), String>
    where
        F: Fn(u64, u64, Option<&str>, bool) + Send + 'static,
    {
        if indices.is_empty() {
            return Ok(());
        }
        self.extract_indices(Some(indices), None, out_dir, false, conflict, cancelled, progress)
            .map(|_| ())
    }

    /// 只解压指定条目，并按 `names`（下标 → 文件名）平铺写到 out_dir 根下
    pub fn extract_flat<F>(
        &self,
        indices: &[u32],
        out_dir: &Path,
        names: &HashMap<u32, String>,
        progress: F,
    ) -> Result<(), String>
    where
        F: Fn(u64, u64, Option<&str>, bool) + Send + 'static,
    {
        if indices.is_empty() {
            return Ok(());
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        self.extract_indices(Some(indices), Some(names.clone()), out_dir, false, Conflict::Overwrite, cancelled, progress)
            .map(|_| ())
    }

    /// 测试压缩包：解码所有条目并校验 CRC，不写出任何文件
    pub fn test<F>(&self, cancelled: Arc<AtomicBool>, progress: F) -> Result<TestStats, String>
    where
        F: Fn(u64, u64, Option<&str>, bool) + Send + 'static,
    {
        let total: u64 = self.entries.iter().filter(|e| !e.is_dir).map(|e| e.size).sum();
        let items = self.entries.iter().filter(|e| !e.is_dir).count();
        let t0 = Instant::now();
        self.extract_indices(None, None, Path::new(""), true, Conflict::Overwrite, cancelled, progress)?;
        Ok(TestStats {
            items,
            bytes: total,
            elapsed_ms: t0.elapsed().as_millis() as u64,
        })
    }

    fn extract_indices<F>(
        &self,
        indices: Option<&[u32]>,
        flat: Option<HashMap<u32, String>>,
        out_dir: &Path,
        test_mode: bool,
        conflict: Conflict,
        cancelled: Arc<AtomicBool>,
        progress: F,
    ) -> Result<Vec<String>, String>
    where
        F: Fn(u64, u64, Option<&str>, bool) + Send + 'static,
    {
        let total: u64 = match indices {
            Some(list) => list
                .iter()
                .filter_map(|&i| self.entries.get(i as usize))
                .filter(|e| !e.is_dir)
                .map(|e| e.size)
                .sum(),
            None => self
                .entries
                .iter()
                .filter(|e| !e.is_dir)
                .map(|e| e.size)
                .sum(),
        };
        if !test_mode {
            fs::create_dir_all(out_dir).map_err(|e| format!("无法创建目标文件夹：{}", e))?;
        }

        let crypto = match &self.password {
            Some(p) => new_crypto1(p),
            None => std::ptr::null_mut(),
        };
        let cb = Box::new(ExtractCallback {
            vtbl: &EXTRACT_CB_VTBL,
            refs: AtomicU32::new(1),
            crypto,
            inner: Mutex::new(ExtractInner {
                entries: self.entries.clone(),
                out_dir: out_dir.to_path_buf(),
                flat,
                test_mode,
                total,
                done: 0,
                cb_done: 0,
                cur_index: None,
                cur_written: 0,
                cur_total: 0,
                conflict,
                progress: Some(Box::new(progress)),
                errors: Vec::new(),
                cancelled,
                last_emit: Instant::now(),
            }),
        });
        let cb_ptr = Box::into_raw(cb);

        let v = unsafe { vtbl::<IInArchiveVtbl>(self.obj) };
        let (ptr, count) = match indices {
            Some(list) => (list.as_ptr(), list.len() as u32),
            None => (std::ptr::null(), 0xFFFF_FFFF),
        };
        let hr = unsafe {
            (v.extract)(
                self.obj,
                ptr,
                count,
                if test_mode { 1 } else { 0 },
                cb_ptr as *mut c_void,
            )
        };

        let cb = unsafe { Box::from_raw(cb_ptr) };
        if !cb.crypto.is_null() {
            unsafe {
                c1_release(cb.crypto as *mut c_void);
            }
        }
        let inner = cb.inner.lock().unwrap_or_else(|e| e.into_inner());
        if hr == E_ABORT {
            return Err("已取消".into());
        }
        if hr < 0 && inner.errors.is_empty() {
            return Err(format!("处理失败（错误码 0x{:08X}）", hr as u32));
        }
        if !inner.errors.is_empty() {
            let mut msg = inner.errors.join("；");
            if msg.len() > 300 {
                msg.truncate(300);
                msg.push('…');
            }
            return Err(msg);
        }
        Ok(Vec::new())
    }
}

#[derive(Clone, Serialize)]
pub struct TestStats {
    pub items: usize,
    pub bytes: u64,
    pub elapsed_ms: u64,
}

/* ---------------- 压缩（IOutArchive + IArchiveUpdateCallback） ---------------- */

#[repr(C)]
struct IOutArchiveVtbl {
    qi: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    update_items: unsafe extern "system" fn(*mut c_void, *mut c_void, u32, *mut c_void) -> HRESULT,
    get_file_time_type: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT,
}

#[repr(C)]
struct ISetPropsVtbl {
    qi: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    set_properties: unsafe extern "system" fn(
        *mut c_void,
        *const *const u16,
        *const PropVariant,
        u32,
    ) -> HRESULT,
}

#[repr(C)]
struct IUpdateCbVtbl {
    qi: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    set_total: unsafe extern "system" fn(*mut c_void, u64) -> HRESULT,
    set_completed: unsafe extern "system" fn(*mut c_void, *const u64) -> HRESULT,
    get_update_item_info: unsafe extern "system" fn(
        *mut c_void,
        u32,
        *mut i32,
        *mut i32,
        *mut u32,
    ) -> HRESULT,
    get_property: unsafe extern "system" fn(*mut c_void, u32, u32, *mut PropVariant) -> HRESULT,
    get_stream: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT,
    set_operation_result: unsafe extern "system" fn(*mut c_void, i32) -> HRESULT,
}

type CompressFn = Box<dyn Fn(u64, u64, Option<&str>, u64, bool) + Send>;


struct CompressInner {
    items: Vec<CItem>,
    total: u64,
    done: u64,
    /// 7z 编码器通过 SetCompleted 回报的已处理字节数（大块缓冲时比读取计数更平滑）
    cb_done: u64,
    cur_index: Option<u32>,
    cur_read: u64,
    out_bytes: u64,
    progress: Option<CompressFn>,
    errors: Vec<String>,
    cancelled: Arc<AtomicBool>,
    last_emit: Instant,
}

impl CompressInner {
    fn emit(&mut self, force: bool) {
        let Some(p) = &self.progress else { return };
        if !force && self.last_emit.elapsed().as_millis() < 40 {
            return;
        }
        self.last_emit = Instant::now();
        let done = if self.cb_done > 0 { self.cb_done } else { self.done + self.cur_read }.min(self.total.max(1));
        let cur = self
            .cur_index
            .and_then(|i| self.items.get(i as usize))
            .map(|e| e.rel.clone());
        p(done, self.total, cur.as_deref(), self.out_bytes, force);
    }
}

#[repr(C)]
struct CompressCallback {
    vtbl: *const IUpdateCbVtbl,
    refs: AtomicU32,
    /// 提供密码的对象（ICryptoGetTextPassword2），没有密码时为 null
    crypto: *mut Crypto2,
    inner: Mutex<CompressInner>,
}

#[repr(C)]
struct CompressInStream {
    vtbl: *const IInStreamVtbl,
    refs: AtomicU32,
    file: Mutex<File>,
    cb: *mut CompressCallback,
}

#[repr(C)]
struct ICompOutVtbl {
    qi: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    write: unsafe extern "system" fn(*mut c_void, *const c_void, u32, *mut u32) -> HRESULT,
    seek: unsafe extern "system" fn(*mut c_void, i64, u32, *mut u64) -> HRESULT,
    set_size: unsafe extern "system" fn(*mut c_void, u64) -> HRESULT,
}

#[repr(C)]
struct CompressOutStream {
    vtbl: *const ICompOutVtbl,
    refs: AtomicU32,
    file: Mutex<File>,
    cb: *mut CompressCallback,
}

static COMP_IN_VTBL: IInStreamVtbl = IInStreamVtbl {
    qi: comp_in_qi,
    add_ref: comp_in_add_ref,
    release: comp_in_release,
    read: comp_in_read,
    seek: comp_in_seek,
};

static COMP_OUT_VTBL: ICompOutVtbl = ICompOutVtbl {
    qi: comp_out_qi,
    add_ref: comp_out_add_ref,
    release: comp_out_release,
    write: comp_out_write,
    seek: comp_out_seek,
    set_size: comp_out_set_size,
};

static UPDATE_CB_VTBL: IUpdateCbVtbl = IUpdateCbVtbl {
    qi: ucb_qi,
    add_ref: ucb_add_ref,
    release: ucb_release,
    set_total: ucb_set_total,
    set_completed: ucb_set_completed,
    get_update_item_info: ucb_get_item_info,
    get_property: ucb_get_property,
    get_stream: ucb_get_stream,
    set_operation_result: ucb_result,
};

unsafe extern "system" fn comp_in_qi(this: *mut c_void, iid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    let iid = &*iid;
    if *iid == IID_IUNKNOWN || *iid == IID_ISEQUENTIAL_IN_STREAM || *iid == IID_IINSTREAM {
        *out = this;
        (*(this as *mut CompressInStream)).refs.fetch_add(1, Ordering::SeqCst);
        S_OK
    } else {
        *out = std::ptr::null_mut();
        E_NOINTERFACE
    }
}
unsafe extern "system" fn comp_in_add_ref(this: *mut c_void) -> u32 {
    (*(this as *mut CompressInStream)).refs.fetch_add(1, Ordering::SeqCst) + 1
}
unsafe extern "system" fn comp_in_release(this: *mut c_void) -> u32 {
    let s = &*(this as *mut CompressInStream);
    let prev = s.refs.fetch_sub(1, Ordering::SeqCst);
    if prev == 1 {
        drop(Box::from_raw(this as *mut CompressInStream));
        0
    } else {
        prev - 1
    }
}
unsafe extern "system" fn comp_in_read(this: *mut c_void, data: *mut c_void, size: u32, processed: *mut u32) -> HRESULT {
    let s = &*(this as *mut CompressInStream);
    let cb = &*s.cb;
    if cb.inner.try_lock().map(|i| i.cancelled.load(Ordering::Relaxed)).unwrap_or(false) {
        if !processed.is_null() {
            *processed = 0;
        }
        return E_ABORT;
    }
    let mut f = s.file.lock().unwrap_or_else(|e| e.into_inner());
    let buf = std::slice::from_raw_parts_mut(data as *mut u8, size as usize);
    match f.read(buf) {
        Ok(n) => {
            if !processed.is_null() {
                *processed = n as u32;
            }
            if let Ok(mut inner) = cb.inner.try_lock() {
                inner.cur_read += n as u64;
                inner.emit(false);
            }
            S_OK
        }
        Err(_) => {
            if !processed.is_null() {
                *processed = 0;
            }
            E_FAIL
        }
    }
}
unsafe extern "system" fn comp_in_seek(this: *mut c_void, offset: i64, origin: u32, new_pos: *mut u64) -> HRESULT {
    let s = &*(this as *mut CompressInStream);
    let mut f = s.file.lock().unwrap_or_else(|e| e.into_inner());
    let from = match origin {
        0 => SeekFrom::Start(offset as u64),
        1 => SeekFrom::Current(offset),
        2 => SeekFrom::End(offset),
        _ => return E_INVALIDARG,
    };
    match f.seek(from) {
        Ok(p) => {
            if !new_pos.is_null() {
                *new_pos = p;
            }
            S_OK
        }
        Err(_) => E_FAIL,
    }
}

unsafe extern "system" fn comp_out_qi(this: *mut c_void, iid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    let iid = &*iid;
    if *iid == IID_IUNKNOWN || *iid == IID_ISEQUENTIAL_OUT_STREAM || *iid == IID_IOUTSTREAM {
        *out = this;
        (*(this as *mut CompressOutStream)).refs.fetch_add(1, Ordering::SeqCst);
        S_OK
    } else {
        *out = std::ptr::null_mut();
        E_NOINTERFACE
    }
}
unsafe extern "system" fn comp_out_add_ref(this: *mut c_void) -> u32 {
    (*(this as *mut CompressOutStream)).refs.fetch_add(1, Ordering::SeqCst) + 1
}
unsafe extern "system" fn comp_out_release(this: *mut c_void) -> u32 {
    let s = &*(this as *mut CompressOutStream);
    let prev = s.refs.fetch_sub(1, Ordering::SeqCst);
    if prev == 1 {
        drop(Box::from_raw(this as *mut CompressOutStream));
        0
    } else {
        prev - 1
    }
}
unsafe extern "system" fn comp_out_write(this: *mut c_void, data: *const c_void, size: u32, processed: *mut u32) -> HRESULT {
    let s = &*(this as *mut CompressOutStream);
    let cb = &*s.cb;
    if cb.inner.try_lock().map(|i| i.cancelled.load(Ordering::Relaxed)).unwrap_or(false) {
        if !processed.is_null() {
            *processed = 0;
        }
        return E_ABORT;
    }
    let mut f = s.file.lock().unwrap_or_else(|e| e.into_inner());
    let buf = std::slice::from_raw_parts(data as *const u8, size as usize);
    match f.write(buf) {
        Ok(n) => {
            if !processed.is_null() {
                *processed = n as u32;
            }
            if let Ok(mut inner) = cb.inner.try_lock() {
                inner.out_bytes += n as u64;
                inner.emit(false);
            }
            S_OK
        }
        Err(_) => {
            if !processed.is_null() {
                *processed = 0;
            }
            E_FAIL
        }
    }
}
unsafe extern "system" fn comp_out_seek(this: *mut c_void, offset: i64, origin: u32, new_pos: *mut u64) -> HRESULT {
    let s = &*(this as *mut CompressOutStream);
    let mut f = s.file.lock().unwrap_or_else(|e| e.into_inner());
    let from = match origin {
        0 => SeekFrom::Start(offset as u64),
        1 => SeekFrom::Current(offset),
        2 => SeekFrom::End(offset),
        _ => return E_INVALIDARG,
    };
    match f.seek(from) {
        Ok(p) => {
            if !new_pos.is_null() {
                *new_pos = p;
            }
            S_OK
        }
        Err(_) => E_FAIL,
    }
}
unsafe extern "system" fn comp_out_set_size(this: *mut c_void, size: u64) -> HRESULT {
    let s = &*(this as *mut CompressOutStream);
    let f = s.file.lock().unwrap_or_else(|e| e.into_inner());
    match f.set_len(size) {
        Ok(_) => S_OK,
        Err(_) => E_FAIL,
    }
}

unsafe extern "system" fn ucb_qi(this: *mut c_void, iid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    let iid = &*iid;
    let s = &*(this as *mut CompressCallback);
    if *iid == IID_ICRYPTOGETTEXTPASSWORD2 && !s.crypto.is_null() {
        c2_add_ref(s.crypto as *mut c_void);
        *out = s.crypto as *mut c_void;
        S_OK
    } else if *iid == IID_IUNKNOWN || *iid == IID_IPROGRESS || *iid == IID_IARCHIVE_UPDATE_CALLBACK {
        *out = this;
        s.refs.fetch_add(1, Ordering::SeqCst);
        S_OK
    } else {
        *out = std::ptr::null_mut();
        E_NOINTERFACE
    }
}
unsafe extern "system" fn ucb_add_ref(this: *mut c_void) -> u32 {
    (*(this as *mut CompressCallback)).refs.fetch_add(1, Ordering::SeqCst) + 1
}
unsafe extern "system" fn ucb_release(this: *mut c_void) -> u32 {
    let s = &*(this as *mut CompressCallback);
    let prev = s.refs.fetch_sub(1, Ordering::SeqCst);
    if prev == 1 {
        if !s.crypto.is_null() {
            c2_release(s.crypto as *mut c_void);
        }
        drop(Box::from_raw(this as *mut CompressCallback));
        0
    } else {
        prev - 1
    }
}
unsafe extern "system" fn ucb_set_total(_this: *mut c_void, _total: u64) -> HRESULT {
    S_OK
}
unsafe extern "system" fn ucb_set_completed(this: *mut c_void, complete: *const u64) -> HRESULT {
    let cb = &*(this as *mut CompressCallback);
    if let Ok(mut inner) = cb.inner.try_lock() {
        if inner.cancelled.load(Ordering::Relaxed) {
            return E_ABORT;
        }
        if !complete.is_null() {
            let c = *complete;
            if c > inner.cb_done {
                inner.cb_done = c;
            }
        }
        inner.emit(false);
    }
    S_OK
}
unsafe extern "system" fn ucb_get_item_info(
    _this: *mut c_void,
    _index: u32,
    new_data: *mut i32,
    new_props: *mut i32,
    index_in_archive: *mut u32,
) -> HRESULT {
    if !new_data.is_null() {
        *new_data = 1;
    }
    if !new_props.is_null() {
        *new_props = 1;
    }
    if !index_in_archive.is_null() {
        *index_in_archive = 0xFFFF_FFFF;
    }
    S_OK
}
unsafe extern "system" fn ucb_get_property(
    this: *mut c_void,
    index: u32,
    prop: u32,
    value: *mut PropVariant,
) -> HRESULT {
    let cb = &*(this as *mut CompressCallback);
    let inner = cb.inner.lock().unwrap_or_else(|e| e.into_inner());
    let item = match inner.items.get(index as usize) {
        Some(i) => i,
        None => return E_FAIL,
    };
    let out = &mut *value;
    *out = PropVariant::empty();
    match prop {
        KPID_PATH => {
            let w: Vec<u16> = item.rel.encode_utf16().chain(std::iter::once(0)).collect();
            let b = SysAllocString(w.as_ptr());
            if b.is_null() {
                return E_FAIL;
            }
            out.vt = VT_BSTR;
            out.data = b as u64;
        }
        KPID_ISDIR => {
            out.vt = VT_BOOL;
            out.data = if item.is_dir { 0xFFFF } else { 0 };
        }
        KPID_SIZE => {
            out.vt = VT_UI8;
            out.data = item.size;
        }
        KPID_MTIME => {
            out.vt = VT_FILETIME;
            out.data = item.mtime;
        }
        KPID_ATTRIB => {
            out.vt = VT_UI4;
            out.data = if item.is_dir { 0x10 } else { 0x20 };
        }
        _ => {}
    }
    S_OK
}
unsafe extern "system" fn ucb_get_stream(
    this: *mut c_void,
    index: u32,
    out_stream: *mut *mut c_void,
) -> HRESULT {
    *out_stream = std::ptr::null_mut();
    let cb = &*(this as *mut CompressCallback);
    let mut inner = cb.inner.lock().unwrap_or_else(|e| e.into_inner());
    if inner.cancelled.load(Ordering::Relaxed) {
        return E_ABORT;
    }
    let item = match inner.items.get(index as usize) {
        Some(i) => i.clone(),
        None => return E_FAIL,
    };
    if item.is_dir {
        return S_OK;
    }
    let file = match File::open(&item.abs) {
        Ok(f) => f,
        Err(e) => {
            inner.errors.push(format!("无法读取 {}：{}", item.rel, e));
            return E_FAIL;
        }
    };
    if inner.cur_index.take().is_some() {
        inner.done += inner.cur_read;
        inner.cur_read = 0;
    }
    inner.cur_index = Some(index);
    inner.cur_read = 0;
    inner.emit(true);
    let stream = Box::new(CompressInStream {
        vtbl: &COMP_IN_VTBL,
        refs: AtomicU32::new(1),
        file: Mutex::new(file),
        cb: this as *mut CompressCallback,
    });
    *out_stream = Box::into_raw(stream) as *mut c_void;
    S_OK
}
unsafe extern "system" fn ucb_result(this: *mut c_void, op_res: i32) -> HRESULT {
    let cb = &*(this as *mut CompressCallback);
    if let Ok(mut inner) = cb.inner.try_lock() {
        if op_res != 0 {
            let msg = match op_res {
                1 => "不支持的压缩方法",
                2 => "数据错误",
                3 => "CRC 校验错误",
                4 => "数据不可用",
                5 => "数据意外结束",
                6 => "数据后有多余内容",
                7 => "不是压缩包",
                8 => "压缩包头损坏",
                9 => "密码错误",
                _ => "压缩错误",
            };
            let name = inner
                .cur_index
                .and_then(|i| inner.items.get(i as usize))
                .map(|e| e.rel.clone())
                .unwrap_or_default();
            inner.errors.push(format!("{}: {}", name, msg));
        }
        if inner.cur_index.take().is_some() {
            inner.done += inner.cur_read;
            inner.cur_read = 0;
        }
        inner.emit(true);
    }
    S_OK
}

#[derive(Clone)]
struct CItem {
    abs: PathBuf,
    /// 压缩包内路径，用 '/' 分隔
    rel: String,
    is_dir: bool,
    size: u64,
    /// FILETIME
    mtime: u64,
}

fn unix_ms_to_filetime(ms: i64) -> u64 {
    if ms <= 0 {
        0
    } else {
        ms as u64 * 10_000 + 116_444_736_000_000_000
    }
}

fn push_item(out: &mut Vec<CItem>, abs: &Path, rel: String) -> Result<(), String> {
    let md = fs::symlink_metadata(abs).map_err(|e| format!("无法读取 {}：{}", abs.display(), e))?;
    let mtime_ms = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    if md.is_dir() {
        out.push(CItem {
            abs: abs.to_path_buf(),
            rel: rel.clone(),
            is_dir: true,
            size: 0,
            mtime: unix_ms_to_filetime(mtime_ms),
        });
        let mut entries: Vec<_> = fs::read_dir(abs)
            .map_err(|e| format!("无法读取目录 {}：{}", abs.display(), e))?
            .filter_map(|e| e.ok())
            .collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let name = e.file_name().to_string_lossy().to_string();
            push_item(out, &e.path(), format!("{}/{}", rel, name))?;
        }
    } else {
        out.push(CItem {
            abs: abs.to_path_buf(),
            rel,
            is_dir: false,
            size: md.len(),
            mtime: unix_ms_to_filetime(mtime_ms),
        });
    }
    Ok(())
}

fn collect_sources(sources: &[PathBuf]) -> Result<Vec<CItem>, String> {
    let mut items = Vec::new();
    for src in sources {
        let name = src
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .ok_or_else(|| format!("无效路径：{}", src.display()))?;
        push_item(&mut items, src, name)?;
    }
    Ok(items)
}

#[derive(Clone, Serialize)]
pub struct CompressStats {
    pub out_path: String,
    pub out_size: u64,
    pub in_size: u64,
    pub items: usize,
}

pub fn compress<F>(
    sources: &[PathBuf],
    out_path: &Path,
    format_id: u8,
    level: u32,
    password: Option<&str>,
    cancelled: Arc<AtomicBool>,
    progress: F,
) -> Result<CompressStats, String>
where
    F: Fn(u64, u64, Option<&str>, u64, bool) + Send + 'static,
{
    let dll = dll_handle()?;
    let _ = dll;
    let password = password.filter(|s| !s.is_empty());
    let items = collect_sources(sources)?;
    if items.is_empty() {
        return Err("没有可压缩的文件".into());
    }
    let total: u64 = items.iter().filter(|i| !i.is_dir).map(|i| i.size).sum();

    let clsid = clsid_format(format_id);
    let out_arc = create_object(&clsid, &IID_IOUTARCHIVE)
        .map_err(|hr| format!("该格式不支持压缩（错误码 0x{:08X}）", hr as u32))?;

    // 压缩等级 "x"；加密时 7z 用 "he"（加密文件名），zip 用 "em"（AES-256）
    unsafe {
        let v = vtbl::<IOutArchiveVtbl>(out_arc);
        let mut props: *mut c_void = std::ptr::null_mut();
        if (v.qi)(out_arc, &IID_ISETPROPERTIES, &mut props) == S_OK && !props.is_null() {
            let mut name_bufs: Vec<Vec<u16>> = vec![wide16("x")];
            let mut vals: Vec<PropVariant> =
                vec![PropVariant { vt: VT_UI4, r1: 0, r2: 0, r3: 0, data: level as u64, pad: 0 }];
            let mut bstrs: Vec<*mut u16> = Vec::new();
            if password.is_some() {
                if format_id == 1 {
                    name_bufs.push(wide16("em"));
                    let b = alloc_bstr("AES256");
                    bstrs.push(b);
                    vals.push(PropVariant { vt: VT_BSTR, r1: 0, r2: 0, r3: 0, data: b as u64, pad: 0 });
                } else {
                    name_bufs.push(wide16("he"));
                    vals.push(PropVariant { vt: VT_BOOL, r1: 0, r2: 0, r3: 0, data: 0xFFFF, pad: 0 });
                }
            }
            let names: Vec<*const u16> = name_bufs.iter().map(|b| b.as_ptr()).collect();
            let sp = vtbl::<ISetPropsVtbl>(props);
            let _ = (sp.set_properties)(props, names.as_ptr(), vals.as_ptr(), vals.len() as u32);
            for b in bstrs {
                if !b.is_null() {
                    SysFreeString(b);
                }
            }
            (sp.release)(props);
        }
    }

    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = fs::create_dir_all(parent);
        }
    }
    let out_file = File::create(out_path).map_err(|e| format!("无法创建输出文件：{}", e))?;

    let cb_ptr = Box::into_raw(Box::new(CompressCallback {
        vtbl: &UPDATE_CB_VTBL,
        refs: AtomicU32::new(1),
        crypto: new_crypto2(password),
        inner: Mutex::new(CompressInner {
            items: items.clone(),
            total,
            done: 0,
            cb_done: 0,
            cur_index: None,
            cur_read: 0,
            out_bytes: 0,
            progress: Some(Box::new(progress)),
            errors: Vec::new(),
            cancelled: cancelled.clone(),
            last_emit: Instant::now(),
        }),
    }));

    let out_stream = Box::into_raw(Box::new(CompressOutStream {
        vtbl: &COMP_OUT_VTBL,
        refs: AtomicU32::new(1),
        file: Mutex::new(out_file),
        cb: cb_ptr,
    })) as *mut c_void;

    let hr = unsafe {
        let v = vtbl::<IOutArchiveVtbl>(out_arc);
        (v.update_items)(out_arc, out_stream, items.len() as u32, cb_ptr as *mut c_void)
    };

    unsafe {
        let sv = vtbl::<ICompOutVtbl>(out_stream);
        (sv.release)(out_stream);
        let v = vtbl::<IOutArchiveVtbl>(out_arc);
        (v.release)(out_arc);
    }

    let cb = unsafe { Box::from_raw(cb_ptr) };
    if !cb.crypto.is_null() {
        unsafe {
            c2_release(cb.crypto as *mut c_void);
        }
    }
    let mut inner = cb.inner.lock().unwrap_or_else(|e| e.into_inner());
    if hr >= 0 && !cancelled.load(Ordering::Relaxed) {
        // 收尾补一条满进度事件，避免小文件压缩时进度停在 0
        inner.done = inner.total;
        inner.cb_done = inner.total;
        inner.cur_read = 0;
        inner.cur_index = None;
        inner.emit(true);
    }

    if hr == E_ABORT || cancelled.load(Ordering::Relaxed) {
        drop(inner);
        let _ = fs::remove_file(out_path);
        return Err("已取消".into());
    }
    if hr < 0 || !inner.errors.is_empty() {
        let mut msg = if !inner.errors.is_empty() {
            inner.errors.join("；")
        } else {
            format!("压缩失败（错误码 0x{:08X}）", hr as u32)
        };
        if msg.len() > 300 {
            msg.truncate(300);
            msg.push('…');
        }
        drop(inner);
        let _ = fs::remove_file(out_path);
        return Err(msg);
    }
    let out_size = fs::metadata(out_path).map(|m| m.len()).unwrap_or(0);
    Ok(CompressStats {
        out_path: out_path.to_string_lossy().to_string(),
        out_size,
        in_size: total,
        items: items.len(),
    })
}

/* ---------------- 修改已有压缩包（添加 / 删除条目） ---------------- */

#[derive(Clone)]
enum UItem {
    Old(u32),
    /// 旧条目重命名：NewData=false、NewProps=true，路径等属性由回调重新提供
    Renamed {
        old: u32,
        path: String,
        is_dir: bool,
        size: u64,
        /// Unix 毫秒
        mtime: i64,
        attrib: u32,
    },
    New(CItem),
}

struct UpdateInner {
    items: Vec<UItem>,
    total: u64,
    done: u64,
    cb_done: u64,
    cur_index: Option<u32>,
    cur_read: u64,
    out_bytes: u64,
    progress: Option<CompressFn>,
    errors: Vec<String>,
    cancelled: Arc<AtomicBool>,
    last_emit: Instant,
}

impl UpdateInner {
    fn emit(&mut self, force: bool) {
        let Some(p) = &self.progress else { return };
        if !force && self.last_emit.elapsed().as_millis() < 40 {
            return;
        }
        self.last_emit = Instant::now();
        let done = if self.cb_done > 0 { self.cb_done } else { self.done + self.cur_read }.min(self.total.max(1));
        let cur = self
            .cur_index
            .and_then(|i| self.items.get(i as usize))
            .and_then(|it| match it {
                UItem::New(c) => Some(c.rel.clone()),
                UItem::Renamed { path, .. } => Some(path.clone()),
                _ => None,
            });
        p(done, self.total, cur.as_deref(), self.out_bytes, force);
    }
}

#[repr(C)]
struct UpdateCallback {
    vtbl: *const IUpdateCbVtbl,
    refs: AtomicU32,
    crypto: *mut Crypto2,
    inner: Mutex<UpdateInner>,
}

#[repr(C)]
struct UpdateInStream {
    vtbl: *const IInStreamVtbl,
    refs: AtomicU32,
    file: Mutex<File>,
    cb: *mut UpdateCallback,
}

#[repr(C)]
struct UpdateOutStream {
    vtbl: *const ICompOutVtbl,
    refs: AtomicU32,
    file: Mutex<File>,
    cb: *mut UpdateCallback,
}

static UPDATE2_CB_VTBL: IUpdateCbVtbl = IUpdateCbVtbl {
    qi: ucb2_qi,
    add_ref: ucb2_add_ref,
    release: ucb2_release,
    set_total: ucb2_set_total,
    set_completed: ucb2_set_completed,
    get_update_item_info: ucb2_get_item_info,
    get_property: ucb2_get_property,
    get_stream: ucb2_get_stream,
    set_operation_result: ucb2_result,
};

static UIN_VTBL: IInStreamVtbl = IInStreamVtbl {
    qi: uin_qi,
    add_ref: uin_add_ref,
    release: uin_release,
    read: uin_read,
    seek: uin_seek,
};

static UOUT_VTBL: ICompOutVtbl = ICompOutVtbl {
    qi: uout_qi,
    add_ref: uout_add_ref,
    release: uout_release,
    write: uout_write,
    seek: uout_seek,
    set_size: uout_set_size,
};

unsafe extern "system" fn ucb2_qi(this: *mut c_void, iid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    let iid = &*iid;
    let s = &*(this as *mut UpdateCallback);
    if *iid == IID_ICRYPTOGETTEXTPASSWORD2 && !s.crypto.is_null() {
        c2_add_ref(s.crypto as *mut c_void);
        *out = s.crypto as *mut c_void;
        S_OK
    } else if *iid == IID_IUNKNOWN || *iid == IID_IPROGRESS || *iid == IID_IARCHIVE_UPDATE_CALLBACK {
        *out = this;
        s.refs.fetch_add(1, Ordering::SeqCst);
        S_OK
    } else {
        *out = std::ptr::null_mut();
        E_NOINTERFACE
    }
}
unsafe extern "system" fn ucb2_add_ref(this: *mut c_void) -> u32 {
    (*(this as *mut UpdateCallback)).refs.fetch_add(1, Ordering::SeqCst) + 1
}
unsafe extern "system" fn ucb2_release(this: *mut c_void) -> u32 {
    let s = &*(this as *mut UpdateCallback);
    let prev = s.refs.fetch_sub(1, Ordering::SeqCst);
    if prev == 1 {
        if !s.crypto.is_null() {
            c2_release(s.crypto as *mut c_void);
        }
        drop(Box::from_raw(this as *mut UpdateCallback));
        0
    } else {
        prev - 1
    }
}
unsafe extern "system" fn ucb2_set_total(_this: *mut c_void, _total: u64) -> HRESULT {
    S_OK
}
unsafe extern "system" fn ucb2_set_completed(this: *mut c_void, complete: *const u64) -> HRESULT {
    let cb = &*(this as *mut UpdateCallback);
    if let Ok(mut inner) = cb.inner.try_lock() {
        if inner.cancelled.load(Ordering::Relaxed) {
            return E_ABORT;
        }
        if !complete.is_null() {
            let c = *complete;
            if c > inner.cb_done {
                inner.cb_done = c;
            }
        }
        inner.emit(false);
    }
    S_OK
}
unsafe extern "system" fn ucb2_get_item_info(
    this: *mut c_void,
    index: u32,
    new_data: *mut i32,
    new_props: *mut i32,
    index_in_archive: *mut u32,
) -> HRESULT {
    let cb = &*(this as *mut UpdateCallback);
    let inner = cb.inner.lock().unwrap_or_else(|e| e.into_inner());
    let item = match inner.items.get(index as usize) {
        Some(i) => i,
        None => return E_FAIL,
    };
    match item {
        UItem::Old(old) => {
            if !new_data.is_null() {
                *new_data = 0;
            }
            if !new_props.is_null() {
                *new_props = 0;
            }
            if !index_in_archive.is_null() {
                *index_in_archive = *old;
            }
        }
        UItem::Renamed { old, .. } => {
            if !new_data.is_null() {
                *new_data = 0;
            }
            if !new_props.is_null() {
                *new_props = 1;
            }
            if !index_in_archive.is_null() {
                *index_in_archive = *old;
            }
        }
        UItem::New(_) => {
            if !new_data.is_null() {
                *new_data = 1;
            }
            if !new_props.is_null() {
                *new_props = 1;
            }
            if !index_in_archive.is_null() {
                *index_in_archive = 0xFFFF_FFFF;
            }
        }
    }
    S_OK
}
unsafe extern "system" fn ucb2_get_property(
    this: *mut c_void,
    index: u32,
    prop: u32,
    value: *mut PropVariant,
) -> HRESULT {
    let cb = &*(this as *mut UpdateCallback);
    let inner = cb.inner.lock().unwrap_or_else(|e| e.into_inner());
    let out = &mut *value;
    *out = PropVariant::empty();
    // 统一成 (路径, 是否目录, 大小, FILETIME, 属性)，供新条目与重命名旧条目共用
    let (path, is_dir, size, mtime_ft, attrib) = match inner.items.get(index as usize) {
        Some(UItem::New(i)) => {
            let attr = if i.is_dir { 0x10 } else { 0x20 };
            (i.rel.as_str(), i.is_dir, i.size, i.mtime, attr)
        }
        Some(UItem::Renamed {
            path,
            is_dir,
            size,
            mtime,
            attrib,
            ..
        }) => (
            path.as_str(),
            *is_dir,
            *size,
            unix_ms_to_filetime(*mtime),
            if *attrib != 0 {
                *attrib
            } else if *is_dir {
                0x10
            } else {
                0x20
            },
        ),
        Some(UItem::Old(_)) | None => return if inner.items.get(index as usize).is_some() { S_OK } else { E_FAIL },
    };
    match prop {
        KPID_PATH => {
            let w = wide16(path);
            let b = SysAllocString(w.as_ptr());
            if b.is_null() {
                return E_FAIL;
            }
            out.vt = VT_BSTR;
            out.data = b as u64;
        }
        KPID_ISDIR => {
            out.vt = VT_BOOL;
            out.data = if is_dir { 0xFFFF } else { 0 };
        }
        KPID_SIZE => {
            out.vt = VT_UI8;
            out.data = size;
        }
        KPID_MTIME => {
            if mtime_ft != 0 {
                out.vt = VT_FILETIME;
                out.data = mtime_ft;
            }
        }
        KPID_ATTRIB => {
            out.vt = VT_UI4;
            out.data = attrib as u64;
        }
        _ => {}
    }
    S_OK
}
unsafe extern "system" fn ucb2_get_stream(
    this: *mut c_void,
    index: u32,
    out_stream: *mut *mut c_void,
) -> HRESULT {
    *out_stream = std::ptr::null_mut();
    let cb = &*(this as *mut UpdateCallback);
    let mut inner = cb.inner.lock().unwrap_or_else(|e| e.into_inner());
    if inner.cancelled.load(Ordering::Relaxed) {
        return E_ABORT;
    }
    let item = match inner.items.get(index as usize) {
        Some(UItem::New(i)) => i.clone(),
        _ => return S_OK,
    };
    if item.is_dir {
        return S_OK;
    }
    let file = match File::open(&item.abs) {
        Ok(f) => f,
        Err(e) => {
            inner.errors.push(format!("无法读取 {}：{}", item.rel, e));
            return E_FAIL;
        }
    };
    if inner.cur_index.take().is_some() {
        inner.done += inner.cur_read;
        inner.cur_read = 0;
    }
    inner.cur_index = Some(index);
    inner.cur_read = 0;
    inner.emit(true);
    let stream = Box::new(UpdateInStream {
        vtbl: &UIN_VTBL,
        refs: AtomicU32::new(1),
        file: Mutex::new(file),
        cb: this as *mut UpdateCallback,
    });
    *out_stream = Box::into_raw(stream) as *mut c_void;
    S_OK
}
unsafe extern "system" fn ucb2_result(this: *mut c_void, op_res: i32) -> HRESULT {
    let cb = &*(this as *mut UpdateCallback);
    if let Ok(mut inner) = cb.inner.try_lock() {
        if op_res != 0 {
            let msg = match op_res {
                1 => "不支持的压缩方法",
                2 => "数据错误",
                3 => "CRC 校验错误",
                4 => "数据不可用",
                5 => "数据意外结束",
                6 => "数据后有多余内容",
                7 => "不是压缩包",
                8 => "压缩包头损坏",
                9 => "密码错误",
                _ => "压缩错误",
            };
            let name = inner
                .cur_index
                .and_then(|i| inner.items.get(i as usize))
                .and_then(|it| match it {
                    UItem::New(c) => Some(c.rel.clone()),
                    UItem::Renamed { path, .. } => Some(path.clone()),
                    _ => None,
                })
                .unwrap_or_default();
            inner.errors.push(format!("{}: {}", name, msg));
        }
        if inner.cur_index.take().is_some() {
            inner.done += inner.cur_read;
            inner.cur_read = 0;
        }
        inner.emit(true);
    }
    S_OK
}

unsafe extern "system" fn uin_qi(this: *mut c_void, iid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    let iid = &*iid;
    if *iid == IID_IUNKNOWN || *iid == IID_ISEQUENTIAL_IN_STREAM || *iid == IID_IINSTREAM {
        *out = this;
        (*(this as *mut UpdateInStream)).refs.fetch_add(1, Ordering::SeqCst);
        S_OK
    } else {
        *out = std::ptr::null_mut();
        E_NOINTERFACE
    }
}
unsafe extern "system" fn uin_add_ref(this: *mut c_void) -> u32 {
    (*(this as *mut UpdateInStream)).refs.fetch_add(1, Ordering::SeqCst) + 1
}
unsafe extern "system" fn uin_release(this: *mut c_void) -> u32 {
    let s = &*(this as *mut UpdateInStream);
    let prev = s.refs.fetch_sub(1, Ordering::SeqCst);
    if prev == 1 {
        drop(Box::from_raw(this as *mut UpdateInStream));
        0
    } else {
        prev - 1
    }
}
unsafe extern "system" fn uin_read(this: *mut c_void, data: *mut c_void, size: u32, processed: *mut u32) -> HRESULT {
    let s = &*(this as *mut UpdateInStream);
    let cb = &*s.cb;
    if cb.inner.try_lock().map(|i| i.cancelled.load(Ordering::Relaxed)).unwrap_or(false) {
        if !processed.is_null() {
            *processed = 0;
        }
        return E_ABORT;
    }
    let mut f = s.file.lock().unwrap_or_else(|e| e.into_inner());
    let buf = std::slice::from_raw_parts_mut(data as *mut u8, size as usize);
    match f.read(buf) {
        Ok(n) => {
            if !processed.is_null() {
                *processed = n as u32;
            }
            if let Ok(mut inner) = cb.inner.try_lock() {
                inner.cur_read += n as u64;
                inner.emit(false);
            }
            S_OK
        }
        Err(_) => {
            if !processed.is_null() {
                *processed = 0;
            }
            E_FAIL
        }
    }
}
unsafe extern "system" fn uin_seek(this: *mut c_void, offset: i64, origin: u32, new_pos: *mut u64) -> HRESULT {
    let s = &*(this as *mut UpdateInStream);
    let mut f = s.file.lock().unwrap_or_else(|e| e.into_inner());
    let from = match origin {
        0 => SeekFrom::Start(offset as u64),
        1 => SeekFrom::Current(offset),
        2 => SeekFrom::End(offset),
        _ => return E_INVALIDARG,
    };
    match f.seek(from) {
        Ok(p) => {
            if !new_pos.is_null() {
                *new_pos = p;
            }
            S_OK
        }
        Err(_) => E_FAIL,
    }
}

unsafe extern "system" fn uout_qi(this: *mut c_void, iid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    let iid = &*iid;
    if *iid == IID_IUNKNOWN || *iid == IID_ISEQUENTIAL_OUT_STREAM || *iid == IID_IOUTSTREAM {
        *out = this;
        (*(this as *mut UpdateOutStream)).refs.fetch_add(1, Ordering::SeqCst);
        S_OK
    } else {
        *out = std::ptr::null_mut();
        E_NOINTERFACE
    }
}
unsafe extern "system" fn uout_add_ref(this: *mut c_void) -> u32 {
    (*(this as *mut UpdateOutStream)).refs.fetch_add(1, Ordering::SeqCst) + 1
}
unsafe extern "system" fn uout_release(this: *mut c_void) -> u32 {
    let s = &*(this as *mut UpdateOutStream);
    let prev = s.refs.fetch_sub(1, Ordering::SeqCst);
    if prev == 1 {
        drop(Box::from_raw(this as *mut UpdateOutStream));
        0
    } else {
        prev - 1
    }
}
unsafe extern "system" fn uout_write(this: *mut c_void, data: *const c_void, size: u32, processed: *mut u32) -> HRESULT {
    let s = &*(this as *mut UpdateOutStream);
    let cb = &*s.cb;
    if cb.inner.try_lock().map(|i| i.cancelled.load(Ordering::Relaxed)).unwrap_or(false) {
        if !processed.is_null() {
            *processed = 0;
        }
        return E_ABORT;
    }
    let mut f = s.file.lock().unwrap_or_else(|e| e.into_inner());
    let buf = std::slice::from_raw_parts(data as *const u8, size as usize);
    match f.write(buf) {
        Ok(n) => {
            if !processed.is_null() {
                *processed = n as u32;
            }
            if let Ok(mut inner) = cb.inner.try_lock() {
                inner.out_bytes += n as u64;
                inner.emit(false);
            }
            S_OK
        }
        Err(_) => {
            if !processed.is_null() {
                *processed = 0;
            }
            E_FAIL
        }
    }
}
unsafe extern "system" fn uout_seek(this: *mut c_void, offset: i64, origin: u32, new_pos: *mut u64) -> HRESULT {
    let s = &*(this as *mut UpdateOutStream);
    let mut f = s.file.lock().unwrap_or_else(|e| e.into_inner());
    let from = match origin {
        0 => SeekFrom::Start(offset as u64),
        1 => SeekFrom::Current(offset),
        2 => SeekFrom::End(offset),
        _ => return E_INVALIDARG,
    };
    match f.seek(from) {
        Ok(p) => {
            if !new_pos.is_null() {
                *new_pos = p;
            }
            S_OK
        }
        Err(_) => E_FAIL,
    }
}
unsafe extern "system" fn uout_set_size(this: *mut c_void, size: u64) -> HRESULT {
    let s = &*(this as *mut UpdateOutStream);
    let f = s.file.lock().unwrap_or_else(|e| e.into_inner());
    match f.set_len(size) {
        Ok(_) => S_OK,
        Err(_) => E_FAIL,
    }
}

impl Archive {
    /// 修改当前压缩包：删除 `remove` 指定的条目（路径或目录前缀），并把 `add` 的文件/文件夹加进去。
    /// 结果写到 `out_path`，调用方负责替换原文件。
    pub fn update<F>(
        &self,
        add: &[PathBuf],
        remove: &[String],
        out_path: &Path,
        cancelled: Arc<AtomicBool>,
        progress: F,
    ) -> Result<(), String>
    where
        F: Fn(u64, u64, Option<&str>, u64, bool) + Send + 'static,
    {
        self.update_ext(add, &[], remove, &[], out_path, cancelled, progress)
    }

    /// 扩展修改接口：
    /// - `add_mapped`：把外部文件/目录按指定压缩包内路径加入（用于粘贴复制条目）
    /// - `renames`：旧路径前缀 → 新路径前缀（旧条目压缩数据原样复用，只改路径等属性）
    pub fn update_ext<F>(
        &self,
        add: &[PathBuf],
        add_mapped: &[(PathBuf, String)],
        remove: &[String],
        renames: &[(String, String)],
        out_path: &Path,
        cancelled: Arc<AtomicBool>,
        progress: F,
    ) -> Result<(), String>
    where
        F: Fn(u64, u64, Option<&str>, u64, bool) + Send + 'static,
    {
        if self.entries.iter().any(|e| e.encrypted) && self.password.is_none() {
            return Err("该压缩包已加密，请先输入密码".into());
        }
        // zip 的旧条目是原样复制、不校验密码，先试解一个最小的加密文件确认密码正确
        if self.entries.iter().any(|e| e.encrypted) {
            if let Some(first) = self
                .entries
                .iter()
                .filter(|e| e.encrypted && !e.is_dir)
                .min_by_key(|e| e.size)
            {
                self.extract_indices(
                    Some(&[first.index]),
                    None,
                    Path::new(""),
                    true,
                    Conflict::Overwrite,
                    Arc::new(AtomicBool::new(false)),
                    |_, _, _, _| {},
                )?;
            }
        }
        let is_removed = |p: &str| -> bool {
            remove.iter().any(|r| {
                let r = r.trim_matches('/');
                !r.is_empty() && (p == r || p.starts_with(&format!("{}/", r)))
            })
        };
        let mut new_items = if add.is_empty() { Vec::new() } else { collect_sources(add)? };
        for (abs, rel) in add_mapped {
            let clean_rel = rel
                .trim_matches('/')
                .split('/')
                .filter(|s| !s.is_empty() && *s != "." && *s != "..")
                .collect::<Vec<_>>()
                .join("/");
            if clean_rel.is_empty() {
                return Err("新增条目路径为空".into());
            }
            push_item(&mut new_items, abs, clean_rel)?;
        }
        let new_paths: Vec<String> = new_items.iter().map(|i| i.rel.clone()).collect();
        let overlaps_new = |p: &str| -> bool {
            new_paths.iter().any(|n| p == n || p.starts_with(&format!("{}/", n)))
        };
        let rename_pairs: Vec<(String, String)> = renames
            .iter()
            .filter_map(|(old, new)| {
                let old = old.trim_matches('/');
                let new = new.trim_matches('/');
                if old.is_empty() || new.is_empty() || old == new {
                    None
                } else {
                    Some((old.to_string(), new.to_string()))
                }
            })
            .collect();
        let renamed_path = |p: &str| -> Option<String> {
            for (old, new) in &rename_pairs {
                if p == old {
                    return Some(new.clone());
                }
                if let Some(rest) = p.strip_prefix(&format!("{}/", old)) {
                    return Some(format!("{}/{}", new, rest));
                }
            }
            None
        };

        let mut items: Vec<UItem> = Vec::new();
        let mut targets: Vec<String> = Vec::new();
        for e in &self.entries {
            if is_removed(&e.path) || overlaps_new(&e.path) {
                continue;
            }
            if let Some(np) = renamed_path(&e.path) {
                if overlaps_new(&np) {
                    return Err(format!("重命名目标与新增条目冲突：{}", np));
                }
                if targets.iter().any(|t| t.eq_ignore_ascii_case(&np)) {
                    return Err(format!("重命名目标冲突：{}", np));
                }
                targets.push(np.clone());
                items.push(UItem::Renamed {
                    old: e.index,
                    path: np,
                    is_dir: e.is_dir,
                    size: e.size,
                    mtime: e.mtime,
                    attrib: e.attrib,
                });
            } else {
                if targets.iter().any(|t| t.eq_ignore_ascii_case(&e.path)) {
                    return Err(format!("重命名目标与现有条目冲突：{}", e.path));
                }
                targets.push(e.path.clone());
                items.push(UItem::Old(e.index));
            }
        }
        for it in new_items {
            items.push(UItem::New(it));
        }
        if items.is_empty() {
            return Err("压缩包不能为空".into());
        }
        let total: u64 = items
            .iter()
            .map(|it| match it {
                UItem::Old(i) | UItem::Renamed { old: i, .. } => self
                    .entries
                    .get(*i as usize)
                    .filter(|e| !e.is_dir)
                    .map(|e| e.size)
                    .unwrap_or(0),
                UItem::New(c) => if c.is_dir { 0 } else { c.size },
            })
            .sum();

        // 必须从已打开的同一对象 QI 到 IOutArchive，7z 才能复制旧条目的压缩数据
        let mut out_arc: *mut c_void = std::ptr::null_mut();
        unsafe {
            let v = vtbl::<IInArchiveVtbl>(self.obj);
            let hr = (v.qi)(self.obj, &IID_IOUTARCHIVE, &mut out_arc);
            if hr < 0 || out_arc.is_null() {
                return Err("该格式不支持修改".into());
            }
        }
        if let Some(parent) = out_path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = fs::create_dir_all(parent);
            }
        }
        let out_file = File::create(out_path).map_err(|e| format!("无法创建输出文件：{}", e))?;
        let cb_ptr = Box::into_raw(Box::new(UpdateCallback {
            vtbl: &UPDATE2_CB_VTBL,
            refs: AtomicU32::new(1),
            crypto: new_crypto2(self.password.as_deref()),
            inner: Mutex::new(UpdateInner {
                items: items.clone(),
                total,
                done: 0,
                cb_done: 0,
                cur_index: None,
                cur_read: 0,
                out_bytes: 0,
                progress: Some(Box::new(progress)),
                errors: Vec::new(),
                cancelled: cancelled.clone(),
                last_emit: Instant::now(),
            }),
        }));
        let out_stream = Box::into_raw(Box::new(UpdateOutStream {
            vtbl: &UOUT_VTBL,
            refs: AtomicU32::new(1),
            file: Mutex::new(out_file),
            cb: cb_ptr,
        })) as *mut c_void;
        let hr = unsafe {
            let v = vtbl::<IOutArchiveVtbl>(out_arc);
            (v.update_items)(out_arc, out_stream, items.len() as u32, cb_ptr as *mut c_void)
        };
        unsafe {
            let sv = vtbl::<ICompOutVtbl>(out_stream);
            (sv.release)(out_stream);
            let v = vtbl::<IOutArchiveVtbl>(out_arc);
            (v.release)(out_arc);
        }
        let cb = unsafe { Box::from_raw(cb_ptr) };
        if !cb.crypto.is_null() {
            unsafe {
                c2_release(cb.crypto as *mut c_void);
            }
        }
        let mut inner = cb.inner.lock().unwrap_or_else(|e| e.into_inner());
        if hr >= 0 && !cancelled.load(Ordering::Relaxed) {
            inner.done = inner.total;
            inner.cb_done = inner.total;
            inner.cur_read = 0;
            inner.cur_index = None;
            inner.emit(true);
        }
        if hr == E_ABORT || cancelled.load(Ordering::Relaxed) {
            drop(inner);
            let _ = fs::remove_file(out_path);
            return Err("已取消".into());
        }
        if hr == E_NOTIMPL {
            drop(inner);
            let _ = fs::remove_file(out_path);
            return Err("该格式不支持修改".into());
        }
        if hr < 0 || !inner.errors.is_empty() {
            let mut msg = if !inner.errors.is_empty() {
                inner.errors.join("；")
            } else {
                format!("修改压缩包失败（错误码 0x{:08X}）", hr as u32)
            };
            if msg.len() > 300 {
                msg.truncate(300);
                msg.push('…');
            }
            drop(inner);
            let _ = fs::remove_file(out_path);
            return Err(msg);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore]
    fn dbg_hg() {
        let p = PathBuf::from("C:/Users/Rin75/Desktop/hg.zip");
        let ar = open(&p).expect("open");
        println!("format={} entries={}", ar.format_name(), ar.entries.len());
        for e in ar.entries.iter().take(8) {
            println!("  {} {} size={} (0x{:x}) packed={} method={:?} attrib=0x{:x} host={:?} comment={:?}", if e.is_dir { "D" } else { "F" }, e.path, e.size, e.size, e.packed, e.method, e.attrib, e.host_os, e.comment);
        }
    }

    #[test]
    fn open_and_extract() {
        let p = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../_tmp/test.7z"));
        let ar = open(&p).expect("open");
        println!("format={} entries={}", ar.format_name(), ar.entries.len());
        for e in &ar.entries {
            println!("  {} {} size={} packed={}", if e.is_dir { "D" } else { "F" }, e.path, e.size, e.packed);
        }
        let out = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../_tmp/out"));
        let _ = fs::remove_dir_all(&out);
        let cancel = Arc::new(AtomicBool::new(false));
        let r = ar.extract_all(&out, cancel, Conflict::Overwrite, |_d, _t, _cur, _force| {});
        match r {
            Ok(_) => println!("extract ok"),
            Err(e) => panic!("extract failed: {}", e),
        }
        let readme = out.join("_tmp/testdata/README.txt");
        assert!(readme.exists(), "README.txt missing");
        assert_eq!(fs::read_to_string(&readme).unwrap().trim(), "README");
        assert!(out.join("_tmp/testdata/素材/视频/切片/直播切片_02.mp4").exists());
        println!("readme={:?}", fs::read_to_string(&readme));
    }

    #[test]
    fn password_test_and_update() {
        let root = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../_tmp"));
        let src = root.join("upd_src");
        let _ = fs::remove_dir_all(&src);
        fs::create_dir_all(src.join("dir")).unwrap();
        fs::write(src.join("a.txt"), "alpha").unwrap();
        fs::write(src.join("dir/b.txt"), "beta beta beta").unwrap();

        for (fmt, ext) in [(7u8, "7z"), (1u8, "zip")] {
            let out = root.join(format!("out/pw.{}", ext));
            let _ = fs::remove_file(&out);
            let r = compress(
                &[src.join("a.txt"), src.join("dir")],
                &out,
                fmt,
                5,
                Some("secret123"),
                Arc::new(AtomicBool::new(false)),
                |_, _, _, _, _| {},
            )
            .unwrap_or_else(|e| panic!("compress pw {}: {}", ext, e));
            assert!(r.out_size > 0);

            // 无密码：7z 加密头打不开；zip 能打开但条目加密、解压与测试都失败
            match open(&out) {
                Ok(ar) => {
                    assert_eq!(ext, "zip");
                    assert!(ar.entries.iter().any(|e| e.encrypted));
                    let ex = root.join(format!("out/pw_no_{}", ext));
                    let _ = fs::remove_dir_all(&ex);
                    let e = ar.extract_all(&ex, Arc::new(AtomicBool::new(false)), Conflict::Overwrite, |_, _, _, _| {});
                    assert!(e.is_err(), "extract without password should fail: {:?}", e);
                    println!("{} no-pw extract err: {:?}", ext, e.err());
                    assert!(ar.test(Arc::new(AtomicBool::new(false)), |_, _, _, _| {}).is_err());
                }
                Err(e) => {
                    assert_eq!(ext, "7z");
                    println!("7z without password err: {}", e);
                }
            }
            // 错误密码
            if ext == "7z" {
                assert!(open_with_password(&out, Some("bad")).is_err());
            }

            // 带密码打开 + 测试 + 解压
            let ar = open_with_password(&out, Some("secret123"))
                .unwrap_or_else(|e| panic!("open pw {}: {}", ext, e));
            let st = ar
                .test(Arc::new(AtomicBool::new(false)), |_, _, _, _| {})
                .unwrap_or_else(|e| panic!("test {}: {}", ext, e));
            assert_eq!(st.items, 2);
            let ex = root.join(format!("out/pw_ok_{}", ext));
            let _ = fs::remove_dir_all(&ex);
            ar.extract_all(&ex, Arc::new(AtomicBool::new(false)), Conflict::Overwrite, |_, _, _, _| {}).unwrap();
            assert_eq!(fs::read_to_string(ex.join("a.txt")).unwrap(), "alpha");
            assert_eq!(fs::read_to_string(ex.join("dir/b.txt")).unwrap(), "beta beta beta");

            // 更新：删除 dir，添加 c.txt
            fs::write(root.join("upd_add_c.txt"), "gamma").unwrap();
            let tmp = root.join(format!("out/pw_upd.{}", ext));
            let _ = fs::remove_file(&tmp);
            ar.update(
                &[root.join("upd_add_c.txt")],
                &["dir".to_string()],
                &tmp,
                Arc::new(AtomicBool::new(false)),
                |_, _, _, _, _| {},
            )
            .unwrap_or_else(|e| panic!("update {}: {}", ext, e));
            drop(ar);
            let ar2 = open_with_password(&tmp, Some("secret123")).unwrap();
            let paths: Vec<&str> = ar2.entries.iter().map(|e| e.path.as_str()).collect();
            println!("{} updated entries: {:?}", ext, paths);
            assert!(paths.iter().any(|p| *p == "a.txt"));
            assert!(paths.iter().any(|p| *p == "upd_add_c.txt"));
            assert!(!paths.iter().any(|p| p.starts_with("dir")));
            assert!(ar2.entries.iter().any(|e| e.encrypted));
            let st2 = ar2
                .test(Arc::new(AtomicBool::new(false)), |_, _, _, _| {})
                .unwrap_or_else(|e| panic!("test updated {}: {}", ext, e));
            assert_eq!(st2.items, 2);
            let ex2 = root.join(format!("out/pw_upd_{}", ext));
            let _ = fs::remove_dir_all(&ex2);
            ar2.extract_all(&ex2, Arc::new(AtomicBool::new(false)), Conflict::Overwrite, |_, _, _, _| {}).unwrap();
            assert_eq!(fs::read_to_string(ex2.join("upd_add_c.txt")).unwrap(), "gamma");
            assert!(!ex2.join("dir").exists());
        }
    }

    #[test]
    fn compress_roundtrip() {
        let root = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../_tmp"));
        let src_dir = root.join("cmp_src/testdata");
        let _ = fs::remove_dir_all(root.join("cmp_src"));
        fs::create_dir_all(src_dir.join("素材/视频/切片")).unwrap();
        fs::write(src_dir.join("README.txt"), "hello bunny").unwrap();
        fs::write(src_dir.join("素材/视频/切片/直播切片_01.mp4"), vec![7u8; 300_000]).unwrap();
        for (fmt, ext) in [(7u8, "7z"), (1u8, "zip")] {
            let out = root.join(format!("out/roundtrip.{}", ext));
            let _ = fs::remove_file(&out);
            let cancel = Arc::new(AtomicBool::new(false));
            let last_done = Arc::new(std::sync::atomic::AtomicU64::new(0));
            let ld = last_done.clone();
            let r = compress(&[src_dir.clone()], &out, fmt, 5, None, cancel, move |d, _t, _c, _o, _f| {
                ld.store(d, Ordering::Relaxed);
            })
            .unwrap_or_else(|e| panic!("compress {} failed: {}", ext, e));
            println!("{}: items={} in={} out={} last_done={}", ext, r.items, r.in_size, r.out_size, last_done.load(Ordering::Relaxed));
            assert!(r.out_size > 0);
            let ar = open(&out).unwrap_or_else(|e| panic!("open {} failed: {}", ext, e));
            let paths: Vec<&str> = ar.entries.iter().map(|e| e.path.as_str()).collect();
            println!("  entries: {:?}", paths);
            assert!(paths.iter().any(|p| p.ends_with("testdata/README.txt")), "README missing in {}", ext);
            assert!(paths.iter().any(|p| p.ends_with("直播切片_01.mp4")), "mp4 missing in {}", ext);
            let ex = root.join(format!("out/roundtrip_{}", ext));
            let _ = fs::remove_dir_all(&ex);
            ar.extract_all(&ex, Arc::new(AtomicBool::new(false)), Conflict::Overwrite, |_, _, _, _| {}).unwrap();
            let got = ex.join("testdata/README.txt");
            assert_eq!(fs::read_to_string(&got).unwrap().trim(), "hello bunny");
            assert!(ex.join("testdata/素材/视频/切片/直播切片_01.mp4").exists());
        }
    }
}
