//! 读取 Windows 系统文件类型图标（即资源管理器里显示的默认图标），转为 PNG data URL 提供给前端。
//! 按扩展名通过 SHGetFileInfoW + SHGFI_USEFILEATTRIBUTES 取得系统图像列表索引，
//! 再用 IImageList(SHIL_JUMBO) 拿到 256px 图标绘制到 32 位 DIB，最后缩放到 128px PNG。

use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr;
use std::sync::{Mutex, OnceLock};

#[repr(C)]
struct Guid {
    d1: u32,
    d2: u16,
    d3: u16,
    d4: [u8; 8],
}

const IID_IIMAGELIST: Guid = Guid {
    d1: 0x46EB_5926,
    d2: 0x582E,
    d3: 0x4017,
    d4: [0x9F, 0xDF, 0xE8, 0x99, 0x8D, 0xAA, 0x09, 0x50],
};

#[repr(C)]
struct ShFileInfoW {
    h_icon: *mut c_void,
    i_icon: i32,
    attrs: u32,
    display: [u16; 260],
    type_name: [u16; 80],
}

#[repr(C)]
struct ImageListVtbl {
    slots: [usize; 10],
    get_icon: unsafe extern "system" fn(*mut c_void, i32, u32, *mut *mut c_void) -> i32,
}

#[repr(C)]
struct BitmapInfoHeader {
    bi_size: u32,
    bi_width: i32,
    bi_height: i32,
    bi_planes: u16,
    bi_bit_count: u16,
    bi_compression: u32,
    bi_size_image: u32,
    bi_x_pels_per_meter: i32,
    bi_y_pels_per_meter: i32,
    bi_clr_used: u32,
    bi_clr_important: u32,
}

#[repr(C)]
struct BitmapInfo {
    header: BitmapInfoHeader,
    colors: [u32; 1],
}

#[link(name = "shell32")]
extern "system" {
    fn SHGetFileInfoW(
        path: *const u16,
        attrs: u32,
        sfi: *mut ShFileInfoW,
        cb: u32,
        flags: u32,
    ) -> usize;
}

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
}

