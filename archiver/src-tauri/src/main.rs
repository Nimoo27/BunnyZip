#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod assoc;
mod ctxmenu;
mod native_drop;
mod history;
mod pwmgr;
mod scan;
mod sevenz;
mod sysicons;
mod update;

use serde::Serialize;
use sevenz::{Archive, ArchiveInfo, CompressStats, TestStats};
use std::collections::HashMap;
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, State};

/// 缩略图专用：缓存最近一次为生成缩略图而打开的压缩包（键：路径 + 密码），
/// 同一目录批量请求缩略图时不必每次都重新 open 整个压缩包
type ThumbArchCache = Arc<Mutex<Option<(PathBuf, Option<String>, Archive)>>>;

struct AppState {
    archive: Mutex<Option<Archive>>,
    thumb_arch: ThumbArchCache,
    open_arch: ThumbArchCache,
    bg_open_arch: ThumbArchCache,
    open_bg_cancel: Mutex<Option<Arc<AtomicBool>>>,
    cancel: Mutex<Option<Arc<AtomicBool>>>,
    launch: Mutex<Option<LaunchAction>>,
    progress_init: Mutex<Option<serde_json::Value>>,
    progress_result: Mutex<Option<serde_json::Value>>,
    /// 本次进度流程是否从隐藏状态启动（右键快速压缩 / 解压）：结束后关闭小窗应直接退出，不再弹主窗口
    progress_from_hidden: Mutex<bool>,
    /// 启动时是否为 CLI 隐藏流程；一旦主窗口因交互需要被显式展示（前置失败/取消）就置 false
    cli_hidden_origin: Mutex<bool>,
    /// 是否为多开时的首个（主）实例：只有主实例启动后自动提示更新，其它实例静默跳过
    primary_instance: bool,
}

fn parse_conflict(s: Option<&str>) -> sevenz::Conflict {
    match s {
        Some("rename") => sevenz::Conflict::Rename,
        Some("skip") => sevenz::Conflict::Skip,
        _ => sevenz::Conflict::Overwrite,
    }
}

#[derive(Serialize, Clone)]
struct LaunchAction {
    action: String,
    paths: Vec<String>,
}

#[derive(Serialize, Clone)]
struct ProgressPayload {
    done: u64,
    total: u64,
    current: Option<String>,
    force: bool,
}

#[derive(Serialize, Clone)]
struct CompressPayload {
    done: u64,
    total: u64,
    current: Option<String>,
    out: u64,
    force: bool,
    /// 可选的整体进度百分比（加密时把「读取原文件 + 重新压缩」两阶段合成一条 0–100%）
    #[serde(skip_serializing_if = "Option::is_none")]
    pct: Option<f64>,
    /// 可选阶段编号（加密：1=读取原文件，2=重新压缩并加密）
    #[serde(skip_serializing_if = "Option::is_none")]
    phase: Option<u8>,
}

#[link(name = "shell32")]
extern "system" {
    fn ShellExecuteW(
        hwnd: usize,
        op: *const u16,
        file: *const u16,
        params: *const u16,
        dir: *const u16,
        show: i32,
    ) -> usize;
    fn SHFileOperationW(op: *mut ShFileOpStructW) -> i32;
}

#[repr(C)]
struct ShFileOpStructW {
    hwnd: *mut c_void,
    w_func: u32,
    p_from: *const u16,
    p_to: *mut u16,
    f_flags: u16,
    f_any_operations_aborted: i32,
    h_name_mappings: *mut c_void,
    lpsz_progress_title: *const u16,
}

/// 把文件移到回收站（可撤销），而不是永久删除
fn recycle_path(path: &Path) -> Result<(), String> {
    let mut from: Vec<u16> = path.as_os_str().encode_wide().collect();
    from.push(0);
    from.push(0);
    let mut op = ShFileOpStructW {
        hwnd: std::ptr::null_mut(),
        w_func: 3, // FO_DELETE
        p_from: from.as_ptr(),
        p_to: std::ptr::null_mut(),
        // FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI
        f_flags: 0x40 | 0x10 | 0x4 | 0x400,
        f_any_operations_aborted: 0,
        h_name_mappings: std::ptr::null_mut(),
        lpsz_progress_title: std::ptr::null(),
    };
    let rc = unsafe { SHFileOperationW(&mut op) };
    if op.f_any_operations_aborted != 0 {
        return Err("已取消删除".into());
    }
    if rc != 0 {
        return Err(format!("移入回收站失败（错误码 {}）", rc));
    }
    Ok(())
}

fn norm_path_key(p: &Path) -> String {
    p.to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}

fn same_path(a: &Path, b: &Path) -> bool {
    norm_path_key(a) == norm_path_key(b)
}

fn archive_tmp_path(archive_path: &Path, suffix: &str) -> PathBuf {
    let name = archive_path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "archive".into());
    archive_path.with_file_name(format!("{}.{}", name, suffix))
}

fn reject_split_archive(arch: &Archive) -> Result<(), String> {
    if arch.volume_count > 0 {
        Err("分卷压缩包仅支持查看和解压，暂不支持修改内容（可解压后再重新压缩）".into())
    } else {
        Ok(())
    }
}

fn restore_archive(state: &State<AppState>, archive_path: &Path, pw: Option<&str>) {
    if let Ok(a) = sevenz::open_with_password(archive_path, pw) {
        *state.archive.lock().unwrap() = Some(a);
    }
}

/// 把临时输出替换回原压缩包，重新打开并更新内存状态
fn finish_archive_update(
    state: &State<AppState>,
    archive_path: &Path,
    tmp: &Path,
    pw: Option<&str>,
) -> Result<ArchiveInfo, String> {
    if std::fs::rename(tmp, archive_path).is_err() {
        std::fs::copy(tmp, archive_path).map_err(|e| {
            let _ = std::fs::remove_file(tmp);
            format!("无法替换压缩包：{}", e)
        })?;
        let _ = std::fs::remove_file(tmp);
    }
    let reopened = sevenz::open_with_password(archive_path, pw)?;
    let info = reopened.info();
    *state.archive.lock().unwrap() = Some(reopened);
    Ok(info)
}

