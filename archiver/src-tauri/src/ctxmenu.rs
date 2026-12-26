//! 右键菜单集成：直接写 HKCU 注册表（advapi32），不依赖 reg.exe。
//! - Windows 11（build >= 22000）：只注册稀疏 MSIX 包 + IExplorerCommand（bunnyzip_ctx.dll），
//!   菜单收进「BunnyZip」子菜单，不写传统 verb 键，避免同一菜单里出现重复项。
//! - Windows 10：传统 HKCU verb（子菜单 + 压缩包扩展名解压项）。

use serde::Serialize;
use std::path::PathBuf;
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
    fn RegCloseKey(hkey: usize) -> i32;
    fn RegOpenKeyExW(hkey: usize, subkey: *const u16, options: u32, sam: u32, out: *mut usize) -> i32;
    fn RegDeleteTreeW(hkey: usize, subkey: *const u16) -> i32;
}

const HKCU: usize = 0xFFFF_FFFF_8000_0001;
const KEY_WRITE: u32 = 0x20006;
const KEY_READ: u32 = 0x20019;
const REG_SZ: u32 = 1;

const ARCHIVE_EXTS: &[&str] = &[
    "7z", "zip", "rar", "tar", "gz", "tgz", "xz", "txz", "bz2", "tbz2", "zst", "iso", "cab", "wim",
    "lzma", "jar", "apk",
];

/// 旧版父菜单 / 级联容器键（仅用于升级时清理，不再写入）
const STAR_KEY: &str = "Software\\Classes\\*\\shell\\BunnyZip";
const BG_KEY: &str = "Software\\Classes\\Directory\\Background\\shell\\BunnyZip";
const DIR_KEY: &str = "Software\\Classes\\Directory\\shell\\BunnyZip";
const MARKER_KEY: &str = "Software\\BunnyZip";
const FILE_MENU_KEY: &str = "Software\\Classes\\BunnyZip.Menu.File";
const BG_MENU_KEY: &str = "Software\\Classes\\BunnyZip.Menu.Bg";

/// 传统菜单一级压缩项（键名, 标签, 命令行参数）——文件与文件夹共用
const FILE_FLAT_VERBS: &[(&str, &str, &str)] = &[
    ("BunnyZipQuick7z", "压缩为 .7z", "--quick7z"),
    ("BunnyZipQuickZip", "压缩为 .zip", "--quickzip"),
    ("BunnyZipCompress", "添加到压缩包…", "--compress"),
];
/// 文件夹空白处的一级压缩项
const BG_FLAT_VERBS: &[(&str, &str, &str)] = &[
    ("BunnyZipBgQuick7z", "压缩当前文件夹为 .7z", "--quick7z"),
    ("BunnyZipBgQuickZip", "压缩当前文件夹为 .zip", "--quickzip"),
    ("BunnyZipBgCompress", "添加到压缩包…", "--compress"),
];

/// 与 ctxdll 中 8 个 IExplorerCommand 类保持一致（每个一级菜单项一个 CLSID）
const ALL_CLSIDS: [&str; 8] = [
    "{7B1E2C4A-9D3F-4A6B-8E51-2F4C6D8A1B01}",
    "{7B1E2C4A-9D3F-4A6B-8E51-2F4C6D8A1B02}",
    "{7B1E2C4A-9D3F-4A6B-8E51-2F4C6D8A1B03}",
    "{7B1E2C4A-9D3F-4A6B-8E51-2F4C6D8A1B04}",
    "{7B1E2C4A-9D3F-4A6B-8E51-2F4C6D8A1B05}",
    "{7B1E2C4A-9D3F-4A6B-8E51-2F4C6D8A1B06}",
    "{7B1E2C4A-9D3F-4A6B-8E51-2F4C6D8A1B07}",
    "{7B1E2C4A-9D3F-4A6B-8E51-2F4C6D8A1B08}",
];

#[derive(Serialize, Clone)]
pub struct CtxResult {
    pub enabled: bool,
    pub new_menu: bool,
    pub note: String,
}

fn flat_key(scope: &str, verb: &str) -> String {
    format!("Software\\Classes\\{}\\shell\\{}", scope, verb)
}

fn ext_key(ext: &str, verb: &str) -> String {
    format!("Software\\Classes\\SystemFileAssociations\\.{}\\shell\\{}", ext, verb)
}

fn clsid_key(clsid: &str) -> String {
    format!("Software\\Classes\\CLSID\\{}\\InprocServer32", clsid)
}

