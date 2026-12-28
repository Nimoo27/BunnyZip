use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use windows::core::{GUID, Interface, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile,
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyValueW, RegDeleteTreeW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY, KEY_WRITE, REG_DWORD,
    REG_OPTION_NON_VOLATILE, REG_SZ,
};
use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId, OpenProcessToken};
use windows::Win32::UI::Shell::{
    FileOpenDialog, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, IFileOpenDialog, IShellLinkW, ShellLink,
    SIGDN_FILESYSPATH, SHGetKnownFolderPath, FOLDERID_Desktop, FOLDERID_Programs,
};
use windows::Win32::Security::{TokenElevation, GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY};

pub const APP_NAME: &str = "BunnyZip";
pub const APP_VERSION: &str = "1.3.10-beta";
pub const APP_EXE: &str = "BunnyZip.exe";
pub const UNINST_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\BunnyZip";
const DEV_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock";
const DEV_VALUE: &str = "AllowDevelopmentWithoutDevLicense";

const CREATE_NO_WINDOW: u32 = 0x08000000;
const DETACHED_PROCESS: u32 = 0x00000008;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn to_str_lossy(buf: &[u8]) -> String {
    String::from_utf8_lossy(buf).to_string()
}

pub fn is_elevated() -> bool {
    unsafe {
        let mut token: HANDLE = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elev = TOKEN_ELEVATION::default();
        let mut sz = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elev as *mut _ as *mut _),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut sz,
        );
        CloseHandle(token);
        ok.is_ok() && elev.TokenIsElevated != 0
    }
}

/// Official loader API check (handles both WOW64 hives, fixed vs evergreen runtime, registry policies).
pub fn webview2_runtime_installed() -> bool {
    wry::webview_version()
        .map(|v| !v.trim().is_empty() && v != "0.0.0.0")
        .unwrap_or(false)
}

pub fn default_install_dir() -> String {
    // Match NSIS: reuse existing registered InstallLocation if present, else %ProgramFiles%\BunnyZip
    if let Some(loc) = reg_get_str(HKEY_LOCAL_MACHINE, UNINST_KEY, "InstallLocation") {
        if !loc.trim().is_empty() {
            return loc;
        }
    }
    let pf = std::env::var("ProgramFiles")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| r"C:\Program Files".to_string());
    format!(r"{}\BunnyZip", pf.trim_end_matches('\\'))
}

pub fn current_install_dir_from_reg() -> Option<String> {
    reg_get_str(HKEY_LOCAL_MACHINE, UNINST_KEY, "InstallLocation").filter(|s| !s.trim().is_empty())
}

pub fn disk_free_gb(path: &str) -> f64 {
    let root = drive_root(path);
    let w = wide(&root);
    let mut avail = 0u64;
    unsafe {
        if GetDiskFreeSpaceExW(PCWSTR(w.as_ptr()), Some(&mut avail), None, None).is_ok() {
            return ((avail as f64) / (1024.0 * 1024.0 * 1024.0) * 10.0).round() / 10.0;
        }
    }
    0.0
}

fn drive_root(path: &str) -> String {
    let chars: Vec<char> = path.chars().collect();
    if chars.len() >= 3 && chars[1] == ':' && (chars[2] == '\\' || chars[2] == '/') {
        return format!("{}:\\", chars[0]);
    }
    path.to_string()
}

pub fn run_hidden(exe: &Path, args: &[&str]) -> (i32, String) {
    let out = Command::new(exe)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output();
    match out {
        Ok(o) => {
            let mut s = to_str_lossy(&o.stdout);
            let err = to_str_lossy(&o.stderr);
            if !err.trim().is_empty() {
                if !s.trim().is_empty() {
                    s.push_str(" ");
                }
                s.push_str(&err);
            }
            let s: String = s.trim().chars().take(500).collect();
            (o.status.code().unwrap_or(-1), s)
        }
        Err(e) => (-1, e.to_string()),
    }
}