/// 打开另一个压缩包（用于跨压缩包粘贴）：先试无密码，再试密码管理器里同名的密码
fn open_source_with_saved(path: &Path) -> Result<Archive, String> {
    let mut candidates: Vec<String> = Vec::new();
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    for x in pwmgr::list() {
        if x.title.to_lowercase() == name {
            candidates.push(x.password);
        }
    }
    let mut last_err = String::new();
    match sevenz::open_with_password(path, None) {
        Ok(a) => return Ok(a),
        Err(e) => last_err = e,
    }
    for pw in candidates {
        match sevenz::open_with_password(path, Some(&pw)) {
            Ok(a) => return Ok(a),
            Err(e) => last_err = e,
        }
    }
    if last_err.is_empty() {
        Err("无法打开源压缩包".into())
    } else {
        Err(format!("无法打开源压缩包（如已加密，请先打开一次并输入密码）：{}", last_err))
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn fontview_open(path: &str) -> Result<(), String> {
    let root = std::env::var_os("SystemRoot").ok_or_else(|| "缺少 SystemRoot".to_string())?;
    let exe = PathBuf::from(root).join("System32").join("fontview.exe");
    if !exe.exists() {
        return Err("系统没有 fontview.exe".into());
    }
    let exe_w = wide(&exe.to_string_lossy());
    let param = wide(&format!("\"{}\"", path));
    let r = unsafe {
        ShellExecuteW(
            0,
            std::ptr::null(),
            exe_w.as_ptr(),
            param.as_ptr(),
            std::ptr::null(),
            1,
        )
    };
    if r > 32 { Ok(()) } else { Err(format!("fontview 错误 {}", r)) }
}

fn shell_open(path: &str) -> Result<(), String> {
    let lower = path.to_ascii_lowercase();
    // .ttf/.otf 在注册表里通常只有 preview 动词，没有 open，ShellExecute("open") 会报错误 31
    if [".ttf", ".otf", ".ttc", ".fon", ".fnt"].iter().any(|e| lower.ends_with(e)) {
        if fontview_open(path).is_ok() {
            return Ok(());
        }
    }
    let f = wide(path);
    let op = wide("open");
    let r = unsafe {
        ShellExecuteW(0, op.as_ptr(), f.as_ptr(), std::ptr::null(), std::ptr::null(), 1)
    };
    if r > 32 {
        return Ok(());
    }
    let r2 = unsafe {
        ShellExecuteW(0, std::ptr::null(), f.as_ptr(), std::ptr::null(), std::ptr::null(), 1)
    };
    if r2 > 32 {
        return Ok(());
    }
    Err(format!("无法用默认程序打开该文件（错误 {}）", r2))
}

fn is_image_name(name: &str) -> bool {
    const EXTS: &[&str] = &[
        "jpg", "jpeg", "jfif", "png", "gif", "bmp", "webp", "tif", "tiff", "avif", "heic", "heif",
        "ico",
    ];
    match name.rfind('.') {
        Some(i) => EXTS.contains(&name[i + 1..].to_ascii_lowercase().as_str()),
        None => false,
    }
}

fn fnv1a(s: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in s.as_bytes() {
        h ^= *b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

#[tauri::command]
fn open_archive(
    state: State<AppState>,
    path: String,
    password: Option<String>,
) -> Result<ArchiveInfo, String> {
    let archive = sevenz::open_with_password(&PathBuf::from(&path), password.as_deref())?;
    let info = archive.info();
    *state.archive.lock().unwrap() = Some(archive);
    history::add_recent(&path);
    Ok(info)
}

#[tauri::command]
async fn extract_all(
    app: AppHandle,
    state: State<'_, AppState>,
    dest: String,
    password: Option<String>,
    conflict: Option<String>,
) -> Result<(), String> {
    let mut guard = state.archive.lock().unwrap();
    let archive = guard.as_mut().ok_or_else(|| "没有打开的压缩包".to_string())?;
    if password.is_some() {
        archive.set_password(password);
    }

    let cancel = Arc::new(AtomicBool::new(false));
    *state.cancel.lock().unwrap() = Some(cancel.clone());

    let app2 = app.clone();
    let conflict = parse_conflict(conflict.as_deref());
    let res = archive.extract_all(&PathBuf::from(&dest), cancel, conflict, move |done, total, cur, force| {
        let _ = app2.emit(
            "extract-progress",
            ProgressPayload {
                done,
                total,
                current: cur.map(|s| s.to_string()),
                force,
            },
        );
    });

    *state.cancel.lock().unwrap() = None;
    res.map(|_| ())
}

/// 解压选中的条目（保留压缩包内目录结构；选中文件夹时连同其下所有文件）
#[tauri::command]
async fn extract_selected(
    app: AppHandle,
    state: State<'_, AppState>,
    dest: String,
    paths: Vec<String>,
    password: Option<String>,
    conflict: Option<String>,
) -> Result<(), String> {
    let mut guard = state.archive.lock().unwrap();
    let archive = guard.as_mut().ok_or_else(|| "没有打开的压缩包".to_string())?;
    if password.is_some() {
        archive.set_password(password);
    }
    let picked: Vec<String> = paths
        .iter()
        .map(|p| p.trim_matches('/').to_string())
        .filter(|p| !p.is_empty())
        .collect();
    let indices: Vec<u32> = archive
        .entries
        .iter()
        .filter(|e| !e.is_dir)
        .filter(|e| {
            picked
                .iter()
                .any(|p| e.path == *p || e.path.starts_with(&format!("{}/", p)))
        })
        .map(|e| e.index)
        .collect();
    if indices.is_empty() {
        return Err("没有可解压的文件".to_string());
    }
    let cancel = Arc::new(AtomicBool::new(false));
    *state.cancel.lock().unwrap() = Some(cancel.clone());
    let app2 = app.clone();
    let conflict = parse_conflict(conflict.as_deref());
    let res = archive.extract_selected(
        &indices,
        &PathBuf::from(&dest),
        cancel,
        conflict,
        move |done, total, cur, force| {
            let _ = app2.emit(
                "extract-progress",
                ProgressPayload {
                    done,
                    total,
                    current: cur.map(|s| s.to_string()),
                    force,
                },
            );
        },
    );
    *state.cancel.lock().unwrap() = None;
    res
}

/// 测试压缩包完整性：解码所有条目并校验 CRC，不写文件
/// 列出解压时会在目标目录覆盖/冲突的条目（用于前端询问用户如何处理）
#[tauri::command]
fn extract_conflicts(
    state: State<AppState>,
    dest: String,
    paths: Option<Vec<String>>,
) -> Result<Vec<String>, String> {
    let guard = state.archive.lock().unwrap();
    let archive = guard.as_ref().ok_or_else(|| "没有打开的压缩包".to_string())?;
    let picked: Option<Vec<String>> = paths.map(|list| {
        list.into_iter()
            .map(|p| p.trim_matches('/').to_string())
            .filter(|p| !p.is_empty())
            .collect()
    });
    let dest_p = PathBuf::from(&dest);
    let mut out = Vec::new();
    for e in archive.entries.iter().filter(|e| !e.is_dir) {
        if let Some(list) = &picked {
            if !list.iter().any(|p| e.path == *p || e.path.starts_with(&format!("{}/", p))) {
                continue;
            }
        }
        let rel = sevenz::sanitize_path(&e.path);
        if rel.as_os_str().is_empty() {
            continue;
        }
        if dest_p.join(&rel).exists() {
            out.push(e.path.clone());
            if out.len() >= 500 {
                break;
            }
        }
    }
    Ok(out)
}

/* ---------------- 独立进度小窗 ---------------- */

#[tauri::command]
fn progress_open(
    app: AppHandle,
    state: State<AppState>,
    init: serde_json::Value,
) -> Result<(), String> {
    *state.progress_init.lock().unwrap() = Some(init.clone());
    *state.progress_result.lock().unwrap() = None;
    let win = app
        .get_webview_window("progress")
        .ok_or_else(|| "进度窗口不存在".to_string())?;
    // 记录进入进度流程前是否属于 CLI 隐藏启动（不能按主窗当前是否可见判断：
    // 同名冲突/密码提示会临时把主窗显示出来，但流程本身仍是隐藏来源）
    let from_hidden = *state.cli_hidden_origin.lock().unwrap();
    *state.progress_from_hidden.lock().unwrap() = from_hidden;
    let _ = app.emit_to("progress", "progress-init", init);
    if let Some(main) = app.get_webview_window("main") {
        let _ = main.hide();
    }
    // 进度窗不再强制置顶：普通窗口，可被其他窗口盖住；从最小化恢复后再显示
    let _ = win.set_always_on_top(false);
    let _ = win.unminimize();
    let _ = win.show();
    let _ = win.set_focus();
    Ok(())
}

#[tauri::command]
fn progress_state(state: State<AppState>) -> serde_json::Value {
    let init = state.progress_init.lock().unwrap().clone();
    let result = state.progress_result.lock().unwrap().clone();
    serde_json::json!({ "init": init, "result": result })
}

#[tauri::command]
fn progress_finish(app: AppHandle, state: State<AppState>, result: serde_json::Value) {
    *state.progress_result.lock().unwrap() = Some(result.clone());
    let _ = app.emit_to("progress", "progress-result", result);
}

/// 需要输入密码时：暂时隐藏进度窗、显示主窗口
#[tauri::command]
fn progress_show_main(app: AppHandle) {
    if let Some(w) = app.get_webview_window("progress") {
        let _ = w.hide();
    }
    if let Some(m) = app.get_webview_window("main") {
        let _ = m.show();
        let _ = m.set_focus();
    }
}

/// 密码输入完毕：隐藏主窗口、恢复进度窗
#[tauri::command]
fn progress_resume(app: AppHandle) {
    if let Some(m) = app.get_webview_window("main") {
        let _ = m.hide();
    }
    if let Some(w) = app.get_webview_window("progress") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

/// 关闭进度小窗并恢复主窗口（若本次流程是从隐藏启动的，直接退出进程，不弹主窗口）
#[tauri::command]
fn progress_close(app: AppHandle, state: State<AppState>) {
    if let Some(w) = app.get_webview_window("progress") {
        let _ = w.hide();
    }
    *state.progress_init.lock().unwrap() = None;
    *state.progress_result.lock().unwrap() = None;
    let from_hidden = {
        let mut g = state.progress_from_hidden.lock().unwrap();
        let v = *g;
        *g = false;
        v
    };
    if from_hidden {
        app.exit(0);
        return;
    }
    if let Some(m) = app.get_webview_window("main") {
        let _ = m.show();
        let _ = m.set_focus();
        let _ = m.emit("progress-closed", ());
    }
}

/// 启动时以隐藏方式进入进度流程，若前置步骤失败则恢复显示主窗口
#[tauri::command]
fn show_main_window(app: AppHandle, state: State<AppState>) {
    // 主窗口被正式展示给用户交互后，后续操作按普通（可见主窗）来源处理
    *state.cli_hidden_origin.lock().unwrap() = false;
    if let Some(m) = app.get_webview_window("main") {
        let _ = m.show();
        let _ = m.set_focus();
    }
}

/// 为当前压缩包设置 / 修改 / 清除密码（解压到临时目录后用 7z.dll 重新加密压缩并替换原文件）
#[tauri::command]
async fn encrypt_archive(
    app: AppHandle,
    state: State<'_, AppState>,
    password: Option<String>,
    level: Option<u32>,
) -> Result<ArchiveInfo, String> {
    let new_pw = password.filter(|s| !s.is_empty());
    let archive = state
        .archive
        .lock()
        .unwrap()
        .take()
        .ok_or_else(|| "没有打开的压缩包".to_string())?;
    if let Err(e) = reject_split_archive(&archive) {
        *state.archive.lock().unwrap() = Some(archive);
        return Err(e);
    }
    let archive_path = archive.path.clone();
    let old_pw = archive.password().map(|s| s.to_string());
    let fmt_name = archive.format_name().to_string();
    let fmt_id: u8 = match fmt_name.as_str() {
        "zip" => 1,
        "7z" => 7,
        _ => {
            *state.archive.lock().unwrap() = Some(archive);
            return Err(format!("暂不支持对 {} 格式加密，仅支持 7z / zip", fmt_name));
        }
    };
    let lvl = level.unwrap_or(5).min(9);
    let tmp_suffix = format!("encnew.{}", fmt_name);
    let cancel = Arc::new(AtomicBool::new(false));
    *state.cancel.lock().unwrap() = Some(cancel.clone());
    let path2 = archive_path.clone();
    let new_pw2 = new_pw.clone();
    let cancel2 = cancel.clone();
    let res = tauri::async_runtime::spawn_blocking(move || -> Result<Archive, String> {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp_dir = std::env::temp_dir().join(format!(
            "bunnyzip-enc-{}-{}",
            std::process::id(),
            stamp
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).map_err(|e| format!("无法创建临时目录：{}", e))?;
        let app_ex = app.clone();
        let ex = archive.extract_all(
            &tmp_dir,
            cancel2.clone(),
            sevenz::Conflict::Overwrite,
            move |done, total, cur, force| {
                // 阶段 1/2（读取原文件）占整体进度 0–35%，阶段 2/2（重新压缩并加密）占 35–100%，
                // 这样加密过程只呈现一条连续进度，而不是两遍 0–100%。
                let pct = if total > 0 {
                    (done as f64 / total as f64 * 35.0).min(35.0)
                } else {
                    0.0
                };
                let _ = app_ex.emit(
                    "compress-progress",
                    CompressPayload {
                        done,
                        total,
                        current: cur.map(|s| s.to_string()),
                        out: 0,
                        force,
                        pct: Some(pct),
                        phase: Some(1),
                    },
                );
            },
        );
        if let Err(e) = ex {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err(e);
        }
        if cancel2.load(Ordering::Relaxed) {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err("已取消".into());
        }
        let mut children: Vec<PathBuf> = std::fs::read_dir(&tmp_dir)
            .map_err(|e| format!("无法读取临时目录：{}", e))?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .collect();
        children.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
        if children.is_empty() {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err("压缩包中没有可加密的文件".into());
        }
        // 临时输出保留原扩展名（7z.dll 的 zip 处理器按扩展名识别 .zip）
        let tmp_out = archive_tmp_path(&path2, &tmp_suffix);
        let _ = std::fs::remove_file(&tmp_out);
        let app_cp = app.clone();
        let cp = sevenz::compress(
            &children,
            &tmp_out,
            fmt_id,
            lvl,
            new_pw2.as_deref(),
            0,
            cancel2.clone(),
            move |done, total, cur, out, force| {
                let pct = 35.0
                    + if total > 0 {
                        (done as f64 / total as f64 * 65.0).min(65.0)
                    } else {
                        0.0
                    };
                let _ = app_cp.emit(
                    "compress-progress",
                    CompressPayload {
                        done,
                        total,
                        current: cur.map(|s| s.to_string()),
                        out,
                        force,
                        pct: Some(pct),
                        phase: Some(2),
                    },
                );
            },
        );
        let _ = std::fs::remove_dir_all(&tmp_dir);
        if let Err(e) = cp {
            let _ = std::fs::remove_file(&tmp_out);
            return Err(e);
        }
        if cancel2.load(Ordering::Relaxed) {
            let _ = std::fs::remove_file(&tmp_out);
            return Err("已取消".into());
        }
        if let Err(e) = sevenz::open_with_password(&tmp_out, new_pw2.as_deref()) {
            let _ = std::fs::remove_file(&tmp_out);
            return Err(format!("加密结果校验失败：{}", e));
        }
        let backup = archive_tmp_path(&path2, "encbak");
        let _ = std::fs::remove_file(&backup);
        std::fs::rename(&path2, &backup).map_err(|e| format!("无法备份原压缩包：{}", e))?;
        if let Err(e) = std::fs::rename(&tmp_out, &path2) {
            let _ = std::fs::rename(&backup, &path2);
            let _ = std::fs::remove_file(&tmp_out);
            return Err(format!("无法替换压缩包：{}", e));
        }
        match sevenz::open_with_password(&path2, new_pw2.as_deref()) {
            Ok(a) => {
                let _ = std::fs::remove_file(&backup);
                Ok(a)
            }
            Err(e) => {
                let _ = std::fs::remove_file(&path2);
                let _ = std::fs::rename(&backup, &path2);
                Err(format!("重新打开加密压缩包失败：{}", e))
            }
        }
    })
    .await;
    *state.cancel.lock().unwrap() = None;
    match res {
        Ok(Ok(arc)) => {
            let info = arc.info();
            *state.archive.lock().unwrap() = Some(arc);
            Ok(info)
        }
        Ok(Err(e)) => {
            restore_archive(&state, &archive_path, old_pw.as_deref());
            Err(e)
        }
        Err(e) => {
            restore_archive(&state, &archive_path, old_pw.as_deref());
            Err(format!("加密线程异常：{}", e))
        }
    }
}

/* ---------------- 密码管理器 ---------------- */

#[tauri::command]
fn pw_list() -> Vec<pwmgr::PwEntry> {
    pwmgr::list()
}

#[tauri::command]
fn pw_save(
    id: Option<u32>,
    title: String,
    password: String,
) -> Result<Vec<pwmgr::PwEntry>, String> {
    pwmgr::upsert(id, title, password)
}

#[tauri::command]
fn pw_delete(id: u32) -> Result<Vec<pwmgr::PwEntry>, String> {
    pwmgr::delete(id)
}

#[tauri::command]
async fn test_archive(
    app: AppHandle,
    state: State<'_, AppState>,
    password: Option<String>,
) -> Result<TestStats, String> {
    let mut archive = state
        .archive
        .lock()
        .unwrap()
        .take()
        .ok_or_else(|| "没有打开的压缩包".to_string())?;
    if password.is_some() {
        archive.set_password(password);
    }
    let cancel = Arc::new(AtomicBool::new(false));
    *state.cancel.lock().unwrap() = Some(cancel.clone());

    let app2 = app.clone();
    let (archive, res) = tauri::async_runtime::spawn_blocking(move || {
        let r = archive.test(cancel, move |done, total, cur, force| {
            let _ = app2.emit(
                "extract-progress",
                ProgressPayload {
                    done,
                    total,
                    current: cur.map(|s| s.to_string()),
                    force,
                },
            );
        });
        (archive, r)
    })
    .await
    .map_err(|e| format!("测试线程异常：{}", e))?;

    *state.cancel.lock().unwrap() = None;
    *state.archive.lock().unwrap() = Some(archive);
    res
}

/// 修改当前压缩包：添加文件/文件夹、删除指定条目
#[tauri::command]
async fn archive_update(
    app: AppHandle,
    state: State<'_, AppState>,
    add: Vec<String>,
    remove: Vec<String>,
    password: Option<String>,
) -> Result<ArchiveInfo, String> {
    let mut archive = state
        .archive
        .lock()
        .unwrap()
        .take()
        .ok_or_else(|| "没有打开的压缩包".to_string())?;
    if let Err(e) = reject_split_archive(&archive) {
        *state.archive.lock().unwrap() = Some(archive);
        return Err(e);
    }
    if password.is_some() {
        archive.set_password(password);
    }
    let archive_path = archive.path.clone();
    let pw = archive.password().map(|s| s.to_string());
    let tmp = archive_path.with_file_name(format!(
        "{}.bunnytmp",
        archive_path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "archive".into())
    ));
    let cancel = Arc::new(AtomicBool::new(false));
    *state.cancel.lock().unwrap() = Some(cancel.clone());

    let adds: Vec<PathBuf> = add.iter().map(PathBuf::from).collect();
    let app2 = app.clone();
    let tmp2 = tmp.clone();
    let res = match tauri::async_runtime::spawn_blocking(move || {
        let r = archive.update(&adds, &remove, &tmp2, cancel, move |done, total, cur, out, force| {
            let _ = app2.emit(
                "compress-progress",
                CompressPayload {
                    done,
                    total,
                    current: cur.map(|s| s.to_string()),
                    out,
                    force,
                    pct: None,
                    phase: None,
                },
            );
        });
        drop(archive);
        r
    })
    .await
    {
        Ok(r) => r,
        Err(e) => Err(format!("修改线程异常：{}", e)),
    };

    *state.cancel.lock().unwrap() = None;

    if let Err(e) = res {
        let _ = std::fs::remove_file(&tmp);
        // 恢复原来的压缩包状态
        if let Ok(a) = sevenz::open_with_password(&archive_path, pw.as_deref()) {
            *state.archive.lock().unwrap() = Some(a);
        }
        return Err(e);
    }
    if std::fs::rename(&tmp, &archive_path).is_err() {
        std::fs::copy(&tmp, &archive_path).map_err(|e| format!("无法替换压缩包：{}", e))?;
        let _ = std::fs::remove_file(&tmp);
    }
    let reopened = sevenz::open_with_password(&archive_path, pw.as_deref())?;
    let info = reopened.info();
    *state.archive.lock().unwrap() = Some(reopened);
    Ok(info)
}

/// 双击压缩包内文件：解压到临时目录并用默认程序打开。
/// 图片：把压缩包内所有图片平铺解压到同一临时目录（当前张及相邻两张先同步解压，
/// 其余按离当前张的距离由近到远在后台补齐），看图程序即可在同一文件夹里左右翻页。
/// 计算已打开压缩包缓存的键：包含文件大小与修改时间，压缩包被覆盖修改后自动失效
fn archive_cache_key(path: &Path) -> PathBuf {
    let meta = std::fs::metadata(path).ok();
    let mtime = meta
        .as_ref()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let len = meta.as_ref().map(|m| m.len()).unwrap_or(0);
    PathBuf::from(format!("{}|{}|{}", path.to_string_lossy(), mtime, len))
}

/// 复用缓存的已打开压缩包执行读取，避免每次打开条目都重新扫描一遍包结构
fn with_cached_archive<T, F>(
    cache: &ThumbArchCache,
    real_path: &Path,
    pw: Option<&str>,
    f: F,
) -> Result<T, String>
where
    F: FnOnce(&Archive) -> Result<T, String>,
{
    let key = archive_cache_key(real_path);
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    let hit = match guard.as_ref() {
        Some((k, c, _)) => k == &key && c.as_deref() == pw,
        None => false,
    };
    if !hit {
        let opened = sevenz::open_with_password(real_path, pw)?;
        *guard = Some((key, pw.map(|s| s.to_string()), opened));
    }
    f(&guard.as_ref().unwrap().2)
}

fn extracted_file_fresh(path: &Path, size: u64) -> bool {
    path.is_file() && std::fs::metadata(path).map(|m| m.len() == size).unwrap_or(false)
}

#[tauri::command]
async fn open_entry(
    app: AppHandle,
    state: State<'_, AppState>,
    path: String,
    password: Option<String>,
) -> Result<(), String> {
    let (archive_path, entry_index, entry_path, entry_size, img_indices, pw) = {
        let guard = state.archive.lock().unwrap();
        let archive = guard.as_ref().ok_or_else(|| "没有打开的压缩包".to_string())?;
        let entry = archive
            .entries
            .iter()
            .find(|e| !e.is_dir && e.path == path)
            .ok_or_else(|| format!("压缩包内找不到 {}", path))?;
        let is_img = is_image_name(&entry.name);
        let img_indices: Vec<u32> = if is_img {
            archive
                .entries
                .iter()
                .filter(|e| !e.is_dir && is_image_name(&e.name))
                .map(|e| e.index)
                .collect()
        } else {
            Vec::new()
        };
        (
            archive.path.clone(),
            entry.index,
            entry.path.clone(),
            entry.size,
            img_indices,
            password
                .filter(|s| !s.is_empty())
                .or_else(|| archive.password().map(|s| s.to_string())),
        )
    };

    // 上一次打开触发的后台图片预取如果还在跑，先取消，避免抢占当前打开的解码/磁盘
    if let Some(prev) = state.open_bg_cancel.lock().unwrap().take() {
        prev.store(true, Ordering::Relaxed);
    }

    let stem = archive_path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "archive".into());
    let hash = fnv1a(&archive_cache_key(&archive_path).to_string_lossy());
    let temp_root = std::env::temp_dir()
        .join("BunnyZip")
        .join(format!("{}-{:08x}", stem, hash));

    let update_pw = |pw_opt: &Option<String>| {
        if let Some(p) = pw_opt {
            if let Some(a) = state.archive.lock().unwrap().as_mut() {
                a.set_password(Some(p.clone()));
            }
        }
    };

    if img_indices.is_empty() {
        // 非图片：已解压过且大小一致就直接用默认程序打开；否则只解当前文件（保留目录结构）
        let target = temp_root.join(sevenz::sanitize_path(&entry_path));
        if !extracted_file_fresh(&target, entry_size) {
            let ap = archive_path.clone();
            let tr = temp_root.clone();
            let clicked = entry_index;
            let pw1 = pw.clone();
            let app1 = app.clone();
            let cache = state.open_arch.clone();
            tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
                with_cached_archive(&cache, &ap, pw1.as_deref(), |arch| {
                    arch.extract_some(&[clicked], &tr, move |done, total, cur, force| {
                        let _ = app1.emit(
                            "extract-progress",
                            ProgressPayload {
                                done,
                                total,
                                current: cur.map(|s| s.to_string()),
                                force,
                            },
                        );
                    })
                })
            })
            .await
            .map_err(|e| format!("解压线程异常：{}", e))??;
        }
        shell_open(&target.to_string_lossy())?;
        update_pw(&pw);
        return Ok(());
    }

    // 图片：先只解当前这一张立即拉起看图软件；邻近图片在后台单趟有序预取（供看图软件左右翻页）
    let clicked_pos = img_indices
        .iter()
        .position(|&i| i == entry_index)
        .unwrap_or(0);
    let mut neighbor_indices: Vec<u32> = Vec::new();
    let mut d = 1usize;
    while neighbor_indices.len() < 80 && (clicked_pos + d < img_indices.len() || d <= clicked_pos) {
        if clicked_pos + d < img_indices.len() {
            neighbor_indices.push(img_indices[clicked_pos + d]);
        }
        if d <= clicked_pos {
            neighbor_indices.push(img_indices[clicked_pos - d]);
        }
        d += 1;
    }

    // 只给当前张与邻近预取张生成平铺文件名，避免给上万张图片全部分配 String
    let names: HashMap<u32, String> = {
        let guard = state.archive.lock().unwrap();
        let mut flat_map = HashMap::new();
        if let Some(archive) = guard.as_ref() {
            let mut counts: HashMap<&str, usize> = HashMap::new();
            for e in archive.entries.iter().filter(|e| !e.is_dir && is_image_name(&e.name)) {
                *counts.entry(e.name.as_str()).or_insert(0) += 1;
            }
            let want: std::collections::HashSet<u32> =
                std::iter::once(entry_index).chain(neighbor_indices.iter().copied()).collect();
            for e in archive.entries.iter() {
                if !want.contains(&e.index) {
                    continue;
                }
                let flat = if counts.get(e.name.as_str()).copied().unwrap_or(0) > 1 {
                    e.path.replace('/', "_").replace('\\', "_")
                } else {
                    e.name.clone()
                };
                flat_map.insert(e.index, flat);
            }
        }
        flat_map
    };

    let clicked_flat = names
        .get(&entry_index)
        .cloned()
        .unwrap_or_else(|| entry_path.replace('/', "_"));
    let target = temp_root.join(&clicked_flat);
    if !extracted_file_fresh(&target, entry_size) {
        let ap = archive_path.clone();
        let tr = temp_root.clone();
        let pw1 = pw.clone();
        let cache = state.open_arch.clone();
        let one = [(entry_index, clicked_flat.clone())].into_iter().collect::<HashMap<u32, String>>();
        tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
            with_cached_archive(&cache, &ap, pw1.as_deref(), |arch| {
                arch.extract_flat(&[entry_index], &tr, &one, |_, _, _, _| {})
            })
        })
        .await
        .map_err(|e| format!("解压线程异常：{}", e))??;
    }

    shell_open(&target.to_string_lossy())?;
    update_pw(&pw);

    // 后台预取：按索引升序单趟解压（固实压缩只顺序解一遍块），已存在的跳过，可被下一次点击取消
    let mut bg_list: Vec<u32> = Vec::new();
    {
        let guard = state.archive.lock().unwrap();
        if let Some(ar) = guard.as_ref() {
            for &idx in &neighbor_indices {
                if let Some(e) = ar.entries.get(idx as usize) {
                    if let Some(n) = names.get(&idx) {
                        if !extracted_file_fresh(&temp_root.join(n), e.size) {
                            bg_list.push(idx);
                        }
                    }
                }
            }
        }
    }
    bg_list.sort_unstable();
    if !bg_list.is_empty() {
        let cancel = Arc::new(AtomicBool::new(false));
        *state.open_bg_cancel.lock().unwrap() = Some(cancel.clone());
        let ap2 = archive_path.clone();
        let tr2 = temp_root.clone();
        let flat2: HashMap<u32, String> = bg_list
            .iter()
            .filter_map(|i| names.get(i).map(|n| (*i, n.clone())))
            .collect();
        let pw3 = pw.clone();
        let bg_cache = state.bg_open_arch.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let _ = with_cached_archive(&bg_cache, &ap2, pw3.as_deref(), |arch| {
                arch.extract_flat_cancel(&bg_list, &tr2, &flat2, cancel, |_, _, _, _| {})
            });
        });
    }

    Ok(())
}

