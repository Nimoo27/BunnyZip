//! 文件关联与「打开方式」注册（HKCU，免管理员）。
//! - ProgID `BunnyZip.Archive`：默认程序关联用
//! - `Applications\BunnyZip.exe`：让 BunnyZip 出现在右键「打开方式」列表
//! - 各压缩包扩展名：备份原默认值后指向 ProgID，并在 OpenWithProgids 登记
//! 关闭时按备份恢复。

use serde::Serialize;
use std::ffi::c_void;
use std::ptr;

#[link(name = "advapi32")]
extern "system" {
    fn RegCreateKeyExW(
        hkey: usize,
        subkey: *const u16,
        reserved: u32,
        class: *mut u16,
        options: u32,
        sam: u32,
        sec: *const core::ffi::c_void,
        out: *mut usize,
        disp: *mut u32,
    ) -> i32;
    fn RegSetValueExW(
        hkey: usize,
        name: *const u16,
        reserved: u32,
        ty: u32,
        data: *const u8,
        cb: u32,
    ) -> i32;
    fn RegDeleteValueW(hkey: usize, name: *const u16) -> i32;
    fn RegDeleteTreeW(hkey: usize, subkey: *const u16) -> i32;
    fn RegOpenKeyExW(hkey: usize, subkey: *const u16, options: u32, sam: u32, out: *mut usize) -> i32;
    fn RegQueryValueExW(
        hkey: usize,
        name: *const u16,
        reserved: *mut u32,
        ty: *mut u32,
        data: *mut u8,
        cb: *mut u32,
    ) -> i32;
    fn RegCloseKey(hkey: usize) -> i32;
}

#[link(name = "shell32")]
extern "system" {
    fn SHChangeNotify(event: i32, flags: u32, item1: *const c_void, item2: *const c_void);
}

const HKCU: usize = 0xFFFF_FFFF_8000_0001;
const KEY_WRITE: u32 = 0x20006;
const KEY_READ: u32 = 0x20019;
const REG_SZ: u32 = 1;

pub const PROG_ID: &str = "BunnyZip.Archive";
const BACKUP_KEY: &str = "Software\\BunnyZip\\AssocBackup";

/// 每个支持的压缩格式一个独立 ProgID（BunnyZip.<ext>）和独立图标；BunnyZip.Archive 作为通用兜底
fn prog_id_for(ext: &str) -> String {
    if ARCHIVE_EXTS.contains(&ext) {
        format!("BunnyZip.{}", ext)
    } else {
        PROG_ID.to_string()
    }
}

fn icon_name_for(ext: &str) -> String {
    if ext == "001" {
        "generic.ico".to_string()
    } else if ARCHIVE_EXTS.contains(&ext) {
        format!("{}.ico", ext)
    } else {
        "generic.ico".to_string()
    }
}

fn prog_label(prog_id: &str) -> String {
    match prog_id {
        "BunnyZip.zip" => "BunnyZip ZIP 压缩包".into(),
        "BunnyZip.7z" => "BunnyZip 7Z 压缩包".into(),
        "BunnyZip.rar" => "BunnyZip RAR 压缩包".into(),
        "BunnyZip.iso" => "BunnyZip ISO 镜像".into(),
        "BunnyZip.wim" => "BunnyZip WIM 镜像".into(),
        "BunnyZip.Archive" => "BunnyZip 压缩包".into(),
        "BunnyZip.001" => "BunnyZip 分卷压缩包".into(),
        other => {
            let ext = other.trim_start_matches("BunnyZip.").to_ascii_uppercase();
            format!("BunnyZip {} 压缩包", ext)
        }
    }
}

fn is_our_progid(v: &str) -> bool {
    v.starts_with("BunnyZip.")
}

const ARCHIVE_EXTS: &[&str] = &[
    "7z", "zip", "rar", "tar", "gz", "tgz", "xz", "txz", "bz2", "tbz2", "zst", "iso", "cab", "wim",
    "lzma", "jar", "apk", "001",
];

