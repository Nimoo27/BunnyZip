//! 结构化界面错误（BZERR）与相关系统探测：
//! - 压缩包/解压/测试结果统一序列化为 `BZERR:{json}` 字符串，前端按 `kind` 渲染对应错误卡片；
//! - 解压前预检（目标位置可用性 / 写入权限 / FAT32 单文件 4GB 上限 / 峰值空间）；
//! - 被占用文件的占用程序查询（Windows Restart Manager）；
//! - 缺分卷诊断（按分卷命名规律找缺口）。

use serde_json::{json, Value};
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// 前缀：前端用 `startsWith('BZERR:')` 识别结构化错误
pub const PREFIX: &str = "BZERR:";

/// 把 JSON 包装成 `BZERR:` 字符串；保证带一个 `msg` 纯文本兜底（兼容旧代码里的 `includes('已取消')` 等判断）
pub fn bz(mut v: Value) -> String {
    if let Some(o) = v.as_object_mut() {
        if !o.contains_key("msg") {
            let msg = o
                .get("kind")
                .and_then(|k| k.as_str())
                .unwrap_or("error")
                .to_string();
            o.insert("msg".into(), Value::String(msg));
        }
    }
    format!("{}{}", PREFIX, v)
}

pub fn parse_bz(s: &str) -> Option<Value> {
    let t = s.strip_prefix(PREFIX)?;
    serde_json::from_str::<Value>(t).ok()
}

/* ---------------- Win32 ---------------- */

#[cfg(windows)]
mod win {
    use super::*;

    #[link(name = "kernel32")]
    extern "system" {
        pub fn GetDiskFreeSpaceExW(
            dir: *const u16,
            free_to_caller: *mut u64,
            total: *mut u64,
            total_free: *mut u64,
        ) -> i32;
        pub fn GetVolumePathNameW(path: *const u16, out: *mut u16, len: u32) -> i32;
        pub fn GetVolumeInformationW(
            root: *const u16,
            vol_name: *mut u16,
            vol_size: u32,
            serial: *mut u32,
            max_comp: *mut u32,
            flags: *mut u32,
            fs_name: *mut u16,
            fs_size: u32,
        ) -> i32;
        pub fn MoveFileExW(existing: *const u16, new: *const u16, flags: u32) -> i32;
    }

    #[repr(C)]
    struct FILETIME {
        lo: u32,
        hi: u32,
    }
    #[repr(C)]
    struct RM_UNIQUE_PROCESS {
        pid: u32,
        start: FILETIME,
    }
    #[repr(C)]
    struct RM_PROCESS_INFO {
        process: RM_UNIQUE_PROCESS,
        app_name: [u16; 256],
        service_name: [u16; 64],
        app_type: u32,
        app_status: u32,
        ts_session: u32,
        restartable: i32,
    }

    // Restart Manager 通过 rstrtmgr.dll 动态加载（mingw 工具链默认没有 rstrtmgr 导入库）
    type RmStartSessionFn = unsafe extern "system" fn(*mut u32, u32, *mut u16) -> u32;
    type RmRegisterResourcesFn = unsafe extern "system" fn(
        u32,
        u32,
        *const *const u16,
        u32,
        *const c_void,
        u32,
        *const *const u16,
    ) -> u32;
    type RmGetListFn =
        unsafe extern "system" fn(u32, *mut u32, *mut u32, *mut RM_PROCESS_INFO, *mut u32) -> u32;
    type RmEndSessionFn = unsafe extern "system" fn(u32) -> u32;

    struct RmApi {
        start: RmStartSessionFn,
        register: RmRegisterResourcesFn,
        getlist: RmGetListFn,
        end: RmEndSessionFn,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn LoadLibraryW(name: *const u16) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    }