#[tauri::command]
async fn compress_start(
    app: AppHandle,
    state: State<'_, AppState>,
    sources: Vec<String>,
    out: String,
    format: String,
    level: u32,
    password: Option<String>,
    vol_size: Option<u64>,
) -> Result<CompressStats, String> {
    if sources.is_empty() {
        return Err("没有选择要压缩的文件".into());
    }
    let vol_bytes = vol_size.unwrap_or(0);
    let cancel = Arc::new(AtomicBool::new(false));
    *state.cancel.lock().unwrap() = Some(cancel.clone());

    let app2 = app.clone();
    let srcs: Vec<PathBuf> = sources.iter().map(PathBuf::from).collect();
    let out_path = PathBuf::from(&out);
    let fmt_id: u8 = match format.as_str() {
        "zip" => 1,
        _ => 7,
    };
    let lvl = level.min(9);

    let res = tauri::async_runtime::spawn_blocking(move || {
        sevenz::compress(
            &srcs,
            &out_path,
            fmt_id,
            lvl,
            password.as_deref(),
            vol_bytes,
            cancel,
            move |done, total, cur, out_bytes, force| {
                let _ = app2.emit(
                    "compress-progress",
                    CompressPayload {
                        done,
                        total,
                        current: cur.map(|s| s.to_string()),
                        out: out_bytes,
                        force,
                        pct: None,
                        phase: None,
                    },
                );
            },
        )
    })
    .await
    .map_err(|e| format!("压缩线程异常：{}", e))?;

    *state.cancel.lock().unwrap() = None;
    res
}