#[derive(Serialize, Clone)]
pub struct AssocResult {
    pub enabled: bool,
    pub note: String,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn set_value(hk: usize, name: &str, val: &str) -> i32 {
    let name_w = wide(name);
    let val_w = wide(val);
    let name_ptr = if name.is_empty() { ptr::null() } else { name_w.as_ptr() };
    unsafe {
        RegSetValueExW(
            hk,
            name_ptr,
            0,
            REG_SZ,
            val_w.as_ptr() as *const u8,
            (val_w.len() * 2) as u32,
        )
    }
}

fn write_key(sub: &str, default_val: Option<&str>, values: &[(&str, &str)]) -> Result<(), String> {
    let sub_w = wide(sub);
    let mut hk: usize = 0;
    let rc = unsafe {
        RegCreateKeyExW(
            HKCU,
            sub_w.as_ptr(),
            0,
            ptr::null_mut(),
            0,
            KEY_WRITE,
            ptr::null(),
            &mut hk,
            ptr::null_mut(),
        )
    };
    if rc != 0 {
        return Err(format!("无法写入注册表项 {}（错误 {}）", sub, rc));
    }
    let mut first_err = 0;
    if let Some(v) = default_val {
        let r = set_value(hk, "", v);
        if r != 0 && first_err == 0 {
            first_err = r;
        }
    }
    for (n, v) in values {
        let r = set_value(hk, n, v);
        if r != 0 && first_err == 0 {
            first_err = r;
        }
    }
    unsafe {
        RegCloseKey(hk);
    }
    if first_err != 0 {
        Err(format!("写入注册表值失败（错误 {}）", first_err))
    } else {
        Ok(())
    }
}

fn delete_key(sub: &str) {
    let sub_w = wide(sub);
    unsafe {
        RegDeleteTreeW(HKCU, sub_w.as_ptr());
    }
}

fn delete_value(sub: &str, name: &str) {
    let sub_w = wide(sub);
    let mut hk: usize = 0;
    if unsafe { RegOpenKeyExW(HKCU, sub_w.as_ptr(), 0, KEY_WRITE, &mut hk) } == 0 {
        let name_w = wide(name);
        unsafe {
            RegDeleteValueW(hk, name_w.as_ptr());
            RegCloseKey(hk);
        }
    }
}

fn read_default(sub: &str) -> Option<String> {
    let sub_w = wide(sub);
    let mut hk: usize = 0;
    if unsafe { RegOpenKeyExW(HKCU, sub_w.as_ptr(), 0, KEY_READ, &mut hk) } != 0 {
        return None;
    }
    let mut ty = 0u32;
    let mut buf = [0u8; 1024];
    let mut cb = buf.len() as u32;
    let rc = unsafe {
        RegQueryValueExW(hk, ptr::null(), ptr::null_mut(), &mut ty, buf.as_mut_ptr(), &mut cb)
    };
    unsafe {
        RegCloseKey(hk);
    }
    if rc != 0 || ty != REG_SZ {
        return None;
    }
    let n = (cb as usize).min(buf.len());
    let units: Vec<u16> = buf[..n]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let len = units.iter().position(|&c| c == 0).unwrap_or(units.len());
    Some(String::from_utf16_lossy(&units[..len]))
}

fn notify_shell() {
    unsafe {
        SHChangeNotify(0x0800_0000, 0, ptr::null(), ptr::null());
    }
}

#[derive(Serialize, Clone)]
pub struct AssocState {
    pub ext: String,
    pub enabled: bool,
}

pub fn exts() -> &'static [&'static str] {
    ARCHIVE_EXTS
}

pub fn list() -> Vec<AssocState> {
    ARCHIVE_EXTS
        .iter()
        .map(|ext| AssocState {
            ext: (*ext).to_string(),
            enabled: read_default(&format!("Software\\Classes\\.{}", ext))
                .map(|v| is_our_progid(&v))
                .unwrap_or(false),
        })
        .collect()
}

pub fn is_enabled() -> bool {
    ARCHIVE_EXTS.iter().any(|ext| {
        read_default(&format!("Software\\Classes\\.{}", ext))
            .map(|v| is_our_progid(&v))
            .unwrap_or(false)
    })
}

fn restore_ext(ext: &str) {
    let ext_key = format!("Software\\Classes\\.{}", ext);
    let backup_key = format!("{}\\{}", BACKUP_KEY, ext);
    if read_default(&ext_key).map(|v| is_our_progid(&v)).unwrap_or(false) {
        match read_default(&backup_key) {
            Some(old) if !old.is_empty() => {
                let _ = write_key(&ext_key, Some(&old), &[]);
            }
            _ => {
                delete_value(&ext_key, "");
            }
        }
    }
    for e in ARCHIVE_EXTS {
        delete_value(&format!("{}\\OpenWithProgids", ext_key), &format!("BunnyZip.{}", e));
    }
    delete_value(&format!("{}\\OpenWithProgids", ext_key), PROG_ID);
    delete_value(&format!("{}\\OpenWithProgids", ext_key), "BunnyZip.exe");
    delete_key(&backup_key);
}