    fn rm_api() -> Option<&'static RmApi> {
        static API: std::sync::OnceLock<Option<RmApi>> = std::sync::OnceLock::new();
        API.get_or_init(|| unsafe {
            let h = LoadLibraryW(wide("rstrtmgr.dll").as_ptr());
            if h.is_null() {
                return None;
            }
            let sym = |name: &str| -> *mut c_void {
                let mut c = name.as_bytes().to_vec();
                c.push(0);
                GetProcAddress(h, c.as_ptr())
            };
            let start = sym("RmStartSession");
            let register = sym("RmRegisterResources");
            let getlist = sym("RmGetList");
            let end = sym("RmEndSession");
            if start.is_null() || register.is_null() || getlist.is_null() || end.is_null() {
                return None;
            }
            Some(RmApi {
                start: std::mem::transmute::<*mut c_void, RmStartSessionFn>(start),
                register: std::mem::transmute::<*mut c_void, RmRegisterResourcesFn>(register),
                getlist: std::mem::transmute::<*mut c_void, RmGetListFn>(getlist),
                end: std::mem::transmute::<*mut c_void, RmEndSessionFn>(end),
            })
        })
        .as_ref()
    }

    pub fn wide(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    /// 查询占用指定文件的进程显示名（Restart Manager）。查不到返回 None。
    pub fn lock_owner(path: &Path) -> Option<String> {
        let api = rm_api()?;
        let w = wide(&path.to_string_lossy());
        unsafe {
            let mut session: u32 = 0;
            let mut key = [0u16; 64];
            if (api.start)(&mut session, 0, key.as_mut_ptr()) != 0 {
                return None;
            }
            let files = [w.as_ptr()];
            let reg = (api.register)(session, 1, files.as_ptr(), 0, std::ptr::null(), 0, std::ptr::null());
            if reg != 0 {
                (api.end)(session);
                return None;
            }
            let mut needed: u32 = 0;
            let mut count: u32 = 0;
            let mut reasons: u32 = 0;
            let mut rc = (api.getlist)(session, &mut needed, &mut count, std::ptr::null_mut(), &mut reasons);
            let mut infos: Vec<RM_PROCESS_INFO> = Vec::new();
            if rc == 234 && needed > 0 {
                // ERROR_MORE_DATA
                let mut buf: Vec<std::mem::MaybeUninit<RM_PROCESS_INFO>> =
                    Vec::with_capacity(needed as usize);
                for _ in 0..needed {
                    buf.push(std::mem::MaybeUninit::zeroed());
                }
                count = needed;
                rc = (api.getlist)(
                    session,
                    &mut needed,
                    &mut count,
                    buf.as_mut_ptr() as *mut RM_PROCESS_INFO,
                    &mut reasons,
                );
                if rc == 0 {
                    for b in buf.into_iter().take(count as usize) {
                        infos.push(b.assume_init());
                    }
                }
            }
            (api.end)(session);

            let my_pid = std::process::id();
            for p in &infos {
                if p.process.pid == my_pid {
                    continue;
                }
                let app = utf16_to_string(&p.app_name);
                let svc = utf16_to_string(&p.service_name);
                let display = friendly_name(&app).or_else(|| friendly_name(&svc));
                if let Some(d) = display {
                    return Some(d);
                }
            }
            None
        }
    }

    fn utf16_to_string(buf: &[u16]) -> String {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }

    /// 进程可执行名 → 界面显示名（常见程序用产品名，其余退回去掉 .exe 的名字）
    fn friendly_name(raw: &str) -> Option<String> {
        let t = raw.trim();
        if t.is_empty() {
            return None;
        }
        let lower = t.to_ascii_lowercase();
        let base = lower.strip_suffix(".exe").unwrap_or(&lower);
        let mapped = match base {
            "photoshop" => Some("Photoshop"),
            "illustrator" => Some("Illustrator"),
            "acrobat" | "acrord32" => Some("Acrobat"),
            "et" => Some("WPS 表格"),
            "wps" => Some("WPS 文字"),
            "wpp" => Some("WPS 演示"),
            "wpspdf" => Some("WPS PDF"),
            "winword" => Some("Word"),
            "excel" => Some("Excel"),
            "powerpnt" => Some("PowerPoint"),
            "outlook" => Some("Outlook"),
            "foxitpdfreader" | "foxitreader" => Some("Foxit 阅读器"),
            "explorer" => Some("资源管理器"),
            "notepad" => Some("记事本"),
            "code" => Some("VS Code"),
            "7zfm" | "7z" => Some("7-Zip"),
            "winrar" => Some("WinRAR"),
            "everything" => Some("Everything"),
            "thunderbird" => Some("Thunderbird"),
            "wechat" => Some("微信"),
            "qq" => Some("QQ"),
            _ => None,
        };
        Some(mapped.unwrap_or(t).to_string())
    }

    pub fn move_replace(src: &Path, dst: &Path) -> std::io::Result<()> {
        let a = wide(&src.to_string_lossy());
        let b = wide(&dst.to_string_lossy());
        const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
        const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
        let ok = unsafe { MoveFileExW(a.as_ptr(), b.as_ptr(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) };
        if ok != 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }

    pub fn free_space(dir: &Path) -> Option<u64> {
        let w = wide(&dir.to_string_lossy());
        let mut avail: u64 = 0;
        let mut total: u64 = 0;
        let mut total_free: u64 = 0;
        let ok = unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut avail, &mut total, &mut total_free) };
        if ok != 0 {
            Some(avail)
        } else {
            None
        }
    }

    pub fn volume_root(path: &Path) -> Option<PathBuf> {
        let w = wide(&path.to_string_lossy());
        let mut buf = vec![0u16; 520];
        let ok = unsafe { GetVolumePathNameW(w.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
        if ok == 0 {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(PathBuf::from(String::from_utf16_lossy(&buf[..end])))
    }

    pub fn fs_name(path: &Path) -> Option<String> {
        let root = volume_root(path)?;
        let w = wide(&root.to_string_lossy());
        let mut fs_buf = [0u16; 64];
        let ok = unsafe {
            GetVolumeInformationW(
                w.as_ptr(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                fs_buf.as_mut_ptr(),
                fs_buf.len() as u32,
            )
        };
        if ok == 0 {
            return None;
        }
        let end = fs_buf.iter().position(|&c| c == 0).unwrap_or(fs_buf.len());
        Some(String::from_utf16_lossy(&fs_buf[..end]))
    }
}

#[cfg(not(windows))]
mod win {
    use super::*;
    pub fn lock_owner(_path: &Path) -> Option<String> {
        None
    }
    pub fn move_replace(src: &Path, dst: &Path) -> std::io::Result<()> {
        std::fs::rename(src, dst)
    }
    pub fn free_space(_dir: &Path) -> Option<u64> {
        None
    }
    pub fn volume_root(_path: &Path) -> Option<PathBuf> {
        None
    }
    pub fn fs_name(_path: &Path) -> Option<String> {
        None
    }
}

pub use win::{free_space, fs_name, lock_owner, move_replace, volume_root};

/* ---------------- 分类与预检 ---------------- */

/// io 错误 → 失败原因代码（与前端分组文案对应）
pub fn reason_of_io(e: &std::io::Error) -> &'static str {
    match e.raw_os_error() {
        Some(112) | Some(39) => "space", // ERROR_DISK_FULL / ERROR_HANDLE_DISK_FULL
        Some(206) => "toolong",         // ERROR_FILENAME_EXCED_RANGE
        Some(32) | Some(33) => "locked", // ERROR_SHARING_VIOLATION / ERROR_LOCK_VIOLATION
        Some(5) => "perm",              // ERROR_ACCESS_DENIED
        Some(3) | Some(2) => "notfound",
        _ => "other",
    }
}

pub fn is_disk_full(e: &std::io::Error) -> bool {
    matches!(e.raw_os_error(), Some(112) | Some(39))
}

/// 目标文件被替换失败时的分类：已有同名文件且不是只读 → 视为被占用（查占用程序）；
/// 只读 / 权限拒绝 → perm；其余按 io 分类。
pub fn classify_replace_error(dst: &Path, e: &std::io::Error, existed: bool) -> (String, Option<String>, String) {
    let detail = e.to_string();
    let code = e.raw_os_error().unwrap_or(0);
    let readonly = std::fs::metadata(dst).map(|m| m.permissions().readonly()).unwrap_or(false);
    if existed && readonly {
        return ("perm".into(), None, "文件为只读，无法覆盖".into());
    }
    if existed && (code == 5 || code == 32 || code == 33) {
        let owner = lock_owner(dst);
        return ("locked".into(), owner, detail);
    }
    (reason_of_io(e).into(), None, detail)
}

/// 找最深的已存在祖先（目标文件夹可能尚未创建）
pub fn nearest_existing(path: &Path) -> Option<PathBuf> {
    let mut cur = Some(path.to_path_buf());
    while let Some(p) = cur {
        if p.exists() {
            return Some(p);
        }
        cur = p.parent().map(|x| x.to_path_buf());
    }
    None
}

fn access_denied(e: &std::io::Error) -> bool {
    matches!(e.raw_os_error(), Some(5) | Some(32) | Some(33))
}

fn probe_writable(dir: &Path) -> Result<(), std::io::Error> {
    let name = format!(".bunnyzip_write_test_{}", std::process::id());
    let p = dir.join(name);
    match std::fs::OpenOptions::new().write(true).create_new(true).open(&p) {
        Ok(_) => {
            let _ = std::fs::remove_file(&p);
            Ok(())
        }
        Err(e) => Err(e),
    }
}

/// 解压前预检。`files` 为将要写出的文件（目标相对路径, 大小）。
/// 返回 `{ok:true}` 或 `{ok:false, kind:"nodest"|"noperm"|"fat32"|"space", ...}`。
pub fn preflight(dest: &str, files: &[(String, u64)]) -> Value {
    let dest_path = PathBuf::from(dest);
    // 1) 目标位置可用：找到已存在的祖先目录；一个都不存在（盘符断开）或目标是文件 → nodest
    let anchor = match nearest_existing(&dest_path) {
        Some(a) if a.is_dir() => a,
        _ => {
            return json!({
                "ok": false,
                "kind": "nodest",
                "dest": dest,
                "msg": "目标位置不可用",
            })
        }
    };
    // 2) 写入权限：在（将创建的）目标目录或最近祖先里试建临时文件
    let probe_dir = if dest_path.exists() { dest_path.clone() } else { anchor.clone() };
    if let Err(e) = probe_writable(&probe_dir) {
        if access_denied(&e) {
            return json!({
                "ok": false,
                "kind": "noperm",
                "dest": dest,
                "msg": "没有写入权限",
            });
        }
        if is_disk_full(&e) {
            let free = free_space(&probe_dir).unwrap_or(0);
            let need: u64 = files.iter().map(|f| f.1).sum();
            return json!({
                "ok": false,
                "kind": "space",
                "dest": dest,
                "need": need,
                "free": free,
                "lack": need.saturating_sub(free),
                "msg": "磁盘空间不足",
            });
        }
    }
    // 3) FAT32 单文件 4GB 上限
    if let Some(fs) = fs_name(&probe_dir) {
        if fs.eq_ignore_ascii_case("FAT32") {
            const LIMIT: u64 = 4 * 1024 * 1024 * 1024 - 1;
            let big: Vec<Value> = files
                .iter()
                .filter(|f| f.1 > LIMIT)
                .take(200)
                .map(|(name, size)| json!({ "name": base_name(name), "size": size }))
                .collect();
            if !big.is_empty() {
                return json!({
                    "ok": false,
                    "kind": "fat32",
                    "dest": dest,
                    "files": big,
                    "msg": "文件超过目标磁盘的大小上限",
                });
            }
        }
    }
    // 4) 空间：峰值 = 新文件总大小 + 将被覆盖的同名旧文件大小（先写临时文件，替换前新旧同时存在）
    let mut need: u64 = 0;
    let mut old_total: u64 = 0;
    for (rel, size) in files {
        need = need.saturating_add(*size);
        let existing = dest_path.join(rel);
        if let Ok(md) = std::fs::metadata(&existing) {
            if md.is_file() {
                old_total = old_total.saturating_add(md.len());
            }
        }
    }
    let peak = need.saturating_add(old_total);
    if let Some(free) = free_space(&probe_dir) {
        if peak > free {
            return json!({
                "ok": false,
                "kind": "space",
                "dest": dest,
                "need": peak,
                "free": free,
                "lack": peak - free,
                "msg": "磁盘空间不足",
            });
        }
    }
    json!({ "ok": true })
}

fn base_name(rel: &str) -> String {
    rel.replace('\\', "/").rsplit('/').next().unwrap_or(rel).to_string()
}

/* ---------------- 缺分卷诊断 ---------------- */

fn scan_numbers(dir: &Path, prefix: &str, suffix: &str, digits: usize) -> Vec<u32> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else { return out };
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().to_string();
        let lower = name.to_ascii_lowercase();
        let pre = prefix.to_ascii_lowercase();
        let suf = suffix.to_ascii_lowercase();
        if lower.len() < pre.len() + suf.len() + digits {
            continue;
        }
        if !lower.starts_with(&pre) || !lower.ends_with(&suf) {
            continue;
        }
        let mid = &name[pre.len()..name.len() - suf.len()];
        if mid.len() == digits && mid.chars().all(|c| c.is_ascii_digit()) {
            if let Ok(n) = mid.parse::<u32>() {
                out.push(n);
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

fn first_gap(existing: &[u32]) -> Option<u32> {
    if existing.is_empty() {
        return Some(1);
    }
    let max = *existing.last().unwrap();
    for n in 1..=max {
        if !existing.contains(&n) {
            return Some(n);
        }
    }
    None
}

/// 诊断打开失败：若命中分卷命名规律且存在编号缺口，返回 `{missing, path}`。
pub fn find_missing_volume(opened: &Path) -> Option<(String, String)> {
    let path_s = opened.to_string_lossy().to_string();
    let name = opened.file_name()?.to_string_lossy().to_string();
    let dir = opened.parent()?.to_path_buf();
    let lower = name.to_ascii_lowercase();

    // 1) name.partN.rar（RAR 新分卷）
    if lower.ends_with(".rar") {
        if let Some(pos) = lower.rfind(".part") {
            let mid = &name[pos + 5..name.len() - 4];
            if !mid.is_empty() && mid.chars().all(|c| c.is_ascii_digit()) {
                let prefix = &name[..pos + 5];
                let nums = scan_numbers(&dir, prefix, ".rar", mid.len());
                if let Some(g) = first_gap(&nums) {
                    return Some((format!("{}{:0width$}.rar", prefix, g, width = mid.len()), path_s));
                }
                return None;
            }
        }
    }
    // 2) name.001 / name.7z.001（7z / zip 分卷）等三位编号
    if lower.len() > 3 {
        let (stem, ext) = name.split_at(name.len() - 3);
        if ext.chars().all(|c| c.is_ascii_digit()) {
            let nums = scan_numbers(&dir, stem, "", 3);
            if let Some(g) = first_gap(&nums) {
                // 打开的是 .002 而缺 .001、或中间缺号，都归为缺少该分卷
                return Some((format!("{}{:03}", stem, g), path_s));
            }
        }
    }
    // 3) name.r00 / name.r01 …（RAR 老分卷）：主卷 name.rar 缺失
    let mut chars: Vec<char> = name.chars().collect();
    if chars.len() >= 4 {
        let n = chars.len();
        if (chars[n - 4] == '.' || chars[n - 4] == '.') && chars[n - 3].eq_ignore_ascii_case(&'r') {
            let tail: String = chars[n - 2..].iter().collect();
            if tail.chars().all(|c| c.is_ascii_digit()) {
                let main = format!("{}.rar", chars[..n - 4].iter().collect::<String>());
                if !dir.join(&main).exists() {
                    return Some((main, path_s));
                }
            }
        }
    }
    None
}

/// 打开失败诊断：缺分卷 → `missing_volume`，否则 `openfail`
pub fn diagnose_open_error(opened: &Path) -> Value {
    if let Some((missing, path)) = find_missing_volume(opened) {
        return json!({
            "kind": "missing_volume",
            "path": path,
            "missing": missing,
            "msg": format!("缺少分卷 {}", missing),
        });
    }
    let name = opened
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| opened.to_string_lossy().to_string());
    json!({
        "kind": "openfail",
        "path": opened.to_string_lossy().to_string(),
        "name": name,
        "msg": "压缩包无法打开",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bz_roundtrip_and_msg() {
        let s = bz(json!({ "kind": "cancel", "msg": "已取消解压" }));
        assert!(s.starts_with(PREFIX));
        assert!(s.contains("已取消"));
        let v = parse_bz(&s).unwrap();
        assert_eq!(v["kind"], "cancel");
        let s2 = bz(json!({ "kind": "space" }));
        assert_eq!(parse_bz(&s2).unwrap()["msg"], "space");
    }

    #[test]
    fn preflight_missing_dest() {
        let v = preflight("Z:\\definitely_missing_dir_xyz\\", &[("a.txt".into(), 10)]);
        if !Path::new("Z:\\").exists() {
            assert_eq!(v["ok"], false);
            assert_eq!(v["kind"], "nodest");
        }
    }

    #[test]
    fn preflight_ok_and_space() {
        let dir = std::env::temp_dir().join(format!("bz_preflight_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let v = preflight(&dir.to_string_lossy(), &[("a.txt".into(), 10)]);
        assert_eq!(v["ok"], true, "{}", v);
        // 需求超过可用空间 → space
        let huge = free_space(&dir).unwrap_or(u64::MAX / 2).saturating_add(1024 * 1024);
        let v2 = preflight(&dir.to_string_lossy(), &[("big.bin".into(), huge)]);
        assert_eq!(v2["ok"], false);
        assert_eq!(v2["kind"], "space");
        assert!(v2["lack"].as_u64().unwrap() > 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn gap_detection() {
        let dir = std::env::temp_dir().join(format!("bz_vols_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for n in [1u32, 3] {
            std::fs::write(dir.join(format!("素材.part{}.rar", n)), b"x").unwrap();
        }
        let (missing, _p) = find_missing_volume(&dir.join("素材.part1.rar")).unwrap();
        assert_eq!(missing, "素材.part2.rar");
        for n in [1u32, 2, 4] {
            std::fs::write(dir.join(format!("备份.7z.{:03}", n)), b"x").unwrap();
        }
        let (m2, _) = find_missing_volume(&dir.join("备份.7z.001")).unwrap();
        assert_eq!(m2, "备份.7z.003");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