/// 右键快速压缩：计算输出路径（同目录、同名 .7z/.zip，已存在则自动加 (2)(3)…）
#[tauri::command]
fn quick_compress_target(sources: Vec<String>, fmt: String) -> Result<String, String> {
    if sources.is_empty() {
        return Err("没有选择要压缩的文件".into());
    }
    let fmt = if fmt.eq_ignore_ascii_case("zip") { "zip" } else { "7z" };
    let first = PathBuf::from(&sources[0]);
    let dir = match first.parent() {
        Some(p) => p.to_path_buf(),
        None => return Err("无法确定输出目录".into()),
    };
    let base: String = if sources.len() == 1 {
        if first.is_dir() {
            first
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "压缩包".into())
        } else {
            first
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "压缩包".into())
        }
    } else {
        dir.file_name()
            .map(|s| s.to_string_lossy().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "压缩包".into())
    };
    let mut candidate = dir.join(format!("{}.{}", base, fmt));
    let mut i = 2;
    while candidate.exists() {
        candidate = dir.join(format!("{} ({}).{}", base, i, fmt));
        i += 1;
    }
    Ok(candidate.to_string_lossy().to_string())
}

#[tauri::command]
fn cancel_extract(state: State<AppState>) {
    if let Some(c) = state.cancel.lock().unwrap().as_ref() {
        c.store(true, Ordering::Relaxed);
    }
}

#[tauri::command]
fn cancel_compress(state: State<AppState>) {
    if let Some(c) = state.cancel.lock().unwrap().as_ref() {
        c.store(true, Ordering::Relaxed);
    }
}

#[tauri::command]
fn take_launch_action(state: State<AppState>) -> Option<LaunchAction> {
    state.launch.lock().unwrap().take()
}

#[tauri::command]
fn context_menu_status() -> bool {
    ctxmenu::is_enabled()
}

#[tauri::command]
fn set_context_menu(enabled: bool) -> Result<ctxmenu::CtxResult, String> {
    ctxmenu::set_enabled(enabled)
}

#[derive(Serialize, Clone)]
struct ThumbItem {
    index: u32,
    data: Option<String>,
}

fn b64_encode(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { T[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[(n & 63) as usize] as char } else { '=' });
    }
    out
}

fn thumb_ext_ok(name: &str) -> bool {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    matches!(ext.as_str(), "jpg" | "jpeg" | "jfif" | "png" | "gif" | "bmp" | "webp" | "ico" | "tif" | "tiff")
}