fn taskkill_bunnyzip() {
    let sys32 = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let tk = PathBuf::from(sys32).join("System32\\taskkill.exe");
    let _ = run_hidden(&tk, &["/IM", APP_EXE, "/F"]);
}

fn reg_ok(e: windows::Win32::Foundation::WIN32_ERROR, what: &str) -> Result<(), String> {
    if e.0 == 0 {
        Ok(())
    } else {
        Err(format!("{} (error {})", what, e.0))
    }
}

fn reg_set_bytes(subkey: &str, name: &str, ty: windows::Win32::System::Registry::REG_VALUE_TYPE, data: &[u8]) -> Result<(), String> {
    unsafe {
        let sk = wide(subkey);
        let vn = wide(name);
        let mut hk: HKEY = HKEY::default();
        reg_ok(
            RegCreateKeyExW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(sk.as_ptr()),
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE | KEY_WOW64_64KEY,
                None,
                &mut hk,
                None,
            ),
            "RegCreateKeyExW",
        )?;
        let r = RegSetValueExW(hk, PCWSTR(vn.as_ptr()), None, ty, Some(data));
        RegCloseKey(hk);
        reg_ok(r, "RegSetValueExW")
    }
}

pub fn reg_set_str(root: HKEY, subkey: &str, name: &str, val: &str) -> Result<(), String> {
    unsafe {
        let sk = wide(subkey);
        let vn = wide(name);
        let mut hk: HKEY = HKEY::default();
        reg_ok(
            RegCreateKeyExW(
                root,
                PCWSTR(sk.as_ptr()),
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE | KEY_WOW64_64KEY,
                None,
                &mut hk,
                None,
            ),
            "RegCreateKeyExW",
        )?;
        let w = wide(val);
        let bytes = std::slice::from_raw_parts(w.as_ptr() as *const u8, w.len() * 2);
        let r = RegSetValueExW(hk, PCWSTR(vn.as_ptr()), None, REG_SZ, Some(bytes));
        RegCloseKey(hk);
        reg_ok(r, "RegSetValueExW")
    }
}

fn reg_set_dword(subkey: &str, name: &str, val: u32) -> Result<(), String> {
    reg_set_bytes(subkey, name, REG_DWORD, &val.to_le_bytes())
}

fn reg_open_read(root: HKEY, subkey: &str) -> Option<HKEY> {
    unsafe {
        let sk = wide(subkey);
        let mut hk: HKEY = HKEY::default();
        let r = RegOpenKeyExW(root, PCWSTR(sk.as_ptr()), None, KEY_READ | KEY_WOW64_64KEY, &mut hk);
        if r.0 == 0 {
            Some(hk)
        } else {
            None
        }
    }
}

pub fn reg_get_str(root: HKEY, subkey: &str, name: &str) -> Option<String> {
    unsafe {
        let hk = reg_open_read(root, subkey)?;
        let vn = wide(name);
        let mut ty = windows::Win32::System::Registry::REG_VALUE_TYPE(0);
        let mut sz = 0u32;
        let r1 = RegQueryValueExW(hk, PCWSTR(vn.as_ptr()), None, Some(&mut ty), None, Some(&mut sz));
        if r1.0 != 0 || sz < 2 || sz > 65536 {
            RegCloseKey(hk);
            return None;
        }
        let mut buf = vec![0u8; sz as usize];
        let r2 = RegQueryValueExW(
            hk,
            PCWSTR(vn.as_ptr()),
            None,
            Some(&mut ty),
            Some(buf.as_mut_ptr()),
            Some(&mut sz),
        );
        RegCloseKey(hk);
        if r2.0 != 0 || ty != REG_SZ {
            return None;
        }
        let u16s: Vec<u16> = buf[..(sz as usize).min(buf.len())]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&c| c != 0)
            .collect();
        Some(String::from_utf16_lossy(&u16s))
    }
}