fn clsid_root(clsid: &str) -> String {
    format!("Software\\Classes\\CLSID\\{}", clsid)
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

/// 创建/覆盖一个键并写入默认值与若干命名值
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

fn key_exists(sub: &str) -> bool {
    let sub_w = wide(sub);
    let mut hk: usize = 0;
    let rc = unsafe { RegOpenKeyExW(HKCU, sub_w.as_ptr(), 0, KEY_READ, &mut hk) };
    if rc == 0 {
        unsafe {
            RegCloseKey(hk);
        }
        true
    } else {
        false
    }
}

pub fn is_enabled() -> bool {
    key_exists(MARKER_KEY)
}

#[repr(C)]
struct OsVersionInfoW {
    size: u32,
    major: u32,
    minor: u32,
    build: u32,
    platform: u32,
    csd: [u16; 128],
}

#[link(name = "ntdll")]
extern "system" {
    fn RtlGetVersion(info: *mut OsVersionInfoW) -> i32;
}

fn windows_build() -> u32 {
    let mut v = OsVersionInfoW {
        size: std::mem::size_of::<OsVersionInfoW>() as u32,
        major: 0,
        minor: 0,
        build: 0,
        platform: 0,
        csd: [0; 128],
    };
    unsafe {
        RtlGetVersion(&mut v);
    }
    v.build
}

fn is_win11() -> bool {
    windows_build() >= 22000
}

fn exe_path() -> Result<String, String> {
    Ok(std::env::current_exe()
        .map_err(|e| format!("无法定位程序路径：{}", e))?
        .to_string_lossy()
        .replace('/', "\\"))
}

fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_default()
}

/// 以隐藏窗口运行 shell 目录下的 PowerShell 脚本
fn run_ps(script: &PathBuf) -> Result<(), String> {
    if !script.exists() {
        return Err(format!("缺少脚本 {}", script.display()));
    }
    let mut cmd = std::process::Command::new("powershell.exe");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-WindowStyle",
        "Hidden",
        "-File",
    ])
    .arg(script);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let out = cmd.output().map_err(|e| format!("无法启动 PowerShell：{}", e))?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let so = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let msg = if !err.is_empty() { err } else if !so.is_empty() { so } else { format!("退出码 {}", out.status) };
        Err(msg)
    }
}

/// 删除所有传统 verb 键（含旧版本写入的父菜单/级联容器命名）
fn remove_legacy_keys() {
    delete_key(STAR_KEY);
    delete_key(BG_KEY);
    delete_key(DIR_KEY);
    delete_key(FILE_MENU_KEY);
    delete_key(BG_MENU_KEY);
    for scope in ["*", "Directory"] {
        for (verb, _, _) in FILE_FLAT_VERBS {
            delete_key(&flat_key(scope, verb));
        }
    }
    for (verb, _, _) in BG_FLAT_VERBS {
        delete_key(&flat_key("Directory\\Background", verb));
    }
    for ext in ARCHIVE_EXTS {
        for verb in [
            "BunnyZip",
            "BunnyZipOpen",
            "BunnyZipExtractHere",
            "BunnyZipExtractTo",
            "BunnyZipExtractSmart",
        ] {
            delete_key(&ext_key(ext, verb));
        }
    }
}

/// 传统菜单（Win10 / Win11 回退）：所有动作直接作为一级菜单项，不再有 BunnyZip 父菜单
fn write_legacy(exe: &str, icon: &str) -> Result<(), String> {
    // 文件（*）与文件夹（Directory）：压缩为 .7z / .zip / 添加到压缩包…
    for scope in ["*", "Directory"] {
        for (verb, label, flag) in FILE_FLAT_VERBS {
            let key = flat_key(scope, verb);
            write_key(
                &key,
                Some(label),
                &[("Icon", icon), ("MultiSelectModel", "Player")],
            )?;
            write_key(
                &format!("{}\\command", key),
                Some(&format!("\"{}\" {} \"%1\"", exe, flag)),
                &[],
            )?;
        }
    }

    // 文件夹空白处
    for (verb, label, flag) in BG_FLAT_VERBS {
        let key = flat_key("Directory\\Background", verb);
        write_key(&key, Some(label), &[("Icon", icon)])?;
        write_key(
            &format!("{}\\command", key),
            Some(&format!("\"{}\" {} \"%V\"", exe, flag)),
            &[],
        )?;
    }

    // 压缩包文件：打开 / 解压到当前文件夹 / 解压到同名文件夹（按扩展名注册，只在这些类型上出现）
    for ext in ARCHIVE_EXTS {
        for (verb, label, flag) in [
            ("BunnyZipExtractSmart", "智能解压", "--extract-smart"),
            ("BunnyZipOpen", "用 BunnyZip 打开", "--open"),
            ("BunnyZipExtractHere", "解压到当前文件夹", "--extract-here"),
            ("BunnyZipExtractTo", "解压到同名文件夹", "--extract-to"),
        ] {
            let key = ext_key(ext, verb);
            write_key(&key, Some(label), &[("Icon", icon)])?;
            write_key(
                &format!("{}\\command", key),
                Some(&format!("\"{}\" {} \"%1\"", exe, flag)),
                &[],
            )?;
        }
    }
    Ok(())
}