/// 为最大图标视图生成图片缩略图（按条目下标返回 data URL）
#[tauri::command]
async fn image_thumbnails(
    state: State<'_, AppState>,
    indices: Vec<u32>,
    size: Option<u32>,
    password: Option<String>,
) -> Result<Vec<ThumbItem>, String> {
    if indices.is_empty() {
        return Ok(vec![]);
    }
    let supplied = password.filter(|s| !s.is_empty());
    let (ap, pw, path_key) = {
        let g = state.archive.lock().unwrap();
        match g.as_ref() {
            Some(a) => (
                a.path.clone(),
                supplied
                    .clone()
                    .or_else(|| a.password().map(|s| s.to_string())),
                a.path.clone(),
            ),
            None => return Ok(vec![]),
        }
    };
    let max = size.unwrap_or(240).clamp(64, 512);
    let thumb_cache = state.thumb_arch.clone();
    let path_key2 = path_key.clone();
    let res = tauri::async_runtime::spawn_blocking(move || -> Result<Vec<ThumbItem>, String> {
        let mut cache_guard = thumb_cache.lock().unwrap_or_else(|e| e.into_inner());
        let hit = match cache_guard.as_ref() {
            Some((p, c, _)) => p == &path_key2 && c.as_deref() == pw.as_deref(),
            None => false,
        };
        if !hit {
            let opened = sevenz::open_with_password(&ap, pw.as_deref())?;
            *cache_guard = Some((path_key2.clone(), pw.clone(), opened));
        }
        let arch = &cache_guard.as_ref().unwrap().2;
        let mut names = HashMap::new();
        let mut valid = Vec::new();
        for &idx in &indices {
            if let Some(e) = arch.entries.get(idx as usize) {
                if e.is_dir || e.size > 96 * 1024 * 1024 || !thumb_ext_ok(&e.name) {
                    continue;
                }
                let ext = e.name.rsplit('.').next().unwrap_or("img").to_ascii_lowercase();
                names.insert(idx, format!("t_{}.{}", idx, ext));
                valid.push(idx);
            }
        }
        if valid.is_empty() {
            return Ok(vec![]);
        }
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp = std::env::temp_dir()
            .join("BunnyZip")
            .join(format!("thumb-{}-{}", std::process::id(), nanos));
        let extracted = arch.extract_flat(&valid, &tmp, &names, |_, _, _, _| {});
        if let Err(e) = extracted {
            let _ = std::fs::remove_dir_all(&tmp);
            // 密码错误/缺失要告诉前端去弹密码框；其他解压失败按无缩略图处理
            if e.contains("密码") {
                return Err(e);
            }
            return Ok(Vec::new());
        }
        // 多线程并行解码（图片解码是 CPU 密集型，批量缩略图可随核心数明显提速）
        let decode_one = |idx: u32| -> Option<String> {
            let bytes = std::fs::read(tmp.join(&names[&idx])).ok()?;
            let img = image::load_from_memory(&bytes).ok()?;
            let thumb = img.thumbnail(max, max);
            let mut cur = std::io::Cursor::new(Vec::new());
            let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut cur, 72);
            thumb.write_with_encoder(enc).ok()?;
            Some(format!("data:image/jpeg;base64,{}", b64_encode(cur.get_ref())))
        };
        let nthreads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2)
            .min(valid.len())
            .min(8);
        let mut slots: Vec<Option<String>> = vec![None; valid.len()];
        if nthreads <= 1 {
            for (i, &idx) in valid.iter().enumerate() {
                slots[i] = decode_one(idx);
            }
        } else {
            let chunk = (valid.len() + nthreads - 1) / nthreads;
            let tmp_ref = &tmp;
            let names_ref = &names;
            let decode_ref = &decode_one;
            let per_thread: Vec<Vec<(usize, Option<String>)>> = std::thread::scope(|scope| {
                let handles: Vec<_> = valid
                    .chunks(chunk)
                    .enumerate()
                    .map(|(ci, part)| {
                        scope.spawn(move || {
                            part.iter()
                                .enumerate()
                                .map(|(j, &idx)| (ci * chunk + j, decode_ref(idx)))
                                .collect::<Vec<_>>()
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .map(|h| h.join().unwrap_or_default())
                    .collect()
            });
            let _ = (tmp_ref, names_ref);
            for part in per_thread {
                for (i, data) in part {
                    if i < slots.len() {
                        slots[i] = data;
                    }
                }
            }
        }
        let _ = std::fs::remove_dir_all(&tmp);
        let out: Vec<ThumbItem> = valid
            .iter()
            .zip(slots.into_iter())
            .map(|(&idx, data)| ThumbItem { index: idx, data })
            .collect();
        Ok(out)
    })
    .await
    .map_err(|e| format!("缩略图线程异常：{}", e))?;
    // 本次传入的密码验证通过：缓存到当前归档，后续解压/打开不用再次输入
    if let (Ok(items), Some(p)) = (&res, supplied) {
        if !items.is_empty() {
            if let Ok(mut g) = state.archive.lock() {
                if let Some(a) = g.as_mut() {
                    if a.path == path_key {
                        a.set_password(Some(p));
                    }
                }
            }
        }
    }
    res
}

/// 按扩展名（"__dir__" 表示文件夹，空串表示无扩展名）取 Windows 系统文件类型图标（PNG data URL）
#[tauri::command]
fn file_icons(keys: Vec<String>) -> HashMap<String, String> {
    sysicons::icons_for(&keys)
}

#[tauri::command]
fn file_assoc_list() -> Vec<assoc::AssocState> {
    assoc::list()
}

#[tauri::command]
fn set_file_assoc_selected(exts: Vec<String>) -> Result<assoc::AssocResult, String> {
    assoc::set_selected(&exts)
}

#[tauri::command]
fn file_assoc_status() -> bool {
    assoc::is_enabled()
}

#[tauri::command]
fn set_file_assoc(enabled: bool) -> Result<assoc::AssocResult, String> {
    assoc::set_enabled(enabled)
}

#[tauri::command]
fn reveal_path(path: String, select: bool) -> Result<(), String> {
    if path.trim().is_empty() {
        return Err("路径为空".into());
    }
    let p = std::path::PathBuf::from(&path);
    let normalized = path.replace('/', "\\");
    #[cfg(windows)]
    {
        if select && p.exists() {
            std::process::Command::new("explorer.exe")
                .arg(format!("/select,\"{}\"", normalized))
                .spawn()
                .map_err(|e| format!("无法打开资源管理器：{}", e))?;
            return Ok(());
        }
        // 目录直接打开；文件打开其所在目录；不存在的目标向上找最近的已存在父目录
        let mut dir = if p.is_dir() {
            p.clone()
        } else {
            p.parent().map(|x| x.to_path_buf()).unwrap_or_else(|| p.clone())
        };
        while !dir.exists() {
            match dir.parent() {
                Some(up) if up != dir => dir = up.to_path_buf(),
                _ => break,
            }
        }
        std::process::Command::new("explorer.exe")
            .arg(&dir)
            .spawn()
            .map_err(|e| format!("无法打开资源管理器：{}", e))?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let target = if p.is_dir() {
            p
        } else {
            p.parent().map(|x| x.to_path_buf()).unwrap_or(p)
        };
        shell_open(&target.to_string_lossy())
    }
}

#[tauri::command]
fn copy_text(text: String) -> bool {
    #[cfg(windows)]
    {
        #[link(name = "user32")]
        extern "system" {
            fn OpenClipboard(hwnd: *mut std::ffi::c_void) -> i32;
            fn EmptyClipboard() -> i32;
            fn SetClipboardData(uFormat: u32, hMem: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
            fn CloseClipboard() -> i32;
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GlobalAlloc(uFlags: u32, dwBytes: usize) -> *mut std::ffi::c_void;
            fn GlobalLock(hMem: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
            fn GlobalUnlock(hMem: *mut std::ffi::c_void) -> i32;
        }
        const GMEM_MOVEABLE: u32 = 0x0002;
        const CF_UNICODETEXT: u32 = 13;
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = wide.len() * 2;
        unsafe {
            if OpenClipboard(std::ptr::null_mut()) == 0 {
                return false;
            }
            EmptyClipboard();
            let h = GlobalAlloc(GMEM_MOVEABLE, bytes);
            if h.is_null() {
                CloseClipboard();
                return false;
            }
            let p = GlobalLock(h) as *mut u16;
            if p.is_null() {
                CloseClipboard();
                return false;
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
            GlobalUnlock(h);
            let ok = !SetClipboardData(CF_UNICODETEXT, h).is_null();
            CloseClipboard();
            return ok;
        }
    }
    #[cfg(not(windows))]
    {
        let _ = text;
        false
    }
}

/* ---------------- 最近文件 / 压缩包注释 ---------------- */

#[tauri::command]
fn recent_list() -> Vec<history::RecentItem> {
    history::list_recent()
}

#[tauri::command]
fn recent_clear() {
    history::clear_recent();
}

#[tauri::command]
fn comment_get(path: String) -> String {
    history::get_comment(&path)
}

#[tauri::command]
fn comment_set(path: String, comment: String) -> Result<(), String> {
    history::set_comment(&path, &comment)
}

/// 把注释写入 zip 压缩包本身（WinRAR / 7-Zip 等也能看到），并重新打开刷新状态
#[tauri::command]
fn archive_comment_set(
    state: State<'_, AppState>,
    path: String,
    comment: String,
) -> Result<ArchiveInfo, String> {
    let p = PathBuf::from(path.trim());
    if p.as_os_str().is_empty() || !p.is_file() {
        return Err("压缩包不存在".into());
    }
    let pw = {
        let mut g = state.archive.lock().unwrap();
        let ar = g.as_ref().ok_or_else(|| "没有打开的压缩包".to_string())?;
        if !same_path(&ar.path, &p) {
            return Err("压缩包已切换，请重新打开后再试".into());
        }
        let pw = ar.password().map(|s| s.to_string());
        // 先释放旧句柄，避免替换文件时被占用
        *g = None;
        pw
    };
    if let Ok(mut c) = state.thumb_arch.lock() {
        *c = None;
    }
    if let Err(e) = sevenz::set_zip_comment(&p, &comment) {
        restore_archive(&state, &p, pw.as_deref());
        return Err(e);
    }
    match sevenz::open_with_password(&p, pw.as_deref()) {
        Ok(a) => {
            let info = a.info();
            *state.archive.lock().unwrap() = Some(a);
            Ok(info)
        }
        Err(e) => {
            restore_archive(&state, &p, pw.as_deref());
            Err(format!("注释已写入，但重新打开压缩包失败：{}", e))
        }
    }
}

/* ---------------- 另存为 / 删除压缩包 ---------------- */

#[tauri::command]
async fn save_archive_as(state: State<'_, AppState>, dest: String) -> Result<ArchiveInfo, String> {
    let dest = dest.trim().to_string();
    if dest.is_empty() {
        return Err("请选择保存位置".into());
    }
    let (src_path, pw) = {
        let g = state.archive.lock().unwrap();
        let ar = g.as_ref().ok_or_else(|| "没有打开的压缩包".to_string())?;
        (ar.path.clone(), ar.password().map(|s| s.to_string()))
    };
    let dest_path = PathBuf::from(&dest);
    if same_path(&src_path, &dest_path) {
        return Err("源压缩包与目标路径相同".into());
    }
    let src2 = src_path.clone();
    let dest2 = dest_path.clone();
    let (new_arc, dest_path) = tauri::async_runtime::spawn_blocking(move || -> Result<(Archive, PathBuf), String> {
        if let Some(parent) = dest2.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| format!("无法创建目标目录：{}", e))?;
            }
        }
        let tmp = archive_tmp_path(&dest2, "bunnycopy");
        let _ = std::fs::remove_file(&tmp);
        std::fs::copy(&src2, &tmp).map_err(|e| format!("无法复制压缩包：{}", e))?;
        if std::fs::rename(&tmp, &dest2).is_err() {
            std::fs::copy(&tmp, &dest2).map_err(|e| {
                let _ = std::fs::remove_file(&tmp);
                format!("无法写入目标文件：{}", e)
            })?;
            let _ = std::fs::remove_file(&tmp);
        }
        let ar = sevenz::open_with_password(&dest2, pw.as_deref())?;
        Ok((ar, dest2))
    })
    .await
    .map_err(|e| format!("另存为线程异常：{}", e))??;
    let info = new_arc.info();
    *state.archive.lock().unwrap() = Some(new_arc);
    history::add_recent(&dest_path.to_string_lossy());
    Ok(info)
}

#[tauri::command]
fn delete_archive(state: State<AppState>) -> Result<String, String> {
    let archive = state
        .archive
        .lock()
        .unwrap()
        .take()
        .ok_or_else(|| "没有打开的压缩包".to_string())?;
    if let Err(e) = reject_split_archive(&archive) {
        *state.archive.lock().unwrap() = Some(archive);
        return Err(e);
    }
    let path = archive.path.clone();
    let pw = archive.password().map(|s| s.to_string());
    drop(archive);
    let path_str = path.to_string_lossy().to_string();
    if path.exists() {
        if let Err(e) = recycle_path(&path) {
            restore_archive(&state, &path, pw.as_deref());
            return Err(e);
        }
    }
    history::remove_recent(&path_str);
    Ok(path_str)
}

/* ---------------- 重命名 / 复制粘贴 ---------------- */

#[tauri::command]
async fn archive_rename(
    app: AppHandle,
    state: State<'_, AppState>,
    path: String,
    new_name: String,
) -> Result<ArchiveInfo, String> {
    let old_norm = path.trim_matches('/').to_string();
    if old_norm.is_empty() {
        return Err("请先选择要重命名的项目".into());
    }
    let new_name = new_name.trim().to_string();
    if new_name.is_empty() {
        return Err("名称不能为空".into());
    }
    if new_name == "." || new_name == ".." {
        return Err("名称无效".into());
    }
    if new_name.ends_with('.') || new_name.ends_with(' ') {
        return Err("名称不能以点或空格结尾".into());
    }
    if new_name
        .chars()
        .any(|c| c.is_control() || "<>:\"/\\|?*".contains(c))
    {
        return Err("名称包含非法字符（不能包含 \\ / : * ? \" < > |）".into());
    }
    let (archive_path, pw, parent, target_norm) = {
        let g = state.archive.lock().unwrap();
        let ar = g.as_ref().ok_or_else(|| "没有打开的压缩包".to_string())?;
        let old_prefix = format!("{}/", old_norm);
        let exists = ar
            .entries
            .iter()
            .any(|e| e.path == old_norm || e.path.starts_with(&old_prefix));
        if !exists {
            return Err("找不到要重命名的项目".into());
        }
        let parent = old_norm
            .rsplit_once('/')
            .map(|(p, _)| p.to_string())
            .unwrap_or_default();
        let target_norm = if parent.is_empty() {
            new_name.clone()
        } else {
            format!("{}/{}", parent, new_name)
        };
        if target_norm == old_norm {
            return Ok(ar.info());
        }
        let target_lower = target_norm.to_lowercase();
        for e in ar.entries.iter() {
            if e.path == old_norm || e.path.starts_with(&old_prefix) {
                continue;
            }
            let p = e.path.to_lowercase();
            if p == target_lower
                || p.starts_with(&format!("{}/", target_lower))
                || (!e.is_dir && target_lower.starts_with(&format!("{}/", p)))
            {
                return Err(format!("同名项目已存在：{}", new_name));
            }
        }
        (
            ar.path.clone(),
            ar.password().map(|s| s.to_string()),
            parent,
            target_norm,
        )
    };
    let _ = parent;

    let archive = state
        .archive
        .lock()
        .unwrap()
        .take()
        .ok_or_else(|| "没有打开的压缩包".to_string())?;
    let tmp = archive_tmp_path(&archive_path, "bunnytmp");
    let _ = std::fs::remove_file(&tmp);
    let cancel = Arc::new(AtomicBool::new(false));
    *state.cancel.lock().unwrap() = Some(cancel.clone());
    let app2 = app.clone();
    let tmp2 = tmp.clone();
    let renames = vec![(old_norm, target_norm)];
    let res = match tauri::async_runtime::spawn_blocking(move || {
        let r = archive.update_ext(
            &[],
            &[],
            &[],
            &renames,
            &tmp2,
            cancel,
            move |done, total, cur, out, force| {
                let _ = app2.emit(
                    "compress-progress",
                    CompressPayload {
                        done,
                        total,
                        current: cur.map(|s| s.to_string()),
                        out,
                        force,
                        pct: None,
                        phase: None,
                    },
                );
            },
        );
        drop(archive);
        r
    })
    .await
    {
        Ok(r) => r,
        Err(e) => Err(format!("重命名线程异常：{}", e)),
    };
    *state.cancel.lock().unwrap() = None;
    if let Err(e) = res {
        let _ = std::fs::remove_file(&tmp);
        restore_archive(&state, &archive_path, pw.as_deref());
        return Err(e);
    }
    finish_archive_update(&state, &archive_path, &tmp, pw.as_deref())
}

/// 在压缩包内新建空文件夹：把临时空目录按目标内部路径写入（update_ext 的 add_mapped）
#[tauri::command]
async fn archive_mkdir(
    app: AppHandle,
    state: State<'_, AppState>,
    dir: String,
    name: String,
    password: Option<String>,
) -> Result<ArchiveInfo, String> {
    let name = name.trim().to_string();
    if name.is_empty() {
        return Err("文件夹名称不能为空".into());
    }
    if name == "." || name == ".." {
        return Err("文件夹名称无效".into());
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Err("文件夹名称不能以点或空格结尾".into());
    }
    if name
        .chars()
        .any(|c| c.is_control() || "<>:\"/\\|?*".contains(c))
    {
        return Err("文件夹名称包含非法字符（不能包含 \\ / : * ? \" < > |）".into());
    }
    let parent = dir.trim_matches('/').to_string();
    let (archive_path, pw, rel) = {
        let g = state.archive.lock().unwrap();
        let ar = g.as_ref().ok_or_else(|| "没有打开的压缩包".to_string())?;
        reject_split_archive(ar)?;
        if !parent.is_empty() {
            let mut acc = String::new();
            for seg in parent.split('/') {
                if !acc.is_empty() {
                    acc.push('/');
                }
                acc.push_str(seg);
                if let Some(e) = ar.entries.iter().find(|e| e.path == acc) {
                    if !e.is_dir {
                        return Err("目标位置是文件，无法新建文件夹".into());
                    }
                }
            }
        }
        let rel = if parent.is_empty() {
            name.clone()
        } else {
            format!("{}/{}", parent, name)
        };
        let cl = rel.to_lowercase();
        if ar.entries.iter().any(|e| {
            let p = e.path.to_lowercase();
            p == cl || p.starts_with(&format!("{}/", cl))
        }) {
            return Err(format!("已存在同名文件或文件夹：{}", name));
        }
        (
            ar.path.clone(),
            ar.password().map(|s| s.to_string()),
            rel,
        )
    };
    let mut archive = state
        .archive
        .lock()
        .unwrap()
        .take()
        .ok_or_else(|| "没有打开的压缩包".to_string())?;
    if password.is_some() {
        archive.set_password(password);
    }
    let tmp = archive_tmp_path(&archive_path, "bunnytmp");
    let _ = std::fs::remove_file(&tmp);
    let cancel = Arc::new(AtomicBool::new(false));
    *state.cancel.lock().unwrap() = Some(cancel.clone());
    let app2 = app.clone();
    let tmp2 = tmp.clone();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let stage = std::env::temp_dir()
        .join("BunnyZip")
        .join(format!("mkdir-{}-{}", std::process::id(), nanos));
    let res = match tauri::async_runtime::spawn_blocking(move || {
        let empty = stage.join(&name);
        std::fs::create_dir_all(&empty).map_err(|e| format!("无法创建临时目录：{}", e))?;
        let mapped = vec![(empty, rel)];
        let r = archive.update_ext(
            &[],
            &mapped,
            &[],
            &[],
            &tmp2,
            cancel,
            move |done, total, cur, out, force| {
                let _ = app2.emit(
                    "compress-progress",
                    CompressPayload {
                        done,
                        total,
                        current: cur.map(|s| s.to_string()),
                        out,
                        force,
                        pct: None,
                        phase: None,
                    },
                );
            },
        );
        let _ = std::fs::remove_dir_all(&stage);
        drop(archive);
        r
    })
    .await
    {
        Ok(r) => r,
        Err(e) => Err(format!("新建文件夹线程异常：{}", e)),
    };
    *state.cancel.lock().unwrap() = None;
    if let Err(e) = res {
        let _ = std::fs::remove_file(&tmp);
        restore_archive(&state, &archive_path, pw.as_deref());
        return Err(e);
    }
    finish_archive_update(&state, &archive_path, &tmp, pw.as_deref())
}

#[tauri::command]
async fn archive_paste(
    app: AppHandle,
    state: State<'_, AppState>,
    source_path: String,
    paths: Vec<String>,
    dest_dir: String,
) -> Result<ArchiveInfo, String> {
    let dest = dest_dir.trim_matches('/').to_string();
    let (archive_path, pw) = {
        let g = state.archive.lock().unwrap();
        let ar = g.as_ref().ok_or_else(|| "没有打开的压缩包".to_string())?;
        if !dest.is_empty()
            && !ar
                .entries
                .iter()
                .any(|e| e.path == dest || e.path.starts_with(&format!("{}/", dest)))
        {
            return Err("目标文件夹不存在".into());
        }
        if let Some(e) = ar.entries.iter().find(|e| e.path == dest) {
            if !e.is_dir {
                return Err("目标位置是文件，无法粘贴".into());
            }
        }
        (ar.path.clone(), ar.password().map(|s| s.to_string()))
    };
    let archive = state
        .archive
        .lock()
        .unwrap()
        .take()
        .ok_or_else(|| "没有打开的压缩包".to_string())?;
    let tmp = archive_tmp_path(&archive_path, "bunnytmp");
    let _ = std::fs::remove_file(&tmp);
    let cancel = Arc::new(AtomicBool::new(false));
    *state.cancel.lock().unwrap() = Some(cancel.clone());
    let app2 = app.clone();
    let tmp2 = tmp.clone();
    let src_p = PathBuf::from(&source_path);
    let arc_p = archive_path.clone();

    let res = match tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
        // 1. 计算要复制的顶层路径（去掉被父路径包含的子项）
        let mut roots: Vec<String> = paths
            .iter()
            .map(|p| p.trim_matches('/').to_string())
            .filter(|p| !p.is_empty())
            .collect();
        roots.sort();
        roots.dedup();
        let mut top: Vec<String> = Vec::new();
        for r in roots {
            if !top.iter().any(|t| r == *t || r.starts_with(&format!("{}/", t))) {
                top.push(r);
            }
        }
        if top.is_empty() {
            return Err("没有可粘贴的项目".into());
        }

        // 2. 打开源压缩包（同包则直接复用当前对象）
        let same = same_path(&src_p, &arc_p);
        let source_owned: Option<Archive> = if same {
            None
        } else {
            Some(open_source_with_saved(&src_p)?)
        };
        let source = source_owned.as_ref().unwrap_or(&archive);

        for r in &top {
            if !source
                .entries
                .iter()
                .any(|e| e.path == *r || e.path.starts_with(&format!("{}/", r)))
            {
                return Err(format!("复制的项目已不存在：{}", r));
            }
        }

        // 3. 为目标顶层条目生成不冲突的名称（同名时追加 (2)、(3)…）
        let mut taken: Vec<String> = Vec::new();
        let mut plan: Vec<(String, String, bool)> = Vec::new();
        for root in &top {
            let base = root.rsplit('/').next().unwrap_or(root).to_string();
            let is_dir = source
                .entries
                .iter()
                .find(|e| e.path == *root)
                .map(|e| e.is_dir)
                .unwrap_or_else(|| {
                    source
                        .entries
                        .iter()
                        .any(|e| e.path.starts_with(&format!("{}/", root)))
                });
            let mut idx = 1u32;
            loop {
                let name = if idx == 1 {
                    base.clone()
                } else if is_dir {
                    format!("{} ({})", base, idx)
                } else {
                    match base.rfind('.') {
                        Some(i) if i > 0 => format!("{} ({}){}", &base[..i], idx, &base[i..]),
                        _ => format!("{} ({})", base, idx),
                    }
                };
                let cand = if dest.is_empty() {
                    name.clone()
                } else {
                    format!("{}/{}", dest, name)
                };
                let cl = cand.to_lowercase();
                let conflict_existing = archive.entries.iter().any(|e| {
                    let p = e.path.to_lowercase();
                    p == cl
                        || p.starts_with(&format!("{}/", cl))
                        || (!e.is_dir && cl.starts_with(&format!("{}/", p)))
                });
                let conflict_taken = taken.iter().any(|t| {
                    let t = t.to_lowercase();
                    t == cl || t.starts_with(&format!("{}/", cl)) || cl.starts_with(&format!("{}/", t))
                });
                if !conflict_existing && !conflict_taken {
                    taken.push(cand.clone());
                    plan.push((root.clone(), cand, is_dir));
                    break;
                }
                idx += 1;
                if idx > 9999 {
                    return Err("无法生成可用的目标名称".into());
                }
            }
        }

        // 4. 解压源条目到临时目录，再按目标内部路径写入当前压缩包
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let stage = std::env::temp_dir()
            .join("BunnyZip")
            .join(format!("paste-{}-{}", std::process::id(), nanos));
        let _ = std::fs::remove_dir_all(&stage);
        std::fs::create_dir_all(&stage).map_err(|e| format!("无法创建临时目录：{}", e))?;

        let work = (|| -> Result<(), String> {
            let in_roots = |p: &str| top.iter().any(|r| p == *r || p.starts_with(&format!("{}/", r)));
            let indices: Vec<u32> = source
                .entries
                .iter()
                .filter(|e| !e.is_dir && in_roots(&e.path))
                .map(|e| e.index)
                .collect();
            for e in source.entries.iter().filter(|e| e.is_dir && in_roots(&e.path)) {
                let rel = sevenz::sanitize_path(&e.path);
                if !rel.as_os_str().is_empty() {
                    let _ = std::fs::create_dir_all(stage.join(&rel));
                }
            }
            if !indices.is_empty() {
                source.extract_some(&indices, &stage, |_, _, _, _| {})?;
            }
            let mut mapped: Vec<(PathBuf, String)> = Vec::new();
            for (root, target, is_dir) in &plan {
                let rel = sevenz::sanitize_path(root);
                let staged = stage.join(&rel);
                if *is_dir {
                    let _ = std::fs::create_dir_all(&staged);
                }
                if !staged.exists() {
                    return Err(format!("无法读取要粘贴的项目：{}", root));
                }
                mapped.push((staged, target.clone()));
            }
            let app3 = app2.clone();
            archive.update_ext(
                &[],
                &mapped,
                &[],
                &[],
                &tmp2,
                cancel,
                move |done, total, cur, out, force| {
                    let _ = app3.emit(
                        "compress-progress",
                        CompressPayload {
                            done,
                            total,
                            current: cur.map(|s| s.to_string()),
                            out,
                            force,
                            pct: None,
                            phase: None,
                        },
                    );
                },
            )
        })();
        let _ = std::fs::remove_dir_all(&stage);
        drop(source_owned);
        work
    })
    .await
    {
        Ok(r) => r,
        Err(e) => Err(format!("粘贴线程异常：{}", e)),
    };
    *state.cancel.lock().unwrap() = None;
    if let Err(e) = res {
        let _ = std::fs::remove_file(&tmp);
        restore_archive(&state, &archive_path, pw.as_deref());
        return Err(e);
    }
    finish_archive_update(&state, &archive_path, &tmp, pw.as_deref())
}