fn reg_get_dword(subkey: &str, name: &str) -> Option<u32> {
    unsafe {
        let hk = reg_open_read(HKEY_LOCAL_MACHINE, subkey)?;
        let vn = wide(name);
        let mut ty = windows::Win32::System::Registry::REG_VALUE_TYPE(0);
        let mut buf = [0u8; 4];
        let mut sz = 4u32;
        let r = RegQueryValueExW(
            hk,
            PCWSTR(vn.as_ptr()),
            None,
            Some(&mut ty),
            Some(buf.as_mut_ptr()),
            Some(&mut sz),
        );
        RegCloseKey(hk);
        if r.0 != 0 || ty != REG_DWORD {
            None
        } else {
            Some(u32::from_le_bytes(buf))
        }
    }
}

fn reg_delete_value(subkey: &str, name: &str) {
    unsafe {
        let sk = wide(subkey);
        let vn = wide(name);
        let _ = RegDeleteKeyValueW(HKEY_LOCAL_MACHINE, PCWSTR(sk.as_ptr()), PCWSTR(vn.as_ptr()));
    }
}

pub fn known_folder(rfid: *const GUID) -> Option<PathBuf> {
    unsafe {
        let pw: PWSTR = SHGetKnownFolderPath(rfid, Default::default(), None).ok()?;
        if pw.0.is_null() {
            return None;
        }
        let mut len = 0;
        while *pw.0.add(len) != 0 {
            len += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(pw.0, len));
        CoTaskMemFree(Some(pw.0 as *const _));
        if s.is_empty() {
            None
        } else {
            Some(PathBuf::from(s))
        }
    }
}

pub fn create_shortcut(lnk: &Path, target: &Path, icon: Option<&Path>) -> Result<(), String> {
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let init_ok = hr.0 >= 0;
        let r = create_shortcut_inner(lnk, target, icon);
        if init_ok {
            CoUninitialize();
        }
        r
    }
}

unsafe fn create_shortcut_inner(lnk: &Path, target: &Path, icon: Option<&Path>) -> Result<(), String> {
    let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
        .map_err(|e| format!("CoCreateInstance IShellLinkW: {e}"))?;
    let target_w = wide(&target.to_string_lossy());
    link.SetPath(PCWSTR(target_w.as_ptr()))
        .map_err(|e| format!("SetPath: {e}"))?;
    if let Some(ic) = icon {
        let ic_w = wide(&ic.to_string_lossy());
        link.SetIconLocation(PCWSTR(ic_w.as_ptr()), 0)
            .map_err(|e| format!("SetIconLocation: {e}"))?;
    }
    if let Some(parent) = lnk.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let pf: IPersistFile = link
        .cast()
        .map_err(|e| format!("cast IPersistFile: {e}"))?;
    let lnk_w = wide(&lnk.to_string_lossy());
    pf.Save(PCWSTR(lnk_w.as_ptr()), true)
        .map_err(|e| format!("Save shortcut: {e}"))?;
    Ok(())
}

fn remove_shortcuts() {
    if let Some(desktop) = known_folder(&FOLDERID_Desktop) {
        let _ = fs::remove_file(desktop.join("BunnyZip.lnk"));
    }
    if let Some(programs) = known_folder(&FOLDERID_Programs) {
        let dir = programs.join("BunnyZip");
        let _ = fs::remove_file(dir.join("BunnyZip.lnk"));
        let _ = fs::remove_file(dir.join("卸载 BunnyZip.lnk"));
        let _ = fs::remove_dir(&dir);
    }
}