#[link(name = "user32")]
extern "system" {
    fn GetDC(hwnd: *mut c_void) -> *mut c_void;
    fn ReleaseDC(hwnd: *mut c_void, hdc: *mut c_void) -> i32;
    fn DestroyIcon(icon: *mut c_void) -> i32;
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateCompatibleDC(hdc: *mut c_void) -> *mut c_void;
    fn DeleteDC(hdc: *mut c_void) -> i32;
    fn SelectObject(hdc: *mut c_void, obj: *mut c_void) -> *mut c_void;
    fn DeleteObject(obj: *mut c_void) -> i32;
    fn CreateDIBSection(
        hdc: *mut c_void,
        bmi: *const BitmapInfo,
        usage: u32,
        bits: *mut *mut c_void,
        section: *mut c_void,
        offset: u32,
    ) -> *mut c_void;
    fn DrawIconEx(
        hdc: *mut c_void,
        x: i32,
        y: i32,
        icon: *mut c_void,
        w: i32,
        h: i32,
        step: u32,
        brush: *mut c_void,
        flags: u32,
    ) -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

const ICON_SRC: i32 = 256;
const ICON_OUT: u32 = 128;

/// SHGetFileInfoW 的标志位
const SHGFI_ICON: u32 = 0x100;
const SHGFI_USEFILEATTRIBUTES: u32 = 0x10;
const SHGFI_SYSICONINDEX: u32 = 0x4000;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
const ILD_TRANSPARENT: u32 = 0x1;
const DI_NORMAL: u32 = 0x3;

unsafe fn jumbo_icon(index: i32) -> Option<*mut c_void> {
    let module_name = wide("shell32.dll");
    let h = LoadLibraryW(module_name.as_ptr());
    if h.is_null() {
        return None;
    }
    let p = GetProcAddress(h, b"SHGetImageList\0".as_ptr());
    if p.is_null() {
        return None;
    }
    let f: unsafe extern "system" fn(i32, *const Guid, *mut *mut c_void) -> i32 =
        std::mem::transmute(p);
    let mut list: *mut c_void = ptr::null_mut();
    // SHIL_JUMBO = 4（256px；Vista+ 可用）
    let hr = f(4, &IID_IIMAGELIST, &mut list);
    if hr < 0 || list.is_null() {
        return None;
    }
    let vtbl = *(list as *const *const ImageListVtbl);
    let mut hicon: *mut c_void = ptr::null_mut();
    let hr2 = ((*vtbl).get_icon)(list, index, ILD_TRANSPARENT, &mut hicon);
    // release IImageList（IUnknown::Release 是 vtable 第 3 个槽）
    let release: unsafe extern "system" fn(*mut c_void) -> u32 =
        std::mem::transmute(*((vtbl as *const usize).add(2)));
    release(list);
    if hr2 >= 0 && !hicon.is_null() {
        Some(hicon)
    } else {
        None
    }
}

/// 取得某个文件类型（扩展名，或 "__dir__" 表示文件夹，空串表示无扩展名）的系统图标句柄
unsafe fn hicon_for(key: &str) -> *mut c_void {
    // 先尝试用真实的空临时文件探测（能拿到 Win11 上 UWP/应用关联的图标，如 .txt → 记事本）；
    // 失败或拿不到时退回 SHGFI_USEFILEATTRIBUTES 仅按扩展名查询。
    if key != "__dir__" && !key.is_empty() {
        let dir = std::env::temp_dir().join("BunnyZip").join("sysicons");
        if std::fs::create_dir_all(&dir).is_ok() {
            let probe = dir.join(format!("probe.{}", key));
            if std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(&probe)
                .is_ok()
            {
                let probe_w = wide(&probe.to_string_lossy());
                let mut sfi: ShFileInfoW = std::mem::zeroed();
                let r = SHGetFileInfoW(
                    probe_w.as_ptr(),
                    0,
                    &mut sfi,
                    std::mem::size_of::<ShFileInfoW>() as u32,
                    SHGFI_SYSICONINDEX | SHGFI_ICON,
                );
                let _ = std::fs::remove_file(&probe);
                if r != 0 {
                    if sfi.i_icon != 0 {
                        if let Some(hicon) = jumbo_icon(sfi.i_icon) {
                            return hicon;
                        }
                    }
                    if !sfi.h_icon.is_null() {
                        return sfi.h_icon;
                    }
                }
            }
        }
    }
    let (path, attrs) = if key == "__dir__" {
        (wide("folder"), FILE_ATTRIBUTE_DIRECTORY)
    } else if key.is_empty() {
        (wide("file"), FILE_ATTRIBUTE_NORMAL)
    } else {
        (wide(&format!("file.{}", key)), FILE_ATTRIBUTE_NORMAL)
    };
    let mut sfi: ShFileInfoW = std::mem::zeroed();
    let r = SHGetFileInfoW(
        path.as_ptr(),
        attrs,
        &mut sfi,
        std::mem::size_of::<ShFileInfoW>() as u32,
        SHGFI_SYSICONINDEX | SHGFI_USEFILEATTRIBUTES,
    );
    if r != 0 {
        if let Some(hicon) = jumbo_icon(sfi.i_icon) {
            return hicon;
        }
    }
    let mut sfi2: ShFileInfoW = std::mem::zeroed();
    let r2 = SHGetFileInfoW(
        path.as_ptr(),
        attrs,
        &mut sfi2,
        std::mem::size_of::<ShFileInfoW>() as u32,
        SHGFI_ICON | SHGFI_USEFILEATTRIBUTES,
    );
    if r2 != 0 && !sfi2.h_icon.is_null() {
        return sfi2.h_icon;
    }
    ptr::null_mut()
}

/// 把 HICON 画到 32 位顶向下 DIB，返回 RGBA 像素（BGRA 反预乘）
unsafe fn hicon_to_rgba(hicon: *mut c_void, size: i32) -> Option<Vec<u8>> {
    let screen = GetDC(ptr::null_mut());
    if screen.is_null() {
        return None;
    }
    let dc = CreateCompatibleDC(screen);
    if dc.is_null() {
        ReleaseDC(ptr::null_mut(), screen);
        return None;
    }
    let mut bmi = BitmapInfo {
        header: BitmapInfoHeader {
            bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
            bi_width: size,
            bi_height: -size,
            bi_planes: 1,
            bi_bit_count: 32,
            bi_compression: 0,
            bi_size_image: 0,
            bi_x_pels_per_meter: 0,
            bi_y_pels_per_meter: 0,
            bi_clr_used: 0,
            bi_clr_important: 0,
        },
        colors: [0],
    };
    let mut bits: *mut c_void = ptr::null_mut();
    let hbmp = CreateDIBSection(dc, &mut bmi, 0, &mut bits, ptr::null_mut(), 0);
    if hbmp.is_null() || bits.is_null() {
        DeleteDC(dc);
        ReleaseDC(ptr::null_mut(), screen);
        return None;
    }
    let byte_len = (size as usize) * (size as usize) * 4;
    ptr::write_bytes(bits as *mut u8, 0, byte_len);
    let old = SelectObject(dc, hbmp);
    let ok = DrawIconEx(dc, 0, 0, hicon, size, size, 0, ptr::null_mut(), DI_NORMAL);
    let pixels = std::slice::from_raw_parts(bits as *const u8, byte_len).to_vec();
    SelectObject(dc, old);
    DeleteObject(hbmp);
    DeleteDC(dc);
    ReleaseDC(ptr::null_mut(), screen);
    if ok == 0 {
        return None;
    }
    let mut out = vec![0u8; byte_len];
    for i in 0..(size as usize * size as usize) {
        let b = pixels[i * 4] as u32;
        let g = pixels[i * 4 + 1] as u32;
        let r = pixels[i * 4 + 2] as u32;
        let a = pixels[i * 4 + 3] as u32;
        if a == 0 {
            continue;
        }
        let (rr, gg, bb) = if a < 255 {
            (
                (r * 255 / a).min(255),
                (g * 255 / a).min(255),
                (b * 255 / a).min(255),
            )
        } else {
            (r, g, b)
        };
        out[i * 4] = rr as u8;
        out[i * 4 + 1] = gg as u8;
        out[i * 4 + 2] = bb as u8;
        out[i * 4 + 3] = a as u8;
    }
    Some(out)
}

fn render_icon(key: &str) -> Option<String> {
    unsafe {
        let hicon = hicon_for(key);
        if hicon.is_null() {
            return None;
        }
        let rgba = hicon_to_rgba(hicon, ICON_SRC);
        DestroyIcon(hicon);
        let rgba = rgba?;
        let img: image::RgbaImage = image::RgbaImage::from_raw(ICON_SRC as u32, ICON_SRC as u32, rgba)?;
        let small = if img.width() > ICON_OUT {
            image::imageops::resize(&img, ICON_OUT, ICON_OUT, image::imageops::FilterType::Lanczos3)
        } else {
            img
        };
        let mut cur = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(small)
            .write_to(&mut cur, image::ImageFormat::Png)
            .ok()?;
        Some(format!(
            "data:image/png;base64,{}",
            crate::b64_encode(cur.get_ref())
        ))
    }
}

fn normalize_key(raw: &str) -> String {
    let k = raw.trim().trim_start_matches('.').to_ascii_lowercase();
    if k == "__dir__" {
        return k;
    }
    k.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(16)
        .collect()
}

static CACHE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();

/// 批量获取系统文件类型图标（key → PNG data URL）。结果缓存在进程内，重复请求直接命中。
pub fn icons_for(keys: &[String]) -> HashMap<String, String> {
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut out: HashMap<String, String> = HashMap::new();
    for raw in keys {
        let key = normalize_key(raw);
        if out.contains_key(&key) {
            continue;
        }
        if let Ok(g) = cache.lock() {
            if let Some(v) = g.get(&key) {
                out.insert(key, v.clone());
                continue;
            }
        }
        if let Some(url) = render_icon(&key) {
            if let Ok(mut g) = cache.lock() {
                g.insert(key.clone(), url.clone());
            }
            out.insert(key, url);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    fn b64_decode(s: &str) -> Vec<u8> {
        let inv = |c: u8| -> i32 {
            match c {
                b'A'..=b'Z' => (c - b'A') as i32,
                b'a'..=b'z' => (c - b'a' + 26) as i32,
                b'0'..=b'9' => (c - b'0' + 52) as i32,
                b'+' => 62,
                b'/' => 63,
                _ => -1,
            }
        };
        let bytes: Vec<u8> = s.bytes().filter(|c| *c != b'=').collect();
        let mut out = Vec::new();
        let mut i = 0;
        while i + 3 < bytes.len() {
            let n = (inv(bytes[i]) << 18)
                | (inv(bytes[i + 1]) << 12)
                | (inv(bytes[i + 2]) << 6)
                | inv(bytes[i + 3]);
            out.push((n >> 16) as u8);
            out.push((n >> 8) as u8);
            out.push(n as u8);
            i += 4;
        }
        let rem = bytes.len() - i;
        if rem >= 2 {
            let mut n = (inv(bytes[i]) << 18) | (inv(bytes[i + 1]) << 12);
            if rem == 3 {
                n |= inv(bytes[i + 2]) << 6;
            }
            out.push((n >> 16) as u8);
            if rem == 3 {
                out.push((n >> 8) as u8);
            }
        }
        out
    }

    #[test]
    fn sample_icons() {
        let keys: Vec<String> = ["__dir__", "", "txt", "zip", "png", "mp4", "docx", "exe", "7z"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let map = super::icons_for(&keys);
        let outdir = std::env::var("SYSICON_TEST_OUT").unwrap_or_default();
        for k in &keys {
            let url = map.get(k.as_str()).map(|s| s.as_str()).unwrap_or("");
            println!("key={:?} url_len={}", k, url.len());
            if !outdir.is_empty() && !url.is_empty() {
                if let Some(b64) = url.strip_prefix("data:image/png;base64,") {
                    let name = if k.is_empty() { "noext".to_string() } else { k.replace("__", "") };
                    let _ = std::fs::write(std::path::Path::new(&outdir).join(format!("{}.png", name)), b64_decode(b64));
                }
            }
        }
        assert!(map.contains_key("txt") || map.contains_key("zip"));
    }
}