/* ---------------- 修复压缩包 ---------------- */

#[derive(Serialize)]
struct RepairStats {
    out_path: String,
    recovered: usize,
    failed: usize,
    failed_sample: Vec<String>,
    out_size: u64,
}

#[tauri::command]
async fn repair_archive(
    app: AppHandle,
    state: State<'_, AppState>,
    out: String,
    level: Option<u32>,
) -> Result<RepairStats, String> {
    let out = out.trim().to_string();
    if out.is_empty() {
        return Err("请选择修复后的保存位置".into());
    }
    let (archive_path, pw) = {
        let g = state.archive.lock().unwrap();
        let ar = g.as_ref().ok_or_else(|| "没有打开的压缩包".to_string())?;
        (ar.path.clone(), ar.password().map(|s| s.to_string()))
    };
    let out_path = PathBuf::from(&out);
    if same_path(&archive_path, &out_path) {
        return Err("修复输出不能覆盖原压缩包".into());
    }
    let ext = out_path
        .extension()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let fmt_id: u8 = match ext.as_str() {
        "zip" => 1,
        "7z" => 7,
        _ => return Err("修复后的压缩包仅支持 .7z 或 .zip".into()),
    };
    let lvl = level.unwrap_or(5).min(9);
    let cancel = Arc::new(AtomicBool::new(false));
    *state.cancel.lock().unwrap() = Some(cancel.clone());
    let app2 = app.clone();

    let res = tauri::async_runtime::spawn_blocking(move || -> Result<RepairStats, String> {
        let src = sevenz::open_with_password(&archive_path, pw.as_deref())?;
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let stage = std::env::temp_dir()
            .join("BunnyZip")
            .join(format!("repair-{}-{}", std::process::id(), nanos));
        let _ = std::fs::remove_dir_all(&stage);
        std::fs::create_dir_all(&stage).map_err(|e| format!("无法创建临时目录：{}", e))?;

        let work = (|| -> Result<RepairStats, String> {
            let mut recovered = 0usize;
            let mut failed = 0usize;
            let mut failed_sample: Vec<String> = Vec::new();
            for e in src.entries.iter() {
                if cancel.load(Ordering::Relaxed) {
                    return Err("已取消".into());
                }
                let rel = sevenz::sanitize_path(&e.path);
                if rel.as_os_str().is_empty() {
                    continue;
                }
                if e.is_dir {
                    let _ = std::fs::create_dir_all(stage.join(&rel));
                    continue;
                }
                let target = stage.join(&rel);
                let ok = match src.extract_some(&[e.index], &stage, |_, _, _, _| {}) {
                    Ok(()) => target.exists(),
                    Err(_) => false,
                };
                if ok {
                    recovered += 1;
                } else {
                    failed += 1;
                    let _ = std::fs::remove_file(&target);
                    if failed_sample.len() < 10 {
                        failed_sample.push(e.path.clone());
                    }
                }
            }
            if cancel.load(Ordering::Relaxed) {
                return Err("已取消".into());
            }
            if recovered == 0 {
                return Err("没有可恢复的文件（压缩包可能已严重损坏，或加密密码不正确）".into());
            }
            let mut tops: Vec<PathBuf> = std::fs::read_dir(&stage)
                .map_err(|e| format!("无法读取临时目录：{}", e))?
                .filter_map(|e| e.ok().map(|x| x.path()))
                .collect();
            tops.sort_by_key(|p| {
                p.file_name()
                    .map(|s| s.to_string_lossy().to_lowercase())
                    .unwrap_or_default()
            });
            if tops.is_empty() {
                return Err("没有可恢复的文件".into());
            }
            if let Some(parent) = out_path.parent() {
                if !parent.as_os_str().is_empty() {
                    let _ = std::fs::create_dir_all(parent);
                }
            }
            let app3 = app2.clone();
            let stats = sevenz::compress(
                &tops,
                &out_path,
                fmt_id,
                lvl,
                pw.as_deref(),
                0,
                cancel,
                move |done, total, cur, out_bytes, force| {
                    let _ = app3.emit(
                        "compress-progress",
                        CompressPayload {
                            done,
                            total,
                            current: cur.map(|s| s.to_string()),
                            out: out_bytes,
                            force,
                            pct: None,
                            phase: None,
                        },
                    );
                },
            )?;
            Ok(RepairStats {
                out_path: out_path.to_string_lossy().to_string(),
                recovered,
                failed,
                failed_sample,
                out_size: stats.out_size,
            })
        })();
        let _ = std::fs::remove_dir_all(&stage);
        work
    })
    .await
    .map_err(|e| format!("修复线程异常：{}", e))?;
    *state.cancel.lock().unwrap() = None;
    res
}