fn write_uninstall_entries(install_dir: &Path, size_bytes: u64) -> Result<(), String> {
    let dir_s = install_dir.to_string_lossy().to_string();
    let uninst = install_dir.join("uninstall.exe").to_string_lossy().to_string();
    reg_set_str(HKEY_LOCAL_MACHINE, UNINST_KEY, "DisplayName", APP_NAME)?;
    reg_set_str(HKEY_LOCAL_MACHINE, UNINST_KEY, "DisplayVersion", APP_VERSION)?;
    reg_set_str(HKEY_LOCAL_MACHINE, UNINST_KEY, "Publisher", "BunnyZip")?;
    reg_set_str(HKEY_LOCAL_MACHINE, UNINST_KEY, "DisplayIcon", &format!(r"{}\icon.ico", dir_s))?;
    reg_set_str(HKEY_LOCAL_MACHINE, UNINST_KEY, "InstallLocation", &dir_s)?;
    reg_set_str(HKEY_LOCAL_MACHINE, UNINST_KEY, "UninstallString", &format!(r#""{uninst}""#))?;
    reg_set_str(HKEY_LOCAL_MACHINE, UNINST_KEY, "QuietUninstallString", &format!(r#""{uninst}" /S"#))?;
    reg_set_dword(UNINST_KEY, "NoModify", 1)?;
    reg_set_dword(UNINST_KEY, "NoRepair", 1)?;
    reg_set_dword(UNINST_KEY, "EstimatedSize", (size_bytes / 1024).min(u32::MAX as u64) as u32)?;
    Ok(())
}

pub struct DevModeRestore {
    orig: Option<u32>,
    touched: bool,
}

pub fn temp_enable_dev_mode() -> DevModeRestore {
    let orig = reg_get_dword(DEV_KEY, DEV_VALUE);
    let mut touched = false;
    if orig != Some(1) {
        if reg_set_dword(DEV_KEY, DEV_VALUE, 1).is_ok() {
            touched = true;
        }
    }
    DevModeRestore { orig, touched }
}

pub fn restore_dev_mode(r: &DevModeRestore) {
    if !r.touched {
        return;
    }
    match r.orig {
        Some(v) => {
            let _ = reg_set_dword(DEV_KEY, DEV_VALUE, v);
        }
        None => reg_delete_value(DEV_KEY, DEV_VALUE),
    }
}

pub struct InstallReport {
    pub menu_warning: Option<String>,
}

pub fn run_install(
    install_dir: &Path,
    test_mode: bool,
    silent: bool,
    auto_update: bool,
    cancel: &Arc<AtomicBool>,
    progress: impl Fn(u32, &str),
) -> Result<InstallReport, String> {
    if !test_mode {
        taskkill_bunnyzip();
    }
    fs::create_dir_all(install_dir).map_err(|e| format!("无法创建安装目录：{e}"))?;

    // Phase 1: extract files -> 0..78%
    let total = crate::payload::total_payload_bytes();
    let res = crate::payload::extract_payload(install_dir, total, cancel, |f, name| {
        let pct = (f * 78.0).round() as u32;
        progress(pct.min(78), &format!("正在写入 {}…", short_display_name(name)));
    });
    let ext = match res {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {
            return Err("__cancelled__".to_string());
        }
        Err(e) => return Err(format!("解压文件失败：{e}")),
    };

    if cancel.load(Ordering::Relaxed) {
        return Err("__cancelled__".to_string());
    }

    // uninstall.exe = copy of this installer executable
    let self_exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let uninst_path = install_dir.join("uninstall.exe");
    progress(80, "正在生成卸载程序…");
    crate::payload::prep_overwrite(&uninst_path);
    if self_exe != uninst_path {
        fs::copy(&self_exe, &uninst_path).map_err(|e| format!("无法写入卸载程序：{e}"))?;
    }

    let mut menu_warning: Option<String> = None;
    if !test_mode {
        progress(83, "正在创建快捷方式…");
        if let Err(e) = create_all_shortcuts(install_dir) {
            // non-fatal, note it
            menu_warning = Some(format!("部分快捷方式未能创建：{e}"));
        }

        progress(87, "正在写入卸载信息…");
        if let Err(e) = write_uninstall_entries(install_dir, ext.written_bytes + 3 * 1024 * 1024) {
            return Err(format!("写入注册表失败（请确认以管理员权限运行）：{e}"));
        }

        progress(90, "正在注册右键菜单…");
        let guard = temp_enable_dev_mode();
        let exe_path = install_dir.join(APP_EXE);
        if exe_path.exists() {
            let exe_str = exe_path.to_string_lossy().to_string();
            let (code, out) = run_hidden(&PathBuf::from(&exe_str), &["--register-menu"]);
            if code != 0 {
                menu_warning = Some(if out.is_empty() {
                    "右键菜单集成未完成，可在 BunnyZip「设置 → 集成到右键菜单」中重试。".to_string()
                } else {
                    format!("右键菜单集成未完成（{out}），可在 BunnyZip 设置中重试。")
                });
            }
            if silent {
                progress(95, "正在设置文件关联…");
                let _ = run_hidden(&PathBuf::from(&exe_str), &["--register-assoc"]);
            }
        }
        restore_dev_mode(&guard);
    }

    if auto_update {
        let exe_path = install_dir.join(APP_EXE);
        // Use explorer.exe so the relaunched app runs as standard user (matches NSIS)
        let _ = Command::new("explorer.exe")
            .arg(&exe_path)
            .creation_flags(DETACHED_PROCESS)
            .spawn();
    }

    progress(100, "安装完成");
    Ok(InstallReport { menu_warning })
}

fn short_display_name(name: &str) -> String {
    name.rsplit('/').next().unwrap_or(name).to_string()
}

fn create_all_shortcuts(install_dir: &Path) -> Result<(), String> {
    let exe = install_dir.join(APP_EXE);
    let icon = install_dir.join("icon.ico");
    let mut errs = Vec::new();
    if let Some(desktop) = known_folder(&FOLDERID_Desktop) {
        if let Err(e) = create_shortcut(&desktop.join("BunnyZip.lnk"), &exe, Some(&icon)) {
            errs.push(e);
        }
    }
    if let Some(programs) = known_folder(&FOLDERID_Programs) {
        let sm = programs.join("BunnyZip");
        let _ = fs::create_dir_all(&sm);
        if let Err(e) = create_shortcut(&sm.join("BunnyZip.lnk"), &exe, Some(&icon)) {
            errs.push(e);
        }
        if let Err(e) = create_shortcut(
            &sm.join("卸载 BunnyZip.lnk"),
            &install_dir.join("uninstall.exe"),
            None,
        ) {
            errs.push(e);
        }
    }
    if errs.is_empty() {
        Ok(())
    } else {
        Err(errs.join("; "))
    }
}

fn remove_dir_contents(dir: &Path, exclude_file: Option<&Path>) -> Result<(), String> {
    let ex_canon = exclude_file.and_then(|p| p.canonicalize().ok());
    if !dir.exists() {
        return Ok(());
    }
    let entries = fs::read_dir(dir).map_err(|e| format!("读取目录失败：{e}"))?;
    for entry in entries.flatten() {
        let p = entry.path();
        if let (Some(ex), Ok(c)) = (&ex_canon, p.canonicalize()) {
            if ex.as_path() == c.as_path() {
                continue;
            }
        }
        let ft = match entry.file_type() {
            Ok(t) => t,
            Err(_) => continue,
        };
        if ft.is_dir() && !ft.is_symlink() {
            let _ = remove_dir_contents(&p, exclude_file);
            let _ = fs::remove_dir(&p);
        } else {
            if let Ok(md) = fs::metadata(&p) {
                let mut perm = md.permissions();
                if perm.readonly() {
                    perm.set_readonly(false);
                    let _ = fs::set_permissions(&p, perm);
                }
            }
            let _ = fs::remove_file(&p);
        }
    }
    Ok(())
}

pub fn run_uninstall(
    install_dir: &Path,
    test_mode: bool,
    progress: impl Fn(u32, &str),
) -> Result<(), String> {
    progress(5, "正在关闭正在运行的程序…");
    if !test_mode {
        taskkill_bunnyzip();
        std::thread::sleep(std::time::Duration::from_millis(300));
    }

    let exe = install_dir.join(APP_EXE);
    if exe.exists() && !test_mode {
        progress(15, "正在移除文件关联…");
        let _ = run_hidden(&exe, &["--unregister-assoc"]);
        progress(28, "正在移除右键菜单…");
        let _ = run_hidden(&exe, &["--unregister-menu"]);
    }

    progress(42, "正在清理快捷方式与注册表…");
    if !test_mode {
        remove_shortcuts();
        unsafe {
            let k = wide(UNINST_KEY);
            let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE, PCWSTR(k.as_ptr()));
        }
    }

    progress(55, "正在清理右键菜单组件…");
    let ctx_dll = install_dir.join("bunnyzip_ctx.dll");
    if ctx_dll.exists() {
        let old_dll = install_dir.join("bunnyzip_ctx.old.dll");
        let _ = fs::remove_file(&old_dll);
        let _ = fs::rename(&ctx_dll, &old_dll);
    }
    for leftover in ["bunnyzip_ctx.old.dll", "BunnyZip.exe.old", "7z.dll.old", "WebView2Loader.dll.old"] {
        let _ = fs::remove_file(install_dir.join(leftover));
    }

    progress(78, "正在删除程序文件…");
    let self_exe = std::env::current_exe().ok();
    let exclude = if self_exe.as_ref().map(|p| p.starts_with(install_dir)).unwrap_or(false) {
        self_exe.as_deref()
    } else {
        None
    };
    remove_dir_contents(install_dir, exclude)?;

    if exclude.is_some() {
        // Schedule deletion of uninstall.exe + remaining dir after this process exits.
        let dir_str = install_dir.to_string_lossy().replace('/', "\\");
        let script = format!("ping 127.0.0.1 -n 3 >nul & rd /s /q \"{}\"", dir_str);
        let _ = Command::new("cmd.exe")
            .args(["/C", &script])
            .current_dir(std::env::temp_dir())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS)
            .spawn();
    } else {
        let _ = fs::remove_dir(install_dir);
    }

    progress(100, "卸载完成");
    Ok(())
}

/// Native folder picker dialog (IFileOpenDialog, modern Vista+ UI, owned by installer window).
pub fn pick_folder(parent_hwnd: HWND, initial: &str) -> Option<String> {
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let init_ok = hr.0 >= 0;
        let res = (|| -> Option<String> {
            let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
            let opts = dlg.GetOptions().ok()?;
            dlg.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
            dlg.SetTitle(&windows::core::HSTRING::from("选择安装目录")).ok()?;
            if dlg.Show(Some(parent_hwnd)).is_err() {
                return None;
            }
            let item = dlg.GetResult().ok()?;
            let name: PWSTR = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
            if name.0.is_null() {
                return None;
            }
            let mut len = 0;
            while *name.0.add(len) != 0 {
                len += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(name.0, len));
            CoTaskMemFree(Some(name.0 as *const _));
            let _ = initial;
            Some(s)
        })();
        if init_ok {
            CoUninitialize();
        }
        res
    }
}

/// Launch WebView2 bootstrapper embedded inside this installer; silent first, returns true if Runtime appears.
pub fn install_webview2_runtime() -> bool {
    let tmp = std::env::temp_dir().join(format!("BunnyZipWebView2Setup_{}.exe", std::process::id()));
    if fs::write(&tmp, include_bytes!("../vendor/MicrosoftEdgeWebview2Setup.exe")).is_err() {
        return false;
    }
    // Already running elevated when manifest is requireAdministrator; try silent install.
    let silent_exe = tmp.clone();
    std::thread::spawn(move || {
        let _ = Command::new(&silent_exe)
            .args(["/silent", "/install"])
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    });

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    while std::time::Instant::now() < deadline {
        if webview2_runtime_installed() {
            let _ = fs::remove_file(&tmp);
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(1000));
    }
    false
}

pub fn pid() -> u32 {
    unsafe { GetCurrentProcessId() }
}

pub fn _unused_handle_helper(h: HANDLE) -> HANDLE {
    let _ = ptr::null::<u8>();
    h
}