pub fn set_enabled(enabled: bool) -> Result<CtxResult, String> {
    let shell_dir = exe_dir().join("shell");

    if !enabled {
        remove_legacy_keys();
        for clsid in ALL_CLSIDS {
            delete_key(&clsid_root(clsid));
        }
        delete_key(MARKER_KEY);
        let _ = run_ps(&shell_dir.join("uninstall.ps1"));
        return Ok(CtxResult {
            enabled: false,
            new_menu: false,
            note: "已从右键菜单移除".to_string(),
        });
    }

    let exe = exe_path()?;
    let dir = exe_dir();
    let icon = format!("\"{}\",0", exe);
    let dll = dir.join("bunnyzip_ctx.dll").to_string_lossy().replace('/', "\\");

    // 先清掉旧版本写入的所有传统键，避免同一菜单出现重复项
    remove_legacy_keys();

    if is_win11() {
        // Windows 11：优先走新式菜单（稀疏包 + 多个 IExplorerCommand 一级菜单项）
        for clsid in ALL_CLSIDS {
            write_key(
                &clsid_key(clsid),
                Some(&dll),
                &[("ThreadingModel", "Apartment")],
            )?;
        }
        write_key(MARKER_KEY, Some("1"), &[])?;
        match run_ps(&shell_dir.join("install.ps1")) {
            Ok(()) => Ok(CtxResult {
                enabled: true,
                new_menu: true,
                note: "已集成到右键菜单".to_string(),
            }),
            Err(e) => {
                // 新式菜单注册失败（未开启开发者模式 / 包注册被策略拦截 / 非管理员等）：
                // 清掉半成品，退回当前用户的传统 verb（Win11 位于「显示更多选项」），保证至少可用
                for clsid in ALL_CLSIDS {
                    delete_key(&clsid_root(clsid));
                }
                delete_key(MARKER_KEY);
                match write_legacy(&exe, &icon) {
                    Ok(()) => {
                        write_key(MARKER_KEY, Some("1"), &[])?;
                        Ok(CtxResult {
                            enabled: true,
                            new_menu: false,
                            note: format!(
                                "新式右键菜单注册失败，已改用经典右键菜单（在「显示更多选项」中）。原因：{}",
                                e
                            ),
                        })
                    }
                    Err(e2) => Err(format!(
                        "右键菜单注册失败：{}；经典菜单同样失败：{}",
                        e, e2
                    )),
                }
            }
        }
    } else {

    // Windows 10：传统 HKCU verb
    write_legacy(&exe, &icon)?;
    write_key(MARKER_KEY, Some("1"), &[])?;
    Ok(CtxResult {
        enabled: true,
        new_menu: false,
        note: "已集成到右键菜单".to_string(),
    })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 校验传统菜单的一级平铺结构：文件 / 文件夹 / 背景各有独立的压缩 verb 与 command，
    /// 压缩包扩展名保留解压三项；旧的 BunnyZip 父菜单与级联容器不再写入
    #[test]
    fn legacy_flat_shape() {
        let exe = "C:\\test\\BunnyZip.exe";
        let icon = "\"C:\\test\\BunnyZip.exe\",0";
        remove_legacy_keys();
        write_legacy(exe, icon).unwrap();
        assert!(!key_exists(STAR_KEY));
        assert!(!key_exists(DIR_KEY));
        assert!(!key_exists(BG_KEY));
        assert!(!key_exists(FILE_MENU_KEY));
        assert!(!key_exists(BG_MENU_KEY));
        for scope in ["*", "Directory"] {
            for (verb, _, _) in FILE_FLAT_VERBS {
                let key = flat_key(scope, verb);
                assert!(key_exists(&key), "missing {}", key);
                assert!(key_exists(&format!("{}\\command", key)));
            }
        }
        for (verb, _, _) in BG_FLAT_VERBS {
            let key = flat_key("Directory\\Background", verb);
            assert!(key_exists(&key), "missing {}", key);
            assert!(key_exists(&format!("{}\\command", key)));
        }
        for verb in ["BunnyZipOpen", "BunnyZipExtractHere", "BunnyZipExtractTo"] {
            let key = ext_key("zip", verb);
            assert!(key_exists(&key), "missing {}", key);
            assert!(key_exists(&format!("{}\\command", key)));
        }
        remove_legacy_keys();
        for (verb, _, _) in FILE_FLAT_VERBS {
            assert!(!key_exists(&flat_key("*", verb)));
            assert!(!key_exists(&flat_key("Directory", verb)));
        }
        for (verb, _, _) in BG_FLAT_VERBS {
            assert!(!key_exists(&flat_key("Directory\\Background", verb)));
        }
    }
}