/* ---------------- 扫描 / 检查更新 ---------------- */

#[tauri::command]
fn scan_archive(state: State<AppState>) -> Result<scan::ScanResult, String> {
    let g = state.archive.lock().unwrap();
    let ar = g.as_ref().ok_or_else(|| "没有打开的压缩包".to_string())?;
    Ok(scan::scan(&ar.entries))
}

#[tauri::command]
async fn check_update() -> Result<update::UpdateCheck, String> {
    tauri::async_runtime::spawn_blocking(update::check)
        .await
        .map_err(|e| format!("检查更新线程异常：{}", e))?
}

/// 多开时只有首个实例自动提示新版本（避免每个窗口都弹一次更新提醒）
#[tauri::command]
fn is_primary_instance(state: State<AppState>) -> bool {
    state.primary_instance
}

/// 用户关闭「正在更新」弹窗时中止下载
#[tauri::command]
fn cancel_update_download() {
    update::cancel_download();
}

#[tauri::command]
async fn download_update(
    app: AppHandle,
    url: String,
    name: String,
    sha256: Option<String>,
) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut last = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(1))
            .unwrap_or_else(std::time::Instant::now);
        let mut cb = move |done: u64, total: u64| {
            let now = std::time::Instant::now();
            if done == 0
                || done >= total
                || now.duration_since(last) >= std::time::Duration::from_millis(80)
            {
                last = now;
                let _ = app.emit(
                    "update-progress",
                    update::UpdateProgress { done, total },
                );
            }
        };
        update::download(&url, &name, sha256.as_deref().unwrap_or(""), &mut cb)
    })
    .await
    .map_err(|e| format!("更新下载线程异常：{}", e))?
}