fn link_ext(ext: &str) -> Result<(), String> {
    let ext_key = format!("Software\\Classes\\.{}", ext);
    let backup_key = format!("{}\\{}", BACKUP_KEY, ext);
    // 只在第一次备份原默认值，避免开关多次后把备份覆盖成自己的 ProgID
    if read_default(&backup_key).is_none() {
        let old = read_default(&ext_key).unwrap_or_default();
        let _ = write_key(&backup_key, Some(&old), &[]);
    }
    let pid = prog_id_for(ext);
    write_key(&ext_key, Some(&pid), &[])?;
    write_key(
        &format!("{}\\OpenWithProgids", ext_key),
        None,
        &[(pid.as_str(), ""), ("BunnyZip.exe", "")],
    )?;
    Ok(())
}

fn write_progids() -> Result<(), String> {
    let exe = std::env::current_exe()
        .map_err(|e| format!("无法获取程序路径：{}", e))?
        .to_string_lossy()
        .replace('/', "\\");
    let exe_dir = std::path::Path::new(&exe)
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_default();
    let icon_dir = exe_dir.join("icons");
    let icon_of = |name: &str| -> String {
        let p = icon_dir.join(name);
        if p.exists() {
            format!("{},0", p.to_string_lossy().replace('/', "\\"))
        } else {
            format!("{},0", exe)
        }
    };
    let cmd = format!("\"{}\" \"%1\"", exe);

    // 每个支持的格式一个 ProgID（各自图标），另加通用 ProgID 兜底
    let mut prog_ids: Vec<String> = ARCHIVE_EXTS.iter().map(|e| format!("BunnyZip.{}", e)).collect();
    prog_ids.push(PROG_ID.to_string());
    for pid in &prog_ids {
        let ext = pid.trim_start_matches("BunnyZip.");
        let icon = icon_of(&icon_name_for(if ext == "Archive" { "" } else { ext }));
        let label = prog_label(pid);
        write_key(
            &format!("Software\\Classes\\{}", pid),
            Some(&label),
            &[("FriendlyTypeName", label.as_str())],
        )?;
        write_key(
            &format!("Software\\Classes\\{}\\DefaultIcon", pid),
            Some(&icon),
            &[],
        )?;
        write_key(
            &format!("Software\\Classes\\{}\\shell\\open\\command", pid),
            Some(&cmd),
            &[],
        )?;
    }

    // Applications\BunnyZip.exe：出现在「打开方式」列表
    let app_key = "Software\\Classes\\Applications\\BunnyZip.exe";
    write_key(
        app_key,
        Some("BunnyZip"),
        &[("FriendlyAppName", "BunnyZip"), ("ApplicationName", "BunnyZip")],
    )?;
    write_key(
        &format!("{}\\DefaultIcon", app_key),
        Some(&format!("{},0", exe)),
        &[],
    )?;
    write_key(
        &format!("{}\\shell\\open\\command", app_key),
        Some(&cmd),
        &[],
    )?;
    for ext in ARCHIVE_EXTS {
        write_key(&format!("{}\\SupportedTypes", app_key), None, &[(ext, "")])?;
    }
    Ok(())
}

/// 只关联用户勾选的扩展名，其余恢复原样。
pub fn set_selected(exts: &[String]) -> Result<AssocResult, String> {
    let set: std::collections::HashSet<String> = exts
        .iter()
        .map(|e| e.trim().trim_start_matches('.').to_ascii_lowercase())
        .collect();
    let count = ARCHIVE_EXTS.iter().filter(|e| set.contains(**e)).count();

    if count == 0 {
        for ext in ARCHIVE_EXTS {
            restore_ext(ext);
        }
        for e in ARCHIVE_EXTS {
            delete_key(&format!("Software\\Classes\\BunnyZip.{}", e));
        }
        delete_key(&format!("Software\\Classes\\{}", PROG_ID));
        delete_key("Software\\Classes\\Applications\\BunnyZip.exe");
        delete_key(BACKUP_KEY);
        notify_shell();
        return Ok(AssocResult {
            enabled: false,
            note: "已取消文件关联".into(),
        });
    }

    write_progids()?;
    for ext in ARCHIVE_EXTS {
        if set.contains(*ext) {
            link_ext(ext)?;
        } else {
            restore_ext(ext);
        }
    }
    notify_shell();
    Ok(AssocResult {
        enabled: true,
        note: format!("已关联 {} 种格式（打开方式里也会出现 BunnyZip）", count),
    })
}

pub fn set_enabled(enabled: bool) -> Result<AssocResult, String> {
    if !enabled {
        return set_selected(&[]);
    }
    let all: Vec<String> = ARCHIVE_EXTS.iter().map(|e| e.to_string()).collect();
    set_selected(&all)
}