#[tauri::command]
fn install_update(app: AppHandle, path: String) -> Result<(), String> {
    update::install(&path)?;
    // 安装程序会静默覆盖安装并自动启动新版；当前进程稍后退出，避免与新版本抢占文件
    let h = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(600));
        h.exit(0);
    });
    Ok(())
}

#[tauri::command]
fn open_external(url: String) -> Result<(), String> {
    let u = url.trim();
    if !(u.starts_with("http://") || u.starts_with("https://")) {
        return Err("只支持打开 http/https 链接".into());
    }
    shell_open(u)
}

#[tauri::command]
fn ping() -> String {
    "pong".into()
}

/// 共享设置镜像：多个实例各自拥有独立 WebView2 数据目录（localStorage 不互通），
/// 由 Rust 侧在 app_data_dir 保存一份设置 JSON，新实例首次启动时读取沿用主题等偏好。
#[tauri::command]
fn settings_mirror_load(app: AppHandle) -> Option<String> {
    let dir = app.path().app_data_dir().ok()?;
    std::fs::read_to_string(dir.join("shared-settings.json")).ok()
}

#[tauri::command]
fn settings_mirror_save(app: AppHandle, json: String) -> Result<(), String> {
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let tmp = dir.join("shared-settings.json.tmp");
    std::fs::write(&tmp, json).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, dir.join("shared-settings.json")).map_err(|e| e.to_string())?;
    Ok(())
}

fn parse_launch_args() -> Option<LaunchAction> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        return None;
    }
    let mut action = "open".to_string();
    let mut paths = Vec::new();
    for a in args {
        match a.as_str() {
            "--open" => action = "open".into(),
            "--compress" => action = "compress".into(),
            "--extract" => action = "extract".into(),
            "--extract-here" => action = "extract-here".into(),
            "--extract-to" => action = "extract-to".into(),
            "--extract-smart" => action = "extract-smart".into(),
            "--quick7z" => action = "quick7z".into(),
            "--quickzip" => action = "quickzip".into(),
            _ => paths.push(a),
        }
    }
    if paths.is_empty() {
        None
    } else {
        Some(LaunchAction { action, paths })
    }
}

/// 清理覆盖安装时被占用而改名的旧文件（BunnyZip.exe.old / bunnyzip_ctx.dll.old 等）
fn cleanup_install_leftovers() {
    let Ok(exe) = std::env::current_exe() else { return };
    let Some(dir) = exe.parent() else { return };
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().to_ascii_lowercase();
        if name.ends_with(".old") || name.ends_with(".old2") {
            let _ = std::fs::remove_file(ent.path());
        }
    }
}

#[link(name = "kernel32")]
extern "system" {
    #[link_name = "CreateMutexW"]
    fn bz_create_mutex_w(attrs: *const c_void, initial_owner: i32, name: *const u16) -> usize;
    #[link_name = "GetLastError"]
    fn bz_get_last_error() -> u32;
}

/// 是否已有另一个实例占用默认 WebView2 用户数据目录（Windows 不允许两个进程共享同一目录，
/// 否则第二个实例创建 WebView2 失败直接退出，表现为“已打开程序时双击压缩包没反应”）。
/// 命名互斥体句柄故意不关闭：随进程退出由系统回收，期间作为“主实例存在”的标记。
fn another_instance_running() -> bool {
    const ERROR_ALREADY_EXISTS: u32 = 183;
    let name: Vec<u16> = "Local\\BunnyZip.WebView2.DefaultDataDir\0".encode_utf16().collect();
    let handle = unsafe { bz_create_mutex_w(std::ptr::null(), 0, name.as_ptr()) };
    if handle == 0 {
        return false;
    }
    unsafe { bz_get_last_error() == ERROR_ALREADY_EXISTS }
}

fn main() {
    cleanup_install_leftovers();
    // 安装器/卸载器用的静默开关
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if raw.iter().any(|a| a == "--register-assoc") {
        let _ = assoc::set_enabled(true);
        return;
    }
    if raw.iter().any(|a| a == "--unregister-assoc") {
        let _ = assoc::set_enabled(false);
        return;
    }
    if raw.iter().any(|a| a == "--register-menu") {
        // 安装器会读取退出码与输出，失败时提醒用户，而不是静默成功
        match ctxmenu::set_enabled(true) {
            Ok(r) if r.enabled => {
                println!("{}", r.note);
            }
            Ok(r) => {
                println!("{}", r.note);
                std::process::exit(1);
            }
            Err(e) => {
                println!("{}", e);
                std::process::exit(1);
            }
        }
        return;
    }
    if raw.iter().any(|a| a == "--unregister-menu") {
        if let Err(e) = ctxmenu::set_enabled(false) {
            println!("{}", e);
            std::process::exit(1);
        }
        return;
    }
    let launch = if raw.iter().any(|a| a == "--assoc-setup") {
        Some(LaunchAction { action: "assoc-setup".into(), paths: vec![] })
    } else {
        parse_launch_args()
    };
    // 右键「解压到 / 解压到当前 / 快速压缩」直接进入进度小窗，主窗口一开始就不显示（避免启动时主窗一闪）
    let start_hidden = matches!(
        launch.as_ref().map(|l| l.action.as_str()),
        Some("extract-here") | Some("extract-to") | Some("extract-smart") | Some("quick7z") | Some("quickzip")
    );
    // 多实例：第一个实例用默认 WebView2 数据目录；已有实例运行时，新实例改用独立数据目录
    let mut context = tauri::generate_context!();
    let mut instance_dirs: Vec<PathBuf> = Vec::new();
    let secondary_instance = another_instance_running();
    if secondary_instance {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let rel = format!("BunnyZip/instances/{}-{}", std::process::id(), stamp);
        for w in context.config_mut().app.windows.iter_mut() {
            w.data_directory = Some(PathBuf::from(&rel));
        }
        // 退出时清理本实例专属的 WebView2 数据目录（相对路径由 Tauri 解析为 local_dir/<label>/<rel>）
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            for label in ["main", "progress"] {
                instance_dirs.push(PathBuf::from(&local).join(label).join(&rel));
            }
        }
    }
    let run_res = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState {
            archive: Mutex::new(None),
            thumb_arch: Arc::new(Mutex::new(None)),
            open_arch: Arc::new(Mutex::new(None)),
            bg_open_arch: Arc::new(Mutex::new(None)),
            open_bg_cancel: Mutex::new(None),
            cancel: Mutex::new(None),
            launch: Mutex::new(launch),
            progress_init: Mutex::new(None),
            progress_result: Mutex::new(None),
            progress_from_hidden: Mutex::new(false),
            cli_hidden_origin: Mutex::new(start_hidden),
            primary_instance: !secondary_instance,
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                match window.label() {
                    // 主窗口关闭即退出整个应用（进度小窗常驻隐藏，否则进程会残留在后台）
                    "main" => {
                        window.app_handle().exit(0);
                    }
                    // 进度小窗：拦截 Alt+F4 / 系统关闭，交给前端走统一的取消 + 收尾流程
                    "progress" => {
                        api.prevent_close();
                        let _ = window.emit("progress-close-request", ());
                    }
                    _ => {}
                }
            }
        })
        .setup(move |app| {
            sevenz::cleanup_volume_cache();
            if let Some(m) = app.get_webview_window("main") {
                native_drop::init(&m);
            }
            if !start_hidden {
                if let Some(m) = app.get_webview_window("main") {
                    let _ = m.show();
                    let _ = m.set_focus();
                }
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            ping,
            settings_mirror_load,
            settings_mirror_save,
            open_archive,
            extract_all,
            extract_selected,
            test_archive,
            archive_update,
            open_entry,
            reveal_path,
            copy_text,
            compress_start,
            quick_compress_target,
            cancel_extract,
            cancel_compress,
            take_launch_action,
            context_menu_status,
            set_context_menu,
            file_assoc_status,
            set_file_assoc,
            file_icons,
            file_assoc_list,
            set_file_assoc_selected,
            image_thumbnails,
            extract_conflicts,
            progress_open,
            progress_state,
            progress_finish,
            progress_show_main,
            progress_resume,
            progress_close,
            show_main_window,
            encrypt_archive,
            pw_list,
            pw_save,
            pw_delete,
            recent_list,
            recent_clear,
            comment_get,
            comment_set,
            archive_comment_set,
            save_archive_as,
            delete_archive,
            archive_rename,
            archive_paste,
            archive_mkdir,
            repair_archive,
            scan_archive,
            check_update,
            download_update,
            install_update,
            cancel_update_download,
            is_primary_instance,
            open_external
        ])
        .run(context);
    for d in &instance_dirs {
        for _ in 0..8 {
            if std::fs::remove_dir_all(d).is_ok() || !d.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
    }
    if let Err(e) = run_res {
        panic!("error while running tauri application: {e}");
    }
}
