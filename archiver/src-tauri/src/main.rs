#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod assoc;
mod ctxmenu;
mod dragout;
mod native_drop;
mod history;
mod ipc;
mod pwmgr;
mod scan;
mod sevenz;
mod sysicons;
mod uierr;
mod update;

use serde::Serialize;
use sevenz::{Archive, ArchiveInfo, CompressStats, TestStats};
use std::collections::HashMap;
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

/// 缩略图专用：缓存最近一次为生成缩略图而打开的压缩包（键：路径 + 密码），
/// 同一目录批量请求缩略图时不必每次都重新 open 整个压缩包
type ThumbArchCache = Arc<Mutex<Option<(PathBuf, Option<String>, Archive)>>>;

/// 单个进度任务（一次压缩 / 解压 / 测试 / 加密…）的独立状态。
/// 每个任务对应一扇自己的进度小窗（label = progress-N），任务之间互不共享取消、暂停与事件。
struct ProgressTask {
    label: String,
    init: Mutex<Option<serde_json::Value>>,
    result: Mutex<Option<serde_json::Value>>,
    /// 取消标记（compress_start / extract 等使用）
    cancel: Arc<AtomicBool>,
    /// 是否处于「暂停」状态
    paused: Arc<AtomicBool>,
    /// 压缩工作线程的 OS 线程 id（暂停 = SuspendThread，继续 = ResumeThread）
    worker_tid: Arc<Mutex<Option<u32>>>,
    /// 临时半成品路径：取消/退出时立刻从磁盘摘掉，避免残留 .bunnypart 文件
    cancel_paths: Arc<Mutex<Vec<PathBuf>>>,
    /// 本任务独占的压缩包句柄：解压/测试等读取类任务各自打开独立副本，
    /// 互不阻塞，也不受主窗口之后切换压缩包影响；写类任务独占原句柄直到结束
    archive: Mutex<Option<Archive>>,
    /// 该任务是否从 CLI 隐藏启动（右键快速压缩 / 解压）发起
    from_hidden: bool,
}

impl ProgressTask {
    fn new(label: String, from_hidden: bool) -> Self {
        Self {
            label,
            init: Mutex::new(None),
            result: Mutex::new(None),
            cancel: Arc::new(AtomicBool::new(false)),
            paused: Arc::new(AtomicBool::new(false)),
            worker_tid: Arc::new(Mutex::new(None)),
            cancel_paths: Arc::new(Mutex::new(Vec::new())),
            archive: Mutex::new(None),
            from_hidden,
        }
    }
}

fn task_by_id(state: &AppState, id: &str) -> Result<Arc<ProgressTask>, String> {
    state
        .tasks
        .lock()
        .unwrap()
        .get(id)
        .cloned()
        .ok_or_else(|| "进度任务不存在或已结束".to_string())
}

fn task_from_window(state: &AppState, window: &WebviewWindow, task_id: Option<String>) -> Option<Arc<ProgressTask>> {
    let id = task_id.unwrap_or_else(|| window.label().to_string());
    state.tasks.lock().unwrap().get(&id).cloned()
}

/// 取任务；找不到或未传 taskId 时给一个不挂进度窗的临时任务（事件退化为全局广播），
/// 保证老调用方（不带 taskId）仍然可用。
fn task_or_temp(state: &AppState, task_id: Option<&str>) -> Arc<ProgressTask> {
    if let Some(id) = task_id {
        if let Some(t) = state.tasks.lock().unwrap().get(id).cloned() {
            return t;
        }
    }
    Arc::new(ProgressTask::new(String::new(), false))
}

/// 开发隔离实例的简易日志（写 %LOCALAPPDATA%\bz-dev.log，仅 BZ_DEV_ISOLATED 生效）
fn dev_log(msg: impl AsRef<str>) {
    if std::env::var("BZ_DEV_ISOLATED").is_err() && std::env::var("BZ_DEV_LOG").is_err() {
        return;
    }
    if let Ok(dir) = std::env::var("LOCALAPPDATA") {
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(PathBuf::from(dir).join("bz-dev.log"))
        {
            use std::io::Write;
            let _ = writeln!(f, "{}", msg.as_ref());
        }
    }
}

fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// 向任务所属进度窗单独发进度事件；临时任务（label 为空）退回全局广播。
fn emit_p<S: Serialize + Clone>(app: &AppHandle, label: &str, event: &str, payload: S) {
    if label.is_empty() {
        // 没有归属窗口的临时任务只通知主窗口，不能全局广播：否则会把状态推给其它正在跑的进度小窗
        let _ = app.emit_to("main", event, payload);
    } else {
        let _ = app.emit_to(label, event, payload);
    }
}

struct AppState {
    archive: Mutex<Option<Archive>>,
    thumb_arch: ThumbArchCache,
    open_arch: ThumbArchCache,
    bg_open_arch: ThumbArchCache,
    open_bg_cancel: Mutex<Option<Arc<AtomicBool>>>,
    launch: Mutex<Option<LaunchAction>>,
    /// 进度任务表（键 = 进度窗口 label，如 progress-1）
    tasks: Mutex<HashMap<String, Arc<ProgressTask>>>,
    /// 进度任务序号（自增生成 progress-N）
    task_seq: AtomicU64,
    /// 启动时是否为 CLI 隐藏流程；一旦主窗口因交互需要被显式展示（前置失败/取消）就置 false
    cli_hidden_origin: Mutex<bool>,
    /// 是否为多开时的首个（主）实例：只有主实例启动后自动提示更新，其它实例静默跳过
    primary_instance: bool,
    /// 窗口毛玻璃当前的明暗主题（"dark" / "light"）
    glass_theme: Mutex<String>,
    /// 调参面板预览用的窗口亚克力底色覆盖（RGBA），None 表示跟随默认深/浅配色
    glass_custom: Mutex<Option<(u8, u8, u8, u8)>>,
    /// 其它实例转发过来的启动请求（打开压缩包 / 右键快速压缩 / 解压…）
    remote_launch: ipc::Queue,
    /// 开发隔离测试时的专属 WebView2 数据目录（仅 BZ_DEV_ISOLATED=1 时非空）
    dev_data_dir: Option<String>,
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
    /// 当前正在处理的文件大小（字节；未知时为 0）
    cur_size: u64,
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

/// 打开失败诊断：缺分卷（A4）还是包本身打不开（A3）
#[tauri::command]
fn diagnose_open_failure(path: String) -> serde_json::Value {
    uierr::diagnose_open_error(Path::new(&path))
}

/// 解压前预检：目标位置可用性 / 写入权限 / FAT32 单文件 4GB 上限 / 峰值空间（含将被覆盖的旧文件）
/// 返回 `{ok:true}` 或 `{ok:false, kind:"nodest"|"noperm"|"fat32"|"space", ...}`
#[tauri::command]
fn preflight_extract(
    state: State<AppState>,
    dest: String,
    paths: Option<Vec<String>>,
    strip_root: Option<String>,
) -> Result<serde_json::Value, String> {
    let guard = state.archive.lock().unwrap();
    let archive = guard.as_ref().ok_or_else(|| "没有打开的压缩包".to_string())?;
    let picked: Option<Vec<String>> = paths.map(|list| {
        list.into_iter()
            .map(|p| p.trim_matches('/').to_string())
            .filter(|p| !p.is_empty())
            .collect()
    });
    let strip_prefix = strip_root
        .as_deref()
        .map(sevenz::sanitize_path)
        .filter(|p| !p.as_os_str().is_empty());
    let mut files: Vec<(String, u64)> = Vec::new();
    for e in archive.entries.iter().filter(|e| !e.is_dir) {
        if let Some(list) = &picked {
            if !list.iter().any(|p| e.path == *p || e.path.starts_with(&format!("{}/", p))) {
                continue;
            }
        }
        let mut rel = sevenz::sanitize_path(&e.path);
        if let Some(prefix) = &strip_prefix {
            if let Ok(stripped) = rel.strip_prefix(prefix) {
                rel = stripped.to_path_buf();
            }
        }
        if rel.as_os_str().is_empty() {
            continue;
        }
        files.push((rel.to_string_lossy().to_string(), e.size));
    }
    drop(guard);
    Ok(uierr::preflight(&dest, &files))
}

/// 进度窗 / 错误弹窗里的按钮动作（重试、继续解压、修复并另存、更换位置…）统一转给主窗口处理
#[tauri::command]
fn ui_action(app: AppHandle, action: String, payload: Option<serde_json::Value>) {
    let _ = app.emit_to(
        "main",
        "ui-action",
        serde_json::json!({ "action": action, "payload": payload }),
    );
}

#[tauri::command]
async fn extract_all(
    app: AppHandle,
    state: State<'_, AppState>,
    task_id: Option<String>,
    dest: String,
    password: Option<String>,
    conflict: Option<String>,
    strip_root: Option<String>,
) -> Result<(), String> {
    let task = task_or_temp(&state, task_id.as_deref());
    let (archive_path, saved_pw) = {
        let g = state.archive.lock().unwrap();
        let ar = g.as_ref().ok_or_else(|| "没有打开的压缩包".to_string())?;
        (ar.path.clone(), ar.password().map(|s| s.to_string()))
    };
    let pw = password.filter(|s| !s.is_empty()).or(saved_pw);
    // 按任务持有独立副本：解压期间主窗口仍可浏览/切换压缩包，其它解压任务也互不阻塞
    let archive = sevenz::open_with_password(&archive_path, pw.as_deref())?;
    *task.archive.lock().unwrap() = Some(archive);

    task.cancel.store(false, Ordering::Relaxed);
    let cancel = task.cancel.clone();
    let ev_task = task.clone();
    let app2 = app.clone();
    let conflict = parse_conflict(conflict.as_deref());
    let res = {
        let mut guard = task.archive.lock().unwrap();
        let archive = guard.as_mut().ok_or_else(|| "没有打开的压缩包".to_string())?;
        archive.extract_all_strip(
            &PathBuf::from(&dest),
            strip_root.as_deref(),
            cancel,
            conflict,
            move |done, total, cur, force| {
                emit_p(
                    &app2,
                    &ev_task.label,
                    "extract-progress",
                    ProgressPayload {
                        done,
                        total,
                        current: cur.map(|s| s.to_string()),
                        force,
                    },
                );
            },
        )
    };
    res.map(|_| ())
}

/// 解压选中的条目（保留压缩包内目录结构；选中文件夹时连同其下所有文件）
#[tauri::command]
async fn extract_selected(
    app: AppHandle,
    state: State<'_, AppState>,
    task_id: Option<String>,
    dest: String,
    paths: Vec<String>,
    password: Option<String>,
    conflict: Option<String>,
    strip_root: Option<String>,
) -> Result<(), String> {
    let task = task_or_temp(&state, task_id.as_deref());
    let (archive_path, saved_pw) = {
        let g = state.archive.lock().unwrap();
        let ar = g.as_ref().ok_or_else(|| "没有打开的压缩包".to_string())?;
        (ar.path.clone(), ar.password().map(|s| s.to_string()))
    };
    let pw = password.filter(|s| !s.is_empty()).or(saved_pw);
    let archive = sevenz::open_with_password(&archive_path, pw.as_deref())?;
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
    task.cancel.store(false, Ordering::Relaxed);
    let cancel = task.cancel.clone();
    let ev_task = task.clone();
    let app2 = app.clone();
    let conflict = parse_conflict(conflict.as_deref());
    let res = archive.extract_selected_strip(
        &indices,
        strip_root.as_deref(),
        &PathBuf::from(&dest),
        cancel,
        conflict,
        move |done, total, cur, force| {
            emit_p(
                &app2,
                &ev_task.label,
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
    res
}

/// 从压缩包内直接把选中的条目拖到外部（资源管理器 / 桌面 / 其他程序）。
/// 先把选中内容解压到临时目录，再用系统 OLE 拖放发起 CF_HDROP 拖拽；
/// 返回 "dropped"（已放下）、"cancelled"（取消/拖回本窗口）、"again"（调用前左键已松开，需重新拖动）。
#[tauri::command]
async fn drag_out_entries(
    app: AppHandle,
    state: State<'_, AppState>,
    paths: Vec<String>,
    password: Option<String>,
) -> Result<String, String> {
    let (archive_path, saved_pw) = {
        let g = state.archive.lock().unwrap();
        let ar = g.as_ref().ok_or_else(|| "没有打开的压缩包".to_string())?;
        (ar.path.clone(), ar.password().map(|s| s.to_string()))
    };
    let pw = password.filter(|s| !s.is_empty()).or(saved_pw);
    dev_log(format!("drag_out: paths={:?} has_pw={}", paths, pw.is_some()));
    let prepared = tauri::async_runtime::spawn_blocking(move || {
        dragout::prepare(&archive_path, pw.as_deref(), &paths)
    })
    .await
    .map_err(|e| format!("准备拖出文件失败：{}", e))??;
    dev_log(format!("drag_out: prepared dir={:?} roots={:?}", prepared.dir, prepared.roots));

    let dir = prepared.dir.clone();
    let roots = prepared.roots.clone();
    let outcome = tauri::async_runtime::spawn_blocking(move || dragout::run_drag(&app, roots))
        .await
        .map_err(|e| format!("拖放失败：{}", e))??;
    dev_log(format!("drag_out: outcome={}", outcome));
    if outcome == "dropped" {
        dragout::schedule_cleanup(dir);
    } else {
        dragout::remove_now(&dir);
    }
    Ok(outcome)
}

/// 拖出加密文件等松手：等左键松开并识别落点（"cancel" / "dir:<路径>" / "other"）
#[tauri::command]
async fn drag_drop_release_target(app: AppHandle) -> Result<String, String> {
    let hwnd = app
        .get_webview_window("main")
        .and_then(|w| w.hwnd().ok())
        .map(|h| h.0 as isize)
        .unwrap_or(0);
    tauri::async_runtime::spawn_blocking(move || dragout::wait_release_target(hwnd))
        .await
        .map_err(|e| format!("等待松手失败：{}", e))
}

/// 把拖出的选中内容直接解压并复制到目标文件夹（加密包松手落在资源管理器/桌面后输完密码调用）
#[tauri::command]
async fn drag_out_to_folder(
    state: State<'_, AppState>,
    paths: Vec<String>,
    password: Option<String>,
    dest: String,
) -> Result<Vec<String>, String> {
    let (archive_path, saved_pw) = {
        let g = state.archive.lock().unwrap();
        let ar = g.as_ref().ok_or_else(|| "没有打开的压缩包".to_string())?;
        (ar.path.clone(), ar.password().map(|s| s.to_string()))
    };
    let pw = password.filter(|s| !s.is_empty()).or(saved_pw);
    dev_log(format!(
        "drag_out: to_folder dest={} paths={:?} has_pw={}",
        dest,
        paths,
        pw.is_some()
    ));
    tauri::async_runtime::spawn_blocking(move || {
        dragout::extract_into_folder(&archive_path, pw.as_deref(), &paths, Path::new(&dest))
    })
    .await
    .map_err(|e| format!("复制失败：{}", e))?
}

/// 列出解压时会在目标目录覆盖/冲突的条目（用于前端询问用户如何处理）
#[tauri::command]
fn extract_conflicts(
    state: State<AppState>,
    dest: String,
    paths: Option<Vec<String>>,
    strip_root: Option<String>,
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
    let strip_prefix = strip_root
        .as_deref()
        .map(sevenz::sanitize_path)
        .filter(|p| !p.as_os_str().is_empty());
    let mut out = Vec::new();
    for e in archive.entries.iter().filter(|e| !e.is_dir) {
        if let Some(list) = &picked {
            if !list.iter().any(|p| e.path == *p || e.path.starts_with(&format!("{}/", p))) {
                continue;
            }
        }
        let mut rel = sevenz::sanitize_path(&e.path);
        if let Some(prefix) = &strip_prefix {
            if let Ok(stripped) = rel.strip_prefix(prefix) {
                rel = stripped.to_path_buf();
            }
        }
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

/// 从 exe 自带的图标资源（ID 32512，tauri-build 嵌入）加载指定尺寸的图标。
/// small=true 取 16px 标题栏小图标，false 取 32px 任务栏大图标；句柄缓存避免重复加载泄漏。
#[cfg(windows)]
fn exe_icon(small: bool) -> isize {
    use std::sync::OnceLock;
    static SMALL: OnceLock<isize> = OnceLock::new();
    static BIG: OnceLock<isize> = OnceLock::new();
    let cell = if small { &SMALL } else { &BIG };
    *cell.get_or_init(|| unsafe {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetModuleHandleW(name: *const u16) -> *mut c_void;
        }
        #[link(name = "user32")]
        extern "system" {
            fn LoadImageW(hinst: *mut c_void, name: *const u16, ty: u32, cx: i32, cy: i32, flags: u32) -> *mut c_void;
            fn GetSystemMetrics(index: i32) -> i32;
        }
        const IMAGE_ICON: u32 = 1;
        let hinst = GetModuleHandleW(std::ptr::null());
        if hinst.is_null() {
            return 0;
        }
        let (ix, iy) = if small { (49, 50) } else { (11, 12) }; // SM_CXSMICON/SM_CYSMICON, SM_CXICON/SM_CYICON
        let cx = GetSystemMetrics(ix).max(16);
        let cy = GetSystemMetrics(iy).max(16);
        LoadImageW(hinst, 32512 as *const u16, IMAGE_ICON, cx, cy, 0) as isize
    })
}

/// 给窗口设置标题栏小图标与任务栏大图标。
/// 由配置直接创建的窗口不会自动获得任务栏大图标（Tauri 的 set_icon 只写 ICON_SMALL），
/// Windows 任务栏取不到图标的窗口会显示灰色占位方块。这里同时写入：
///   - WM_SETICON ICON_SMALL / ICON_BIG（窗口级）
///   - GCLP_HICONSM / GCLP_HICON（窗口类级，任务栏在窗口图标缺失时的兜底）
///   - 可见窗口再发一次 SWP_FRAMECHANGED，促使 explorer 刷新任务栏按钮图标
fn apply_window_icon(app: &AppHandle, label: &str) {
    let Some(w) = app.get_webview_window(label) else { return };
    if let Some(icon) = app.default_window_icon().cloned() {
        let _ = w.set_icon(icon);
    }
    #[cfg(windows)]
    {
        let small = exe_icon(true);
        let big = exe_icon(false);
        let Ok(hwnd) = w.hwnd() else { return };
        if hwnd.0.is_null() {
            return;
        }
        #[link(name = "user32")]
        extern "system" {
            fn SendMessageW(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> isize;
            fn SetClassLongPtrW(hwnd: *mut c_void, idx: i32, v: isize) -> isize;
            fn SetWindowPos(hwnd: *mut c_void, after: *mut c_void, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32;
        }
        const WM_SETICON: u32 = 0x0080;
        const GCLP_HICON: i32 = -14;
        const GCLP_HICONSM: i32 = -34;
        unsafe {
            if small != 0 {
                SendMessageW(hwnd.0, WM_SETICON, 0, small);
                SetClassLongPtrW(hwnd.0, GCLP_HICONSM, small);
            }
            if big != 0 {
                SendMessageW(hwnd.0, WM_SETICON, 1, big);
                SetClassLongPtrW(hwnd.0, GCLP_HICON, big);
            }
            if small != 0 || big != 0 {
                // SWP_NOSIZE | SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED
                SetWindowPos(hwnd.0, std::ptr::null_mut(), 0, 0, 0, 0, 0x0001 | 0x0002 | 0x0004 | 0x0010 | 0x0020);
                // 让任务栏按钮重建并重新取图标（仅设 WM_SETICON 时 explorer 常缓存旧占位图）
                refresh_taskbar_button(hwnd.0 as isize);
            }
        }
    }
}

/* ---------------- 窗口毛玻璃 / 圆角 / 任务栏按钮刷新 ---------------- */

#[cfg(windows)]
#[repr(C)]
struct GuidRaw {
    d1: u32,
    d2: u16,
    d3: u16,
    d4: [u8; 8],
}

/// 任务栏按钮在窗口创建后就缓存了图标；直接用 ITaskbarList::DeleteTab + AddTab
/// 让 explorer 重建该按钮，重新向窗口索取 WM_GETICON / 类图标，修掉灰色占位方块。
#[cfg(windows)]
fn refresh_taskbar_button(hwnd: isize) {
    #[link(name = "ole32")]
    extern "system" {
        fn CoInitializeEx(pv: *mut c_void, coinit: u32) -> i32;
        fn CoCreateInstance(
            rclsid: *const GuidRaw,
            outer: *mut c_void,
            clsctx: u32,
            riid: *const GuidRaw,
            ppv: *mut *mut c_void,
        ) -> i32;
    }
    const CLSID_TASKBARLIST: GuidRaw = GuidRaw {
        d1: 0x56FDF344,
        d2: 0xFD6D,
        d3: 0x11D0,
        d4: [0x95, 0x8A, 0x00, 0x60, 0x97, 0xC9, 0xA0, 0x90],
    };
    const IID_ITASKBARLIST: GuidRaw = GuidRaw {
        d1: 0x56FDF342,
        d2: 0xFD6D,
        d3: 0x11D0,
        d4: [0x95, 0x8A, 0x00, 0x60, 0x97, 0xC9, 0xA0, 0x90],
    };
    unsafe {
        // COINIT_APARTMENTTHREADED；主线程可能已初始化，失败也无妨
        let _ = CoInitializeEx(std::ptr::null_mut(), 0x2);
        let mut tbl: *mut c_void = std::ptr::null_mut();
        if CoCreateInstance(
            &CLSID_TASKBARLIST,
            std::ptr::null_mut(),
            1, // CLSCTX_INPROC_SERVER
            &IID_ITASKBARLIST,
            &mut tbl,
        ) < 0
            || tbl.is_null()
        {
            return;
        }
        let vt = *(tbl as *mut *const *const c_void);
        let hr_init: extern "system" fn(*mut c_void) -> i32 = std::mem::transmute(*vt.add(3));
        let add_tab: extern "system" fn(*mut c_void, *mut c_void) -> i32 =
            std::mem::transmute(*vt.add(4));
        let del_tab: extern "system" fn(*mut c_void, *mut c_void) -> i32 =
            std::mem::transmute(*vt.add(5));
        let release: extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(*vt.add(2));
        if hr_init(tbl) >= 0 {
            del_tab(tbl, hwnd as *mut c_void);
            add_tab(tbl, hwnd as *mut c_void);
        }
        release(tbl);
    }
}

/// 去掉无边框窗口残留的 WS_CAPTION，并装一个子类过程长期拦截：
/// tao 的 decorations:false 每次 show()/set_focus()/改窗口标志时都会用 to_window_styles 重新套用
/// 含 WS_CAPTION 的样式，只在建窗后清一次会被覆盖——失焦时系统就又画出原生标题栏。
/// 子类在 WM_STYLECHANGING 里把要写入的新样式去掉 WS_CAPTION，从源头拦住。
/// 建窗钩子：tao 总是带着 WS_CAPTION/WS_SYSMENU/WS_MINIMIZEBOX/WS_MAXIMIZEBOX 去 CreateWindowEx，
/// Win11 的 DWM 会因此给窗口建「带标题栏」的框架，之后再去掉样式位也仍然一直画原生标题栏和 —□✕ 按钮。
/// 这里在窗口真正创建前（WH_CBT 的 HCBT_CREATEWND）就把创建样式改成无边框的 WS_POPUP，从源头杜绝。
#[cfg(windows)]
mod frameless_creation {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    static ACTIVE: AtomicBool = AtomicBool::new(true);

    #[repr(C)]
    struct CreateStruct {
        lpCreateParams: *mut c_void,
        hInstance: *mut c_void,
        hMenu: *mut c_void,
        hwndParent: *mut c_void,
        cy: i32,
        cx: i32,
        y: i32,
        x: i32,
        style: u32,
        lpszName: *const u16,
        lpszClass: *const u16,
        dwExStyle: u32,
    }
    #[repr(C)]
    struct CbtCreateWnd {
        lpcs: *mut CreateStruct,
        hwndInsertAfter: *mut c_void,
    }

    unsafe fn wide_eq(p: *const u16, s: &str) -> bool {
        if p.is_null() {
            return false;
        }
        let bytes = s.as_bytes();
        for (i, &b) in bytes.iter().enumerate() {
            let c = *p.add(i);
            if c == 0 || c != b as u16 {
                return false;
            }
        }
        *p.add(bytes.len()) == 0
    }

    unsafe extern "system" fn cbt_proc(code: i32, wparam: usize, lparam: isize) -> isize {
        #[link(name = "user32")]
        extern "system" {
            fn CallNextHookEx(hhk: *mut c_void, code: i32, wparam: usize, lparam: isize) -> isize;
        }
        const HCBT_CREATEWND: i32 = 3;
        if code == HCBT_CREATEWND {
            let cbt = lparam as *mut CbtCreateWnd;
            if !cbt.is_null() && !(*cbt).lpcs.is_null() {
                let cs = (*cbt).lpcs;
                let cls_ptr = (*cs).lpszClass as usize;
                // 类名可能是字符串指针（"Tauri Window"），也可能是已注册类的原子值（< 0x10000）
                let is_tauri = if cls_ptr > 0xFFFF {
                    wide_eq((*cs).lpszClass, "Tauri Window")
                } else {
                    cls_ptr != 0
                };
                if (*cs).hwndParent.is_null()
                    && ((*cs).style & 0x00C0_0000) != 0
                    && is_tauri
                {
                    // 保留 tao 的 WS_CAPTION/WS_THICKFRAME 风格位：DWM 只对「带框架风格」的顶层窗口给系统圆角与
                    // 窗口外阴影（改成 WS_POPUP 后阴影会消失）。标题栏区域改由子类 WM_NCCALCSIZE 收掉。
                    dev_log(format!("cbt create keep style={:#010x} atom={}", (*cs).style, cls_ptr <= 0xFFFF));
                }
            }
        }
        CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
    }

    pub fn install() -> bool {
        #[link(name = "user32")]
        extern "system" {
            fn SetWindowsHookExW(
                idhook: i32,
                lpfn: Option<unsafe extern "system" fn(i32, usize, isize) -> isize>,
                hmod: *mut c_void,
                thread_id: u32,
            ) -> *mut c_void;
            fn GetCurrentThreadId() -> u32;
            fn GetModuleHandleW(name: *const u16) -> *mut c_void;
        }
        const WH_CBT: i32 = 5;
        unsafe {
            let tid = GetCurrentThreadId();
            let mut h = SetWindowsHookExW(WH_CBT, Some(cbt_proc), std::ptr::null_mut(), tid);
            if h.is_null() {
                h = SetWindowsHookExW(WH_CBT, Some(cbt_proc), GetModuleHandleW(std::ptr::null()), tid);
            }
            let ok = !h.is_null();
            dev_log(format!("frameless_creation hook ok={} main_tid={}", ok, tid));
            ok
        }
    }
}

#[cfg(windows)]
unsafe extern "system" fn borderless_subclass(
    hwnd: *mut c_void,
    msg: u32,
    wparam: usize,
    lparam: isize,
    _id: usize,
    _refdata: usize,
) -> isize {
    #[link(name = "comctl32")]
    extern "system" {
        fn DefSubclassProc(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> isize;
    }
    #[link(name = "user32")]
    extern "system" {
        fn IsZoomed(hwnd: *mut c_void) -> i32;
        fn MonitorFromRect(rc: *const RectT, flags: u32) -> *mut c_void;
        fn GetMonitorInfoW(hmon: *mut c_void, mi: *mut MonitorInfo) -> i32;
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct RectT {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }
    #[repr(C)]
    struct MonitorInfo {
        cb_size: u32,
        rc_monitor: RectT,
        rc_work: RectT,
        dw_flags: u32,
    }
    // WM_NCCALCSIZE：客户区占满整个窗口，把标题栏占用的非客户区收掉（窗口仍是带 WS_CAPTION/WS_THICKFRAME 的
    // 框架窗口，所以 DWM 继续给系统圆角 + 窗口外阴影）；最大化时把客户区对齐到显示器工作区，不遮任务栏。
    if msg == 0x0083 {
        if wparam != 0 {
            let rc = lparam as *mut RectT; // NCCALCSIZE_PARAMS.rgrc[0] 位于偏移 0
            if !rc.is_null() && IsZoomed(hwnd) != 0 {
                let hmon = MonitorFromRect(rc, 2); // MONITOR_DEFAULTTONEAREST
                if !hmon.is_null() {
                    let mut mi = MonitorInfo {
                        cb_size: std::mem::size_of::<MonitorInfo>() as u32,
                        rc_monitor: RectT { left: 0, top: 0, right: 0, bottom: 0 },
                        rc_work: RectT { left: 0, top: 0, right: 0, bottom: 0 },
                        dw_flags: 0,
                    };
                    if GetMonitorInfoW(hmon, &mut mi) != 0 {
                        *rc = mi.rc_work;
                    }
                }
            }
        }
        return 0;
    }
    // WM_NCACTIVATE：不让 DefWindowProc 在激活/失活时重画原生标题栏（浅色系统下是一条白带 + 黑标题；
    // 真正修掉「底层垫了一层系统框」的就是这一条），直接返回 TRUE。
    if msg == 0x0086 {
        return 1;
    }
    // WM_NCPAINT：非客户区永远不画（整窗都是客户区）。关闭 DWM 非客户区渲染后，若后续框架重算再触发
    // 非客户区绘制，这里直接吃掉，避免系统补画一圈经典标题栏。
    if msg == 0x0085 {
        return 0;
    }
    // WM_NCHITTEST：整窗算客户区，避免 WS_THICKFRAME 的隐形边框抢点击/光标（拖动缩放由页面自己的热区驱动）
    if msg == 0x0084 {
        return 1; // HTCLIENT
    }
    // WM_STYLECHANGING：保证 WS_THICKFRAME 一直在（tao 对 resizable=false 的窗口会去掉它，
    // 而 DWM 只对带 WS_THICKFRAME 的顶层窗口给系统圆角 + 窗口外阴影）
    if msg == 0x007C && wparam as isize == -16 {
        #[repr(C)]
        struct StyleStruct {
            old: u32,
            new: u32,
        }
        let ss = lparam as *mut StyleStruct;
        if !ss.is_null() {
            (*ss).new |= 0x0004_0000;
        }
    }
    DefSubclassProc(hwnd, msg, wparam, lparam)
}

/// 无边框收尾：保留 tao 的框架风格位（DWM 系统圆角/阴影依赖它），装好长期拦截子类并重算一次窗口框架，
/// 让子类的 WM_NCCALCSIZE 把标题栏区域收掉。
#[cfg(windows)]
fn fix_borderless_hwnd(hwnd: *mut c_void) {
    if hwnd.is_null() {
        return;
    }
    #[link(name = "user32")]
    extern "system" {
        fn GetWindowLongPtrW(hwnd: *mut c_void, idx: i32) -> isize;
        fn SetWindowLongPtrW(hwnd: *mut c_void, idx: i32, v: isize) -> isize;
        fn SetWindowPos(hwnd: *mut c_void, after: *mut c_void, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32;
    }
    #[link(name = "comctl32")]
    extern "system" {
        fn SetWindowSubclass(
            hwnd: *mut c_void,
            proc: unsafe extern "system" fn(*mut c_void, u32, usize, isize, usize, usize) -> isize,
            uid: usize,
            refdata: usize,
        ) -> i32;
    }
    const GWL_STYLE: i32 = -16;
    unsafe {
        // DWM 只给带 WS_THICKFRAME 的框架窗口画系统圆角和外阴影；点击/缩放仍由 WM_NCHITTEST→HTCLIENT 挡掉
        let style0 = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let want0 = style0 | 0x0004_0000;
        if want0 != style0 {
            SetWindowLongPtrW(hwnd, GWL_STYLE, want0);
        }
        // 同一窗口重复调用只替换同一 uid 的子类，不会叠加；偶发失败时重试几次
        let mut sub_ok = 0;
        for _ in 0..4 {
            sub_ok = SetWindowSubclass(hwnd, borderless_subclass, 0xB201, 0);
            if sub_ok != 0 {
                break;
            }
        }
        // SWP_NOSIZE | SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED
        SetWindowPos(hwnd, std::ptr::null_mut(), 0, 0, 0, 0, 0x0001 | 0x0002 | 0x0004 | 0x0010 | 0x0020);
        dev_log(format!(
            "fix_borderless hwnd={:?} style={:#010x} sub={}",
            hwnd, GetWindowLongPtrW(hwnd, GWL_STYLE), sub_ok
        ));
    }
}

#[cfg(windows)]
fn fix_borderless_window(w: &WebviewWindow) {
    if let Ok(hwnd) = w.hwnd() {
        fix_borderless_hwnd(hwnd.0);
    }
}

/// 先把窗口停到屏幕外再显示：Chromium/WebView2 只有在窗口“可见”时才出帧（隐藏/alpha0/隐身都会被当成被遮挡而不画），
/// 停在屏幕外既能让它照常画完第一帧，用户又看不到半成品；等页面回报已绘制后再挪回目标位置一次性出现。
static PARKED_POS: std::sync::OnceLock<Mutex<std::collections::HashMap<String, (i32, i32)>>> =
    std::sync::OnceLock::new();
fn parked_pos() -> &'static Mutex<std::collections::HashMap<String, (i32, i32)>> {
    PARKED_POS.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

#[cfg(windows)]
fn park_window_offscreen(win: &WebviewWindow) {
    use windows::Win32::Foundation::{HWND, POINT, RECT};
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowRect, SetWindowPos, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
    };
    let Ok(h) = win.hwnd() else { return };
    let hwnd = HWND(h.0);
    if hwnd.0.is_null() {
        return;
    }
    unsafe {
        let mut rc = RECT::default();
        if GetWindowRect(hwnd, &mut rc).is_err() {
            return;
        }
        let w = rc.right - rc.left;
        let hh = rc.bottom - rc.top;
        // 停在“当前显示器”外侧紧邻的位置（而不是 -32000）：跨显示器会导致 DPI 变化，
        // WebView2 在挪回时会重新缩放/重排，反而跳一下。
        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut px = rc.left - 32000;
        let mut py = rc.top;
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            let m = mi.rcMonitor;
            let cands = [
                (m.right + 16, m.top),
                (m.left - w - 16, m.top),
                (m.left, m.top - hh - 16),
                (m.left, m.bottom + 16),
            ];
            for (cx, cy) in cands {
                let cpt = POINT { x: cx + w / 2, y: cy + hh / 2 };
                if MonitorFromPoint(cpt, MONITOR_DEFAULTTONEAREST) == hmon {
                    px = cx;
                    py = cy;
                    break;
                }
            }
        }
        parked_pos().lock().unwrap().insert(win.label().to_string(), (rc.left, rc.top));
        let _ = SetWindowPos(hwnd, None, px, py, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    }
}
#[cfg(not(windows))]
fn park_window_offscreen(_win: &WebviewWindow) {}

/// 把停在屏幕外的窗口挪回原定位置
#[cfg(windows)]
fn unpark_window(win: &WebviewWindow) {
    let pos = parked_pos().lock().unwrap().remove(win.label());
    if let Some((x, y)) = pos {
        if let Ok(h) = win.hwnd() {
            let hwnd = h.0;
            if !hwnd.is_null() {
                #[link(name = "user32")]
                extern "system" {
                    fn SetWindowPos(h: *mut c_void, after: *mut c_void, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32;
                }
                unsafe {
                    SetWindowPos(hwnd, std::ptr::null_mut(), x, y, 0, 0, 0x0001 | 0x0004 | 0x0010);
                }
            }
        }
    }
}
#[cfg(not(windows))]
fn unpark_window(_win: &WebviewWindow) {}

/// 窗口正停在屏幕外时，只更新它的目标位置（别把它提前挪回屏幕）
fn retarget_parked(label: &str, x: i32, y: i32) {
    let mut m = parked_pos().lock().unwrap();
    if let Some(v) = m.get_mut(label) {
        *v = (x, y);
    }
}

fn is_parked(label: &str) -> bool {
    parked_pos().lock().unwrap().contains_key(label)
}

static SHOWN_AT: std::sync::OnceLock<Mutex<std::collections::HashMap<String, std::time::Instant>>> =
    std::sync::OnceLock::new();
fn shown_at() -> &'static Mutex<std::collections::HashMap<String, std::time::Instant>> {
    SHOWN_AT.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

static PAINT_ACK: std::sync::OnceLock<Mutex<std::collections::HashMap<String, std::sync::mpsc::Sender<u64>>>> =
    std::sync::OnceLock::new();
fn paint_ack() -> &'static Mutex<std::collections::HashMap<String, std::sync::mpsc::Sender<u64>>> {
    PAINT_ACK.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// 页面在第一帧真正画出来之后调用：通知原生可以把窗口显形（解除 alpha 0）
#[tauri::command]
fn window_painted(window: WebviewWindow, seq: Option<u64>) {
    let lb = window.label().to_string();
    dev_log(format!("window_painted label={} seq={:?} t={}", lb, seq, now_ms()));
    let tx = paint_ack().lock().unwrap().get(&lb).cloned();
    if let Some(tx) = tx {
        let _ = tx.send(seq.unwrap_or(0));
    }
}

/// 等待页面回报“已绘制”（或超时兜底）后在主线程把窗口显形并补套亚克力
fn reveal_window_after_paint(app: &AppHandle, label: &str, seq: u64, timeout_ms: u64, rx: std::sync::mpsc::Receiver<u64>) {
    let a = app.clone();
    let lb = label.to_string();
    std::thread::spawn(move || {
        let t_start = now_ms();
        dev_log(format!("reveal_wait label={} seq={} t={}", lb, seq, t_start));
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
        let mut how = "timeout";
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                break;
            }
            match rx.recv_timeout(left) {
                Ok(s) if seq == 0 || s == seq => { how = "ack"; break; }
                Ok(_) => continue,
                Err(_) => break,
            }
        }
        // 弹窗：亚克力（WCA）在窗口显示后需要一小段时间才真正生效，等它生效后再挪回屏幕，
        // 否则会出现“先透明（透出后面的主窗）再磨砂”的一拍
        if dlg_is_label(&lb) {
            let shown = shown_at().lock().unwrap().get(&lb).copied();
            if let Some(t) = shown {
                let min = std::time::Duration::from_millis(240);
                let elapsed = t.elapsed();
                if elapsed < min {
                    std::thread::sleep(min - elapsed);
                }
            }
        }
        dev_log(format!("reveal_go label={} how={} wait={}ms t={}", lb, how, now_ms() - t_start, now_ms()));
        paint_ack().lock().unwrap().remove(&lb);
        shown_at().lock().unwrap().remove(&lb);
        let a2 = a.clone();
        let lb2 = lb.clone();
        let _ = a.run_on_main_thread(move || {
            if let Some(w) = a2.get_webview_window(&lb2) {
                unpark_window(&w);
                fix_borderless_window(&w);
                let dark = a2.state::<AppState>().glass_theme.lock().unwrap().as_str() != "light";
                apply_window_glass_to(&a2, &lb2, dark);
                dev_log(format!("reveal_done label={} t={}", lb2, now_ms()));
            }
        });
    });
}

/// 必须在 UI 主线程上执行显示与无边框收尾：先清样式并装好拦截子类，再 show()/set_focus()，每步后补清一次。
/// Win32 的 SetWindowLong/SetWindowSubclass 跨线程调用会失败或异步生效，所以整段投到主线程同步执行。
#[cfg(windows)]
fn show_and_settle_on_ui(app: &AppHandle, win: &WebviewWindow) {
    use std::sync::mpsc;
    let (tx, rx) = mpsc::channel::<()>();
    let w = win.clone();
    let sent = app.run_on_main_thread(move || {
        show_clean_inner(&w);
        let _ = tx.send(());
    });
    if sent.is_ok() {
        let _ = rx.recv_timeout(std::time::Duration::from_millis(1500));
    } else {
        show_clean_inner(win);
    }
}

/// 同 show_and_settle_on_ui，但先把窗口停在当前显示器外侧（隐形）再显示：
/// Chromium/WebView2 只有窗口“可见”时才出帧，停在屏幕外既能让它把首帧画好，用户又看不到半成品
#[cfg(windows)]
fn show_and_settle_on_ui_parked(app: &AppHandle, win: &WebviewWindow) {
    use std::sync::mpsc;
    let (tx, rx) = mpsc::channel::<()>();
    let w = win.clone();
    let a = app.clone();
    let sent = app.run_on_main_thread(move || {
        fix_borderless_window(&w);
        park_window_offscreen(&w);
        let _ = w.show();
        fix_borderless_window(&w);
        let _ = w.set_focus();
        fix_borderless_window(&w);
        let dark = a.state::<AppState>().glass_theme.lock().unwrap().as_str() != "light";
        apply_window_glass_to(&a, w.label(), dark);
        dev_log(format!("show_parked label={} t={}", w.label(), now_ms()));
        let _ = tx.send(());
    });
    if sent.is_ok() {
        let _ = rx.recv_timeout(std::time::Duration::from_millis(1500));
    } else {
        fix_borderless_window(win);
        park_window_offscreen(win);
        let _ = win.show();
        fix_borderless_window(win);
        let _ = win.set_focus();
    }
}

/// 显示窗口并从源头保持无边框：tao 的 show()/set_focus() 会重新套一遍带 WS_CAPTION 的窗口样式，
/// 子类会在 WM_STYLECHANGING 里拦掉标题栏位；真正的「原生标题栏重画」来自 WM_NCACTIVATE（见 borderless_subclass）。
#[cfg(windows)]
fn show_clean(win: &WebviewWindow) -> tauri::Result<()> {
    show_clean_inner(win);
    Ok(())
}

#[cfg(windows)]
fn show_clean_inner(win: &WebviewWindow) {
    fix_borderless_window(win);
    let _ = win.show();
    fix_borderless_window(win);
    let _ = win.set_focus();
    fix_borderless_window(win);
}

/// show()/聚焦之后 tao 可能还会再套一次样式，延迟补清两遍（样式位变更被拦截，无需再 hide/show）。
#[cfg(windows)]
fn schedule_borderless_refix(app: &AppHandle, label: &str) {
    let app_owned = app.clone();
    let lb = label.to_string();
    std::thread::spawn(move || {
        for ms in [220u64, 520] {
            std::thread::sleep(std::time::Duration::from_millis(ms));
            let a = app_owned.clone();
            let l = lb.clone();
            let _ = app_owned.run_on_main_thread(move || {
                if let Some(w) = a.get_webview_window(&l) {
                    fix_borderless_window(&w);
                    let dark = a.state::<AppState>().glass_theme.lock().unwrap().as_str() != "light";
                    apply_window_glass_to(&a, &l, dark);
                }
            });
        }
    });
}

#[cfg(not(windows))]
fn fix_borderless_window(_w: &WebviewWindow) {}

/// 按当前窗口位置/主题重新套用毛玻璃与圆角裁剪。
/// - 毛玻璃统一用 SetWindowCompositionAttribute(ACCENT_ENABLE_ACRYLICBLURBEHIND)：系统只负责把窗口后面的
///   桌面糊化并叠一点很淡的同色系 tint，深浅底色交给页面 CSS 的玻璃变量，透明观感才和设计稿一致
///   （DWM 的 SystemBackdrop=Acrylic 自带几乎不透明的系统 tint，叠上页面底色后看起来像实心灰块）。
/// 记录每个窗口最近一次已套用的圆角/毛玻璃几何 (w, h, maximized, dark)，避免 Resized → SetWindowRgn → Resized 自触发循环
static GLASS_GEOM_LAST: std::sync::OnceLock<Mutex<std::collections::HashMap<String, (i32, i32, bool, bool)>>> = std::sync::OnceLock::new();
fn glass_geom_map() -> &'static Mutex<std::collections::HashMap<String, (i32, i32, bool, bool)>> {
    GLASS_GEOM_LAST.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// 开发者模式里按窗口调过的 DWM 圆角偏好（label → 1=直角 / 2=标准 8px / 3=小 4px）；仅 devmode 生效。
#[cfg(windows)]
fn dev_corner_map() -> &'static Mutex<std::collections::HashMap<String, i32>> {
    static MAP: std::sync::OnceLock<Mutex<std::collections::HashMap<String, i32>>> = std::sync::OnceLock::new();
    MAP.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// - 圆角用 SetWindowRgn 裁：主窗口未最大化时四周内缩 16px 作为透明阴影边，圆角 10px（与进度小窗一致）；
///   最大化时裁满整个窗口；进度小窗与卡片等大，圆角 10px。
#[cfg(windows)]
fn apply_window_glass_to(app: &AppHandle, label: &str, dark: bool) {
    let Some(w) = app.get_webview_window(label) else { return };
    let Ok(hwnd) = w.hwnd() else { return };
    if hwnd.0.is_null() {
        return;
    }
    #[repr(C)]
    struct RectT {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }
    #[repr(C)]
    struct AccentPolicy {
        accent_state: u32,
        accent_flags: u32,
        gradient_color: u32,
        animation_id: u32,
    }
    #[repr(C)]
    struct WindowCompositionAttribData {
        attrib: u32,
        data: *mut c_void,
        size_of_data: usize,
    }
    #[link(name = "user32")]
    extern "system" {
        fn GetWindowRect(hwnd: *mut c_void, rect: *mut RectT) -> i32;
        fn IsWindowVisible(hwnd: *mut c_void) -> i32;
        fn SetWindowRgn(hwnd: *mut c_void, rgn: *mut c_void, redraw: i32) -> i32;
        fn SetWindowCompositionAttribute(
            hwnd: *mut c_void,
            data: *mut WindowCompositionAttribData,
        ) -> i32;
    }
    #[link(name = "gdi32")]
    extern "system" {
        fn CreateRoundRectRgn(
            x1: i32,
            y1: i32,
            x2: i32,
            y2: i32,
            w: i32,
            h: i32,
        ) -> *mut c_void;
    }
    let scale = w.scale_factor().unwrap_or(1.0).max(1.0);
    let maximized = w.is_maximized().unwrap_or(false);
    unsafe {
        let mut rc = RectT { left: 0, top: 0, right: 0, bottom: 0 };
        if GetWindowRect(hwnd.0, &mut rc) != 0 {
            let ww = (rc.right - rc.left).max(1);
            let hh = (rc.bottom - rc.top).max(1);
            // 阴影边统一为 0：WCA 亚克力会铺满整个窗口矩形、不跟随 Region 裁切，
            // 之前主窗四周留 16px「透明阴影边」时会被亚克力填成一圈硬边矩形色带。
            // 现在窗口矩形本身就是圆角卡片，由系统 DWM 负责窗口外阴影。
            let (inset, radius): (f64, f64) = if label == "main" {
                if maximized {
                    (0.0, 0.0)
                } else {
                    (0.0, 10.0 * scale)
                }
            } else if dlg_is_label(label) {
                (0.0, 14.0 * scale)
            } else {
                (0.0, 10.0 * scale)
            };
            // 圆角：WCA 亚克力永远铺满整个窗口矩形、不跟随 SetWindowRgn，但 Win11 的 DWM 圆角偏好
            // (DWMWA_WINDOW_CORNER_PREFERENCE) 会把窗口连同亚克力底一起裁成圆角并保留系统阴影，实测有效。
            // 系统只给三档：1=DONOTROUND（直角）/ 2=ROUND（8px）/ 3=ROUNDSMALL（4px），连续半径做不到；
            // 开发者模式按 rd 在这三档间切（见 window_shape_lab），页面外框圆角与之取同一档 → 始终只有一层圆角。
            // 主窗最大化时取消圆角（贴满屏幕），其余时候读 dev 偏好，默认 ROUND。
            let _ = (inset, radius, ww, hh, scale);
            {
                use windows::Win32::Foundation::HWND;
                use windows::Win32::Graphics::Dwm::{
                    DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE,
                };
                let pref: i32 = if label == "main" && maximized {
                    1
                } else if cfg!(feature = "devmode") {
                    dev_corner_map().lock().unwrap().get(label).copied().unwrap_or(3)
                } else {
                    // 默认 ROUNDSMALL（4px 小圆角）：实测圆角与系统外阴影观感最平衡（圆角越小系统投影越收敛）
                    3
                };
                let hr = DwmSetWindowAttribute(
                    HWND(hwnd.0),
                    DWMWA_WINDOW_CORNER_PREFERENCE,
                    &pref as *const i32 as *const core::ffi::c_void,
                    std::mem::size_of::<i32>() as u32,
                );
                if let Err(e) = hr {
                    dev_log(format!("dwm corner pref err {:?}", e.code()));
                }
                // 注意：不要设 DWMWA_NCRENDERING_POLICY=DISABLED —— Win11 实测它会连同圆角与系统外阴影一起干掉
                // （而且只在窗口已可见时生效，导致切主题后部分窗口圆角/阴影突然消失）。系统外阴影保持默认。
            }
        }
        // GradientColor 0xAABBGGRR：tint 的颜色 + 不透明度（alpha）控制系统亚克力的着色与透明度。
        let custom_tint: Option<u32> = app
            .try_state::<AppState>()
            .and_then(|st| *st.glass_custom.lock().unwrap())
            .map(|(r, g, b, a)| ((a as u32) << 24) | ((b as u32) << 16) | ((g as u32) << 8) | (r as u32));
        let tint: u32 = custom_tint.unwrap_or_else(|| if dark { 0x66_18_16_15 } else { 0x66_FB_FC_FD });
        let mut policy = AccentPolicy {
            accent_state: 4, // ACCENT_ENABLE_ACRYLICBLURBEHIND
            // 关键：flags 不能带 0x2。带 0x2 时系统把亚克力底锁成近乎不透明的纯 tint 色（实测 GradientColor
            // 的 alpha 0x00~0xFF 完全无效，浅色永远是 ~249 白）；flags=0 时 alpha 才真正生效（0x00→透明、0xFF→实色，
            // 中间线性，背景模糊保留），窗口亚克力的透明度才可调。
            accent_flags: 0,
            gradient_color: tint,
            animation_id: 0,
        };
        let mut data = WindowCompositionAttribData {
            attrib: 19, // WCA_ACCENT_POLICY
            data: &mut policy as *mut AccentPolicy as *mut c_void,
            size_of_data: std::mem::size_of::<AccentPolicy>(),
        };
        let _ = SetWindowCompositionAttribute(hwnd.0, &mut data);
    }
}

#[cfg(not(windows))]
fn apply_window_glass_to(_app: &AppHandle, _label: &str, _dark: bool) {}

/// 前端切换深浅主题时同步两扇窗口的毛玻璃明暗
#[tauri::command]
fn set_window_theme(app: AppHandle, state: State<AppState>, theme: String) {
    let dark = theme != "light";
    *state.glass_theme.lock().unwrap() = theme.clone();
    apply_window_glass_to(&app, "main", dark);
    apply_window_glass_to(&app, "dlg", dark);
    apply_window_glass_to(&app, "dlg-sub", dark);
    apply_window_glass_to(&app, "menulab", dark);
    apply_window_glass_to(&app, "menupop", dark);
    apply_window_glass_to(&app, "menupop2", dark);
    if app.get_webview_window("errwin").is_some() {
        apply_window_glass_to(&app, "errwin", dark);
        let _ = app.emit_to("errwin", "app-theme", theme.clone());
    }
    let _ = app.emit_to("dlg", "app-theme", theme.clone());
    let _ = app.emit_to("dlg-sub", "app-theme", theme.clone());
    let _ = app.emit_to("menulab", "app-theme", theme.clone());
    let labels: Vec<String> = state.tasks.lock().unwrap().keys().cloned().collect();
    for label in labels {
        apply_window_glass_to(&app, &label, dark);
        // 正在进行的进度小窗也要把页面主题切过去：只换亚克力明暗而页面仍用深色底会变成一块灰窗
        let _ = app.emit_to(&label, "app-theme", theme.clone());
    }
}

/// 调参面板：把菜单参数/面板开关状态广播给全部窗口（主窗、设置窗、二级弹窗、进度窗），
/// 让所有窗口里的下拉菜单、右键菜单实时套用同一组磨砂参数，并在调参期间暂停 1 秒自动收起。
/// 调参面板：打开/聚焦独立的可拖动调参小窗口（label = "menulab"）。
#[tauri::command]
async fn menu_lab_open_window(app: AppHandle, state: State<'_, AppState>, toggle: Option<bool>) -> Result<(), String> {
    if !cfg!(feature = "devmode") {
        return Err("开发者模式未启用".into());
    }
    let do_toggle = toggle.unwrap_or(false);
    if let Some(win) = app.get_webview_window("menulab") {
        let vis = win.is_visible().unwrap_or(false);
        if do_toggle && vis {
            let _ = win.hide();
            let _ = app.emit("menu-lab-sync", serde_json::json!({ "kind": "state", "active": false }));
        } else {
            let _ = win.unminimize();
            let _ = win.show();
            let _ = win.set_focus();
            let _ = app.emit("menu-lab-sync", serde_json::json!({ "kind": "state", "active": true }));
        }
        return Ok(());
    }
    let mut wb = WebviewWindowBuilder::new(&app, "menulab", WebviewUrl::App("menulab.html".into()))
        .title("开发者模式")
        .inner_size(430.0, 800.0)
        .min_inner_size(380.0, 480.0)
        .resizable(true)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .visible(false);
    if let Some(dir) = &state.dev_data_dir {
        wb = wb.data_directory(PathBuf::from(dir));
    }
    dev_log("devmode_open: before build");
    let win = wb.build().map_err(|e| format!("创建调参窗口失败：{}", e))?;
    dev_log("devmode_open: built");
    let _ = app.emit("menu-lab-sync", serde_json::json!({ "kind": "state", "active": true }));
    let scale = win.scale_factor().unwrap_or(1.0).max(1.0);
    if scale > 1.01 {
        let _ = win.set_size(tauri::PhysicalSize::new((430.0 * scale).round() as u32, (800.0 * scale).round() as u32));
    }
    if let Some(m) = app.get_webview_window("main") {
        if let (Ok(mpos), Ok(msz), Ok(sz)) = (m.outer_position(), m.outer_size(), win.outer_size()) {
            let nx = mpos.x + msz.width as i32 - sz.width as i32 - 28;
            let ny = mpos.y + 18;
            let _ = win.set_position(tauri::PhysicalPosition::new(nx.max(mpos.x + 20), ny));
        }
    }
    apply_window_icon(&app, "menulab");
    fix_borderless_window(&win);
    let dark_now = state.glass_theme.lock().unwrap().as_str() != "light";
    apply_window_glass_to(&app, "menulab", dark_now);
    #[cfg(windows)]
    show_and_settle_on_ui(&app, &win);
    #[cfg(not(windows))]
    {
        let _ = win.show();
        let _ = win.set_focus();
    }
    schedule_borderless_refix(&app, "menulab");
    let app_ev = app.clone();
    win.on_window_event(move |ev| {
        if matches!(ev, tauri::WindowEvent::Destroyed) {
            let _ = app_ev.emit("menu-lab-sync", serde_json::json!({ "kind": "state", "active": false }));
        }
    });
    Ok(())
}

/// 用 Win32 ShowWindow(SW_SHOWNOACTIVATE) 显示：tao 的 show() 会顺带 set_focus，即使窗口带
/// WS_EX_NOACTIVATE 也会把键盘焦点从主窗 webview 抢走（主窗触发 window.blur → 右键菜单立刻被关）。
#[cfg(windows)]
fn raw_show_window(win: &WebviewWindow, cmd: i32) {
    if let Ok(hwnd) = win.hwnd() {
        let h = hwnd.0;
        if !h.is_null() {
            #[link(name = "user32")]
            extern "system" {
                fn ShowWindow(hwnd: *mut c_void, cmd: i32) -> i32;
            }
            unsafe {
                ShowWindow(h, cmd);
            }
        }
    }
}

/// 宿主窗口用 Win32 直接显示/隐藏（绕开 tao 的 visible 状态：raw show 后 tao 仍以为不可见，
/// 它自己的 hide() 就不会真的收起窗口）。
#[cfg(windows)]
fn show_no_activate(win: &WebviewWindow) {
    raw_show_window(win, 4); // SW_SHOWNOACTIVATE
}

/// 宿主菜单窗口必须不抢焦点：激活就会让主窗触发 window.blur → 右键菜单被立刻关掉。
#[cfg(windows)]
fn set_no_activate(win: &WebviewWindow) {
    if let Ok(hwnd) = win.hwnd() {
        let h = hwnd.0;
        if !h.is_null() {
            #[link(name = "user32")]
            extern "system" {
                fn GetWindowLongPtrW(hwnd: *mut c_void, idx: i32) -> isize;
                fn SetWindowLongPtrW(hwnd: *mut c_void, idx: i32, v: isize) -> isize;
            }
            const GWL_EXSTYLE: i32 = -20;
            const WS_EX_NOACTIVATE: isize = 0x0800_0000;
            unsafe {
                let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
                if ex & WS_EX_NOACTIVATE == 0 {
                    SetWindowLongPtrW(h, GWL_EXSTYLE, ex | WS_EX_NOACTIVATE);
                }
            }
        }
    }
}

/// 宿主菜单窗口的子窗口（WebView2 的 Chrome_WidgetWin）默认会吃掉点击并激活自己，
/// 导致主窗收到 blur → 主窗的 blur 监听把右键菜单直接关掉（点击菜单项毫无反应）。
/// 给宿主窗口整棵子树设 WS_EX_NOACTIVATE 并拦 WM_MOUSEACTIVATE 返回 MA_NOACTIVATE，点击不再抢激活。
#[cfg(windows)]
unsafe extern "system" fn menu_noactivate_child(
    hwnd: *mut c_void,
    msg: u32,
    wparam: usize,
    lparam: isize,
    _id: usize,
    _refdata: usize,
) -> isize {
    #[link(name = "comctl32")]
    extern "system" {
        fn DefSubclassProc(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> isize;
    }
    if msg == 0x0021 {
        return 3; // WM_MOUSEACTIVATE → MA_NOACTIVATE
    }
    DefSubclassProc(hwnd, msg, wparam, lparam)
}

#[cfg(windows)]
fn suppress_host_activate(win: &WebviewWindow) {
    let Ok(hwnd) = win.hwnd() else { return };
    let top = hwnd.0;
    if top.is_null() {
        return;
    }
    #[link(name = "user32")]
    extern "system" {
        fn EnumChildWindows(
            parent: *mut c_void,
            cb: Option<unsafe extern "system" fn(*mut c_void, isize) -> i32>,
            lparam: isize,
        ) -> i32;
    }
    unsafe extern "system" fn each(child: *mut c_void, _lp: isize) -> i32 {
        #[link(name = "user32")]
        extern "system" {
            fn GetWindowLongPtrW(hwnd: *mut c_void, idx: i32) -> isize;
            fn SetWindowLongPtrW(hwnd: *mut c_void, idx: i32, v: isize) -> isize;
        }
        #[link(name = "comctl32")]
        extern "system" {
            fn SetWindowSubclass(
                hwnd: *mut c_void,
                proc: unsafe extern "system" fn(*mut c_void, u32, usize, isize, usize, usize) -> isize,
                id: usize,
                refdata: usize,
            ) -> i32;
        }
        const GWL_EXSTYLE: i32 = -20;
        const WS_EX_NOACTIVATE: isize = 0x0800_0000;
        let ex = unsafe { GetWindowLongPtrW(child, GWL_EXSTYLE) };
        if ex & WS_EX_NOACTIVATE == 0 {
            unsafe { SetWindowLongPtrW(child, GWL_EXSTYLE, ex | WS_EX_NOACTIVATE) };
        }
        unsafe {
            let _ = SetWindowSubclass(child, menu_noactivate_child, 0xB203, 0);
        }
        1
    }
    unsafe {
        let _ = EnumChildWindows(top, Some(each), 0);
    }
}

/// 在 UI 主线程里把宿主窗口按无边框方式显示出来（不抢焦点）。
#[cfg(windows)]
fn menu_host_show_clean(app: &AppHandle, win: &WebviewWindow, label: &str, dark: bool) {
    use std::sync::mpsc;
    let (tx, rx) = mpsc::channel::<()>();
    let w = win.clone();
    let a = app.clone();
    let lb = label.to_string();
    let sent = app.run_on_main_thread(move || {
        set_no_activate(&w);
        fix_borderless_window(&w);
        // 先套亚克力再显示：显示后立刻补一次。否则窗口先以“无磨砂”的样子露出来，文字先到、磨砂晚一拍才出现
        apply_window_glass_to(&a, &lb, dark);
        park_window_offscreen(&w);
        show_no_activate(&w);
        fix_borderless_window(&w);
        apply_window_glass_to(&a, &lb, dark);
        suppress_host_activate(&w);
        let _ = tx.send(());
    });
    if sent.is_ok() {
        let _ = rx.recv_timeout(std::time::Duration::from_millis(1500));
    }
}

fn menu_glass_default() -> bool {
    true
}

#[derive(Clone, serde::Serialize, serde::Deserialize, Default)]
struct MenuHostPayload {
    #[serde(default)]
    slot: u8,
    #[serde(default)]
    seq: u64,
    visible: bool,
    from: String,
    theme: String,
    #[serde(default = "menu_glass_default")]
    glass: bool,
    html: String,
}

static MENU_HOST_STATE: std::sync::OnceLock<
    Mutex<std::collections::HashMap<u8, MenuHostPayload>>,
> = std::sync::OnceLock::new();

fn menu_host_map() -> &'static Mutex<std::collections::HashMap<u8, MenuHostPayload>> {
    MENU_HOST_STATE.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

static MENU_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
static MENU_RENDER_ACK: std::sync::OnceLock<
    Mutex<std::collections::HashMap<u8, std::sync::mpsc::Sender<u64>>>,
> = std::sync::OnceLock::new();

fn menu_render_ack() -> &'static Mutex<std::collections::HashMap<u8, std::sync::mpsc::Sender<u64>>> {
    MENU_RENDER_ACK.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// 原生亚克力菜单宿主：把菜单 HTML 显示在独立的系统亚克力窗口里（与设置/关联弹窗一致的模糊方式）。
/// slot = 1 主菜单窗口 menupop，slot = 2 二级子菜单窗口 menupop2。
#[tauri::command]
async fn menu_pop_present(
    app: AppHandle,
    state: State<'_, AppState>,
    slot: Option<u8>,
    from: String,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    html: String,
    theme: String,
    glass: Option<bool>,
    soft: Option<bool>,
) -> Result<(), String> {
    let slot = slot.unwrap_or(1);
    let label = if slot == 2 { "menupop2" } else { "menupop" };
    let was_visible = menu_host_map()
        .lock()
        .unwrap()
        .get(&slot)
        .map(|p| p.visible)
        .unwrap_or(false);
    // soft：菜单已经开着，只是同一位置/尺寸原地刷新内容（勾选后换对勾）。不隐藏、不重新显形，避免整块菜单闪一下
    let soft = soft.unwrap_or(false) && was_visible;
    let seq = MENU_SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    {
        let mut m = menu_host_map().lock().unwrap();
        m.insert(slot, MenuHostPayload {
            slot,
            seq,
            visible: true,
            from: from.clone(),
            theme: theme.clone(),
            glass: glass.unwrap_or(true),
            html: html.clone(),
        });
    }
    let dark = theme != "light";
    let win = if let Some(w) = app.get_webview_window(label) {
        w
    } else {
        let mut wb = WebviewWindowBuilder::new(
            &app,
            label,
            WebviewUrl::App(format!("menupop.html?slot={}", slot).into()),
        )
        .title("")
        .inner_size(w.max(1.0), h.max(1.0))
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .focused(false)
        .visible(false);
        if let Some(dir) = &state.dev_data_dir {
            wb = wb.data_directory(PathBuf::from(dir));
        }
        dev_log(format!("menu_pop_present: build {}", label));
        let w = wb.build().map_err(|e| format!("创建菜单窗口失败：{}", e))?;
        apply_window_glass_to(&app, label, dark);
        #[cfg(windows)]
        fix_borderless_window(&w);
        w
    };
    // 菜单已开着（例如菜单栏悬停切到另一个根菜单 / 勾选后刷新）：先藏起来再换内容与几何，
    // 否则旧菜单会先跟着窗口挪到新位置新尺寸，看起来像“跳了一下”
    if was_visible && !soft {
        #[cfg(windows)]
        raw_show_window(&win, 0);
        #[cfg(not(windows))]
        let _ = win.hide();
    }
    // 按来源窗口（主窗 / 设置弹窗等）的屏幕位置换算成物理像素
    let src = app
        .get_webview_window(&from)
        .or_else(|| app.get_webview_window("main"));
    let (scale, origin) = match src.as_ref() {
        Some(sw) => (
            sw.scale_factor().unwrap_or(1.0).max(1.0),
            sw.outer_position().unwrap_or(tauri::PhysicalPosition::new(0, 0)),
        ),
        None => (1.0, tauri::PhysicalPosition::new(0, 0)),
    };
    let px = origin.x + (x * scale).round() as i32;
    let py = origin.y + (y * scale).round() as i32;
    let pw = ((w * scale).ceil() as u32).max(1);
    let ph = ((h * scale).ceil() as u32).max(1);
    let _ = win.set_size(tauri::PhysicalSize::new(pw, ph));
    let _ = win.set_position(tauri::PhysicalPosition::new(px, py));
    let still = menu_host_map()
        .lock()
        .unwrap()
        .get(&slot)
        .map(|p| p.visible)
        .unwrap_or(false);
    if !still {
        return Ok(());
    }
    // 先把菜单内容推到宿主页，等它完成排版（menu_pop_rendered 回报）后再显示窗口：
    // 窗口一出现就是最终位置 + 最终尺寸 + 完整菜单，不会先露一个空白磨砂框再蹦出文字
    let (tx, rx) = std::sync::mpsc::channel::<u64>();
    menu_render_ack().lock().unwrap().insert(slot, tx);
    let payload = menu_host_map().lock().unwrap().get(&slot).cloned();
    if let Some(pl) = payload {
        let _ = app.emit_to(label, "menu-pop-render", pl);
    }
    let wait_ms = if soft { 120u64 } else if was_visible { 220u64 } else { 400u64 };
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(wait_ms);
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            break;
        }
        match rx.recv_timeout(left) {
            Ok(s) if s == seq => break,
            Ok(_) => continue,
            Err(_) => break,
        }
    }
    menu_render_ack().lock().unwrap().remove(&slot);
    let still = menu_host_map()
        .lock()
        .unwrap()
        .get(&slot)
        .map(|p| p.visible)
        .unwrap_or(false);
    if !still {
        return Ok(());
    }
    if soft {
        return Ok(());
    }
    /* 先以 alpha 0 “隐形”显示，宿主页画出第一帧后（window_painted）再显形：窗口出现即带完整菜单，不露空白磨砂框 */
    let (ptx, prx) = std::sync::mpsc::channel::<u64>();
    paint_ack().lock().unwrap().insert(label.to_string(), ptx);
    #[cfg(windows)]
    menu_host_show_clean(&app, &win, label, dark);
    #[cfg(not(windows))]
    {
        apply_window_glass_to(&app, label, dark);
        let _ = win.show();
    }
    reveal_window_after_paint(&app, label, seq, 220, prx);
    schedule_borderless_refix(&app, label);
    Ok(())
}

#[tauri::command]
fn menu_pop_rendered(slot: Option<u8>, seq: Option<u64>) {
    let slot = slot.unwrap_or(1);
    let tx = menu_render_ack().lock().unwrap().get(&slot).cloned();
    if let Some(tx) = tx {
        let _ = tx.send(seq.unwrap_or(0));
    }
}

#[tauri::command]
async fn menu_pop_warm(app: AppHandle, state: State<'_, AppState>, slot: Option<u8>) -> Result<(), String> {
    let slot = slot.unwrap_or(1);
    let label = if slot == 2 { "menupop2" } else { "menupop" };
    if app.get_webview_window(label).is_some() {
        return Ok(());
    }
    let mut wb = WebviewWindowBuilder::new(
        &app,
        label,
        WebviewUrl::App(format!("menupop.html?slot={}", slot).into()),
    )
    .title("")
    .inner_size(2.0, 2.0)
    .decorations(false)
    .transparent(true)
    .shadow(false)
    .always_on_top(true)
    .skip_taskbar(true)
    .resizable(false)
    .focused(false)
    .visible(false);
    if let Some(dir) = &state.dev_data_dir {
        wb = wb.data_directory(PathBuf::from(dir));
    }
    let win = wb.build().map_err(|e| format!("预创建菜单窗口失败：{}", e))?;
    let dark = state.glass_theme.lock().unwrap().as_str() != "light";
    #[cfg(windows)]
    {
        let w = win.clone();
        let a = app.clone();
        let lb = label.to_string();
        let _ = app.run_on_main_thread(move || {
            set_no_activate(&w);
            fix_borderless_window(&w);
            apply_window_glass_to(&a, &lb, dark);
            suppress_host_activate(&w);
        });
    }
    #[cfg(not(windows))]
    {
        apply_window_glass_to(&app, label, dark);
    }
    Ok(())
}

#[tauri::command]
fn menu_pop_hide(app: AppHandle, slot: Option<u8>) {
    let slot = slot.unwrap_or(1);
    let label = if slot == 2 { "menupop2" } else { "menupop" };
    if let Some(p) = menu_host_map().lock().unwrap().get_mut(&slot) {
        p.visible = false;
    }
    menu_render_ack().lock().unwrap().remove(&slot);
    if let Some(w) = app.get_webview_window(label) {
        #[cfg(windows)]
        raw_show_window(&w, 0); // SW_HIDE
        #[cfg(not(windows))]
        let _ = w.hide();
    }
    let _ = app.emit_to(label, "menu-pop-clear", serde_json::json!({ "slot": slot }));
}

#[tauri::command]
fn menu_pop_state(slot: Option<u8>) -> Option<MenuHostPayload> {
    let slot = slot.unwrap_or(1);
    menu_host_map().lock().unwrap().get(&slot).cloned()
}

#[tauri::command]
fn menu_pop_event(app: AppHandle, slot: Option<u8>, kind: String, idx: Option<i64>) {
    let slot = slot.unwrap_or(1);
    let from = menu_host_map()
        .lock()
        .unwrap()
        .get(&slot)
        .map(|p| p.from.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "main".to_string());
    let _ = app.emit_to(
        &from,
        "menu-pop-event",
        serde_json::json!({ "slot": slot, "kind": kind, "idx": idx.unwrap_or(-1) }),
    );
}

/// 当前构建是否包含开发者模式（推 GitHub 的发布包会剔除，源码仓库保留）
#[tauri::command]
fn devmode_enabled() -> bool {
    cfg!(feature = "devmode")
}

#[tauri::command]
fn menu_lab_broadcast(app: AppHandle, payload: serde_json::Value) {
    if !cfg!(feature = "devmode") {
        return;
    }
    let _ = app.emit("menu-lab-sync", payload);
}

fn devmode_window_item(label: &str, title: &str, exists: bool, visible: bool) -> serde_json::Value {
    serde_json::json!({
        "label": label,
        "title": title,
        "exists": exists,
        "visible": visible,
    })
}

/// 开发者模式：列出所有可调试的窗口（大窗 + 小窗：主窗 / 设置等弹窗 / 二级弹窗 / 进度小窗 / 菜单宿主小窗）
#[tauri::command]
fn menu_lab_windows(app: AppHandle) -> Vec<serde_json::Value> {
    if !cfg!(feature = "devmode") {
        return Vec::new();
    }
    let all: Vec<String> = app.webview_windows().into_keys().collect();
    let has = |l: &str| all.iter().any(|x| x == l);
    let vis = |l: &str| {
        app.get_webview_window(l)
            .map(|w| w.is_visible().unwrap_or(false))
            .unwrap_or(false)
    };
    let progress: Vec<String> = all.iter().filter(|l| l.starts_with("progress-")).cloned().collect();
    let mut list: Vec<serde_json::Value> = vec![
        devmode_window_item("main", "主窗口", has("main"), vis("main")),
        devmode_window_item("dlg", "弹窗窗口（设置 / 提示等）", has("dlg"), vis("dlg")),
        devmode_window_item("dlg-sub", "二级弹窗（文件关联等）", has("dlg-sub"), vis("dlg-sub")),
        devmode_window_item(
            "progress",
            "进度小窗（progress-N）",
            !progress.is_empty(),
            progress.iter().any(|l| vis(l)),
        ),
        devmode_window_item("errwin", "错误弹窗（错误 / 提示小窗）", has("errwin"), vis("errwin")),
        devmode_window_item("menupop", "菜单小窗 1（主菜单 / 右键菜单）", has("menupop"), vis("menupop")),
        devmode_window_item("menupop2", "菜单小窗 2（子菜单）", has("menupop2"), vis("menupop2")),
    ];
    // 其它尚未归类的新窗口也一并列出，方便调试
    for l in &all {
        if matches!(l.as_str(), "main" | "dlg" | "dlg-sub" | "menulab" | "errwin")
            || l.starts_with("progress-")
            || l.starts_with("menupop")
        {
            continue;
        }
        list.push(devmode_window_item(l.as_str(), &format!("窗口 ({})", l), true, vis(l)));
    }
    list
}

/// 开发者模式：把指定窗口提到前台（菜单宿主小窗只负责弹菜单，不参与置前；返回是否成功）
#[tauri::command]
fn menu_lab_focus_window(app: AppHandle, label: String) -> bool {
    if !cfg!(feature = "devmode") {
        return false;
    }
    let target = if label == "progress" {
        let all: Vec<String> = app.webview_windows().into_keys().collect();
        match all.into_iter().find(|l| l.starts_with("progress-")) {
            Some(l) => l,
            None => return false,
        }
    } else {
        label
    };
    if target.starts_with("menupop") || target == "menulab" {
        return false;
    }
    let Some(w) = app.get_webview_window(&target) else { return false };
    if !w.is_visible().unwrap_or(false) {
        return false;
    }
    let _ = w.unminimize();
    let _ = w.show();
    let _ = w.set_focus();
    true
}

/// 开发者模式：弹出一个进度小窗（压缩进度示例）。已有可见的进度小窗时直接置前；
/// 否则新建一个示例任务进度窗并由后台线程模拟进度推进，方便单独调进度小窗的磨砂参数。
#[tauri::command]
async fn menu_lab_demo_progress(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<String, String> {
    if !cfg!(feature = "devmode") {
        return Err("开发者模式未启用".into());
    }
    let existing: Vec<String> = app
        .webview_windows()
        .into_keys()
        .filter(|l| l.starts_with("progress-"))
        .collect();
    for l in existing {
        if let Some(w) = app.get_webview_window(&l) {
            if w.is_visible().unwrap_or(false) {
                let _ = w.unminimize();
                let _ = w.show();
                let _ = w.set_focus();
                return Ok(l);
            }
        }
    }
    let dark = state.glass_theme.lock().unwrap().as_str() != "light";
    let init = serde_json::json!({
        "kind": "compress",
        "sub": "示例任务：正在压缩 3 个文件",
        "dest": "D:\\BunnyZip 演示\\示例压缩包.zip",
        "theme": if dark { "dark" } else { "light" },
    });
    let label = progress_open(app.clone(), state, init).await?;
    let app2 = app.clone();
    let lbl = label.clone();
    std::thread::spawn(move || {
        let total: u64 = 128 * 1024 * 1024;
        let files = ["设计稿.psd", "项目文档.docx", "演示视频.mp4"];
        let mut pct = 6.0f64;
        let mut tick: u32 = 0;
        loop {
            std::thread::sleep(std::time::Duration::from_millis(260));
            let task = {
                let st = app2.state::<AppState>();
                let m = st.tasks.lock().unwrap();
                m.get(&lbl).cloned()
            };
            let Some(t) = task else { break };
            if t.cancel.load(Ordering::Relaxed) {
                let _ = app2.emit_to(
                    &lbl,
                    "progress-result",
                    serde_json::json!({
                        "ok": false,
                        "title": "已取消",
                        "sub": "示例任务已取消（开发者模式预览）",
                        "detail": "",
                    }),
                );
                break;
            }
            if pct >= 88.0 {
                // 停在 88% 保持“进行中”外观，方便边看边调磨砂参数
                break;
            }
            pct = (pct + 1.7).min(88.0);
            tick += 1;
            let done = (total as f64 * pct / 100.0) as u64;
            let cur = files[(tick as usize / 8) % files.len()];
            let _ = app2.emit_to(
                &lbl,
                "compress-progress",
                serde_json::json!({
                    "done": done,
                    "total": total,
                    "current": cur,
                    "cur_size": 2_800_000u64,
                    "out": (done as f64 * 0.68) as u64,
                    "force": false,
                }),
            );
        }
    });
    Ok(label)
}

/// 开发者模式：弹出错误小窗示例（A 组「磁盘空间不足」），方便单独调错误小窗的磨砂参数
#[tauri::command]
async fn menu_lab_demo_error(
    app: AppHandle,
    state: State<'_, AppState>,
    kind: Option<String>,
) -> Result<String, String> {
    if !cfg!(feature = "devmode") {
        return Err("开发者模式未启用".into());
    }
    let dark = state.glass_theme.lock().unwrap().as_str() != "light";
    let gb: u64 = 1024 * 1024 * 1024;
    let mb: u64 = 1024 * 1024;
    let theme = if dark { "dark" } else { "light" };
    let kind = kind.unwrap_or_else(|| "space".to_string());
    let payload = match kind.as_str() {
        "fat32" => serde_json::json!({
            "kind": "fat32",
            "dest": "E:\\移动硬盘\\项目资料",
            "files": [
                { "name": "纪录片原片_4K.mov", "size": 12 * gb + 640 * mb },
                { "name": "系统镜像_2026.iso", "size": 5 * gb + 820 * mb },
                { "name": "项目备份_全量.tibx", "size": 6 * gb + 210 * mb },
                { "name": "设计源文件归档.psd", "size": 4 * gb + 380 * mb },
                { "name": "现场多机位素材.mxf", "size": 8 * gb + 120 * mb },
                { "name": "数据库快照.bak", "size": 4 * gb + 72 * mb },
            ],
            "msg": "文件超过目标磁盘的大小上限",
            "theme": theme,
        }),
        "noperm" => serde_json::json!({
            "kind": "noperm",
            "dest": "C:\\Program Files\\BunnyZip",
            "msg": "没有写入权限",
            "theme": theme,
        }),
        "nodest" => serde_json::json!({
            "kind": "nodest",
            "dest": "F:\\备份\\项目资料",
            "msg": "目标位置不可用",
            "theme": theme,
        }),
        "missing_volume" => serde_json::json!({
            "kind": "missing_volume",
            "path": "D:\\Downloads\\项目资料\\设计归档.7z.002",
            "missing": "设计归档.7z.001",
            "msg": "缺少分卷 设计归档.7z.001",
            "theme": theme,
        }),
        "openfail" => serde_json::json!({
            "kind": "openfail",
            "path": "D:\\Downloads\\项目资料\\设计归档.zip",
            "name": "设计归档.zip",
            "meta": "7z · 归档头部损坏，无法读取文件列表",
            "msg": "无法打开这个压缩包",
            "theme": theme,
        }),
        _ => serde_json::json!({
            "kind": "space",
            "dest": "D:\\Downloads\\项目资料",
            "need": 6 * gb + 200 * mb,
            "free": 3 * gb + 200 * mb,
            "lack": 3 * gb,
            "msg": "目标磁盘空间不足",
            "theme": theme,
        }),
    };
    error_open(app, state, payload).await?;
    Ok("errwin".into())
}

/// 开发者模式：实时设置/恢复所有独立窗口的系统亚克力底色（RGB + 不透明度 A）。
/// 一次调用即应用到主窗、弹窗、二级弹窗、菜单小窗和当前所有进度窗，后续窗口重建/切主题也保持该预览值。
#[tauri::command]
fn window_glass_lab(app: AppHandle, state: State<AppState>, r: u8, g: u8, b: u8, a: f64, enabled: bool) {
    if !cfg!(feature = "devmode") {
        return;
    }
    let a8 = (a.clamp(0.0, 1.0) * 255.0).round() as u8;
    *state.glass_custom.lock().unwrap() = if enabled { Some((r, g, b, a8)) } else { None };
    let dark = state.glass_theme.lock().unwrap().as_str() != "light";
    for l in ["main", "dlg", "dlg-sub", "menupop", "menupop2", "errwin"] {
        apply_window_glass_to(&app, l, dark);
    }
    let labels: Vec<String> = state.tasks.lock().unwrap().keys().cloned().collect();
    for label in labels {
        apply_window_glass_to(&app, &label, dark);
    }
}

/// 开发者模式：按窗口设置 DWM 圆角档位（0=直角 / 4=小圆角 4px / 8=标准圆角 8px；系统只支持这三档）。
/// 前景页面外框圆角会吸附到同一档，窗口轮廓只保留 DWM 这一层，不再出现页面圆角 + 系统圆角两层弧线。
#[tauri::command]
fn window_shape_lab(app: AppHandle, label: Option<String>, rd: Option<f64>) {
    if !cfg!(feature = "devmode") {
        return;
    }
    let label = label.unwrap_or_else(|| "main".to_string());
    let r = rd.unwrap_or(4.0);
    // DWMWCP_DONOTROUND=1 / DWMWCP_ROUND=2（8px）/ DWMWCP_ROUNDSMALL=3（4px）
    let pref: i32 = if r < 2.0 { 1 } else if r < 6.0 { 3 } else { 2 };
    #[cfg(windows)]
    {
        dev_corner_map().lock().unwrap().insert(label.clone(), pref);
        if let Some(w) = app.get_webview_window(&label) {
            if let Ok(hwnd) = w.hwnd() {
                if !hwnd.0.is_null() {
                    use windows::Win32::Foundation::HWND;
                    use windows::Win32::Graphics::Dwm::{
                        DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE,
                    };
                    let p = if label == "main" && w.is_maximized().unwrap_or(false) { 1 } else { pref };
                    unsafe {
                        let _ = DwmSetWindowAttribute(
                            HWND(hwnd.0),
                            DWMWA_WINDOW_CORNER_PREFERENCE,
                            &p as *const i32 as *const core::ffi::c_void,
                            std::mem::size_of::<i32>() as u32,
                        );
                    }
                }
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (&app, label, pref);
    }
}

/// 取消时把登记过的半成品路径从磁盘立即摘掉（句柄未释放则由后台线程继续重试）
fn purge_cancel_paths(paths: &Arc<Mutex<Vec<PathBuf>>>) {
    let list: Vec<PathBuf> = paths.lock().unwrap().clone();
    for p in list {
        if p.exists() && !sevenz::try_remove_file(&p) {
            std::thread::spawn(move || sevenz::force_remove_file(&p));
        }
    }
}

/// 暂停 / 继续压缩工作线程：挂起 OS 线程，7z.dll 的编码工作随之停住，恢复后从断点继续
#[cfg(windows)]
fn set_worker_paused(task: &ProgressTask, want: bool) {
    if task.paused.load(Ordering::Relaxed) == want {
        return;
    }
    let tid = *task.worker_tid.lock().unwrap();
    if let Some(tid) = tid {
        #[link(name = "kernel32")]
        extern "system" {
            fn OpenThread(access: u32, inherit: i32, tid: u32) -> *mut c_void;
            fn SuspendThread(h: *mut c_void) -> u32;
            fn ResumeThread(h: *mut c_void) -> u32;
            fn CloseHandle(h: *mut c_void) -> i32;
        }
        const THREAD_SUSPEND_RESUME: u32 = 0x0002;
        unsafe {
            let h = OpenThread(THREAD_SUSPEND_RESUME, 0, tid);
            if !h.is_null() {
                if want {
                    SuspendThread(h);
                } else {
                    ResumeThread(h);
                }
                CloseHandle(h);
                task.paused.store(want, Ordering::Relaxed);
            }
        }
    } else if !want {
        task.paused.store(false, Ordering::Relaxed);
    }
}

#[cfg(not(windows))]
fn set_worker_paused(_task: &ProgressTask, _want: bool) {}

#[tauri::command]
fn pause_compress(window: WebviewWindow, state: State<AppState>, paused: bool) {
    if let Some(t) = task_from_window(&state, &window, None) {
        set_worker_paused(&t, paused);
    }
}

/* ---------------- 独立进度小窗（多任务：每个任务一扇 progress-N 窗口） ---------------- */

/// 为新任务计算进度窗位置：默认屏幕居中，多个任务依次向右下错开，避免窗口完全重叠。
fn place_progress_window(app: &AppHandle, label: &str, seq: u64) {
    let Some(win) = app.get_webview_window(label) else { return };
    let Ok(size) = win.outer_size() else { return };
    let monitor = app
        .get_webview_window("main")
        .and_then(|m| m.current_monitor().ok().flatten())
        .or_else(|| win.primary_monitor().ok().flatten());
    let (mx, my, mw, mh) = match monitor {
        Some(m) => {
            let p = m.position();
            let sz = m.size();
            (p.x, p.y, sz.width as i32, sz.height as i32)
        }
        None => (0, 0, 1920, 1080),
    };
    let w = size.width as i32;
    let h = size.height as i32;
    let base_x = mx + ((mw - w) / 2).max(10);
    let base_y = my + ((mh - h) / 2).max(10);
    let k = ((seq.saturating_sub(1)) % 7) as i32;
    let x = (base_x + k * 30).min(mx + mw - w - 12).max(mx + 12);
    let y = (base_y + k * 26).min(my + mh - h - 12).max(my + 12);
    if is_parked(label) {
        retarget_parked(label, x, y);
    } else {
        let _ = win.set_position(tauri::PhysicalPosition::new(x, y));
    }
}

/// 创建并显示一个新的进度小窗；返回任务 id（即窗口 label，如 progress-1）。
/// 主窗口保持可见（B7）：只有窗口本就在隐藏启动流程中时才不会显示主窗。
#[tauri::command]
async fn progress_open(
    app: AppHandle,
    state: State<'_, AppState>,
    init: serde_json::Value,
) -> Result<String, String> {
    let seq = state.task_seq.fetch_add(1, Ordering::Relaxed) + 1;
    let label = format!("progress-{}", seq);
    dev_log(format!("progress_open enter {} kind={}", label, init.get("kind").and_then(|v| v.as_str()).unwrap_or("?")));
    let from_hidden = *state.cli_hidden_origin.lock().unwrap();
    let task = Arc::new(ProgressTask::new(label.clone(), from_hidden));
    *task.init.lock().unwrap() = Some(init.clone());
    state.tasks.lock().unwrap().insert(label.clone(), task);

    let mut wb = WebviewWindowBuilder::new(&app, &label, WebviewUrl::App("progress.html".into()))
        .title("BunnyZip")
        .inner_size(392.0, 330.0)
        .resizable(false)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .always_on_top(false)
        .skip_taskbar(false)
        .visible(false);
    if let Some(dir) = &state.dev_data_dir {
        wb = wb.data_directory(PathBuf::from(dir));
    }
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentThreadId() -> u32;
        }
        dev_log(format!("progress_open build on tid={}", unsafe { GetCurrentThreadId() }));
    }
    let win = wb.build().map_err(|e| {
            dev_log(format!("progress_open build ERR {}: {}", label, e));
            state.tasks.lock().unwrap().remove(&label);
            format!("创建进度窗口失败：{}", e)
        })?;
    dev_log(format!("progress_open built {} vis={:?}", label, win.is_visible()));
    apply_window_icon(&app, &label);
    fix_borderless_window(&win);
    let dark_now = state.glass_theme.lock().unwrap().as_str() != "light";
    apply_window_glass_to(&app, &label, dark_now);
    place_progress_window(&app, &label, seq);
    // 显示、聚焦、清样式、hide→show 重建框架这一套全部放到 UI 主线程同步执行：
    // 在 tokio 线程跨线程调用 ShowWindow/SetWindowSubclass 会被异步合并或失败（sub=0），
    // 原生标题栏就清不掉。
    #[cfg(windows)]
    show_and_settle_on_ui(&app, &win);
    #[cfg(not(windows))]
    {
        let _ = win.show();
        let _ = win.set_focus();
    }
    schedule_borderless_refix(&app, &label);
    dev_log(format!("progress_open {} vis={:?}", label, win.is_visible()));
    let _ = app.emit_to(&label, "progress-init", init);
    Ok(label)
}

/* ---------------- 独立弹窗窗口（方案 C：弹窗本身就是一扇真毛玻璃窗口） ---------------- */

/// 独立弹窗窗口的状态：label -> (kind, payload)。主弹窗窗口用 "dlg"，
/// 从设置弹窗里再打开的二级弹窗（文件关联）用 "dlg-sub"，两扇窗口可以同时存在。
static DLG_STATES: std::sync::OnceLock<Mutex<std::collections::HashMap<String, (String, serde_json::Value)>>> =
    std::sync::OnceLock::new();
fn dlg_states() -> &'static Mutex<std::collections::HashMap<String, (String, serde_json::Value)>> {
    DLG_STATES.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}
/// 某个窗口标签是不是独立弹窗窗口
fn dlg_is_label(label: &str) -> bool {
    label == "dlg" || label == "dlg-sub"
}

/// 把弹窗窗口摆到主窗口正中间；主窗不可见时摆到主屏中央
fn place_dialog_window(app: &AppHandle, label: &str) {
    let Some(win) = app.get_webview_window(label) else { return };
    let Ok(size) = win.outer_size() else { return };
    let w = size.width as i32;
    let h = size.height as i32;
    let anchor = app.get_webview_window("main").and_then(|m| {
        if m.is_visible().unwrap_or(false) {
            m.outer_position().ok().zip(m.outer_size().ok())
        } else {
            None
        }
    });
    let (x, y) = match anchor {
        Some((p, s)) => (
            p.x + (s.width as i32 - w) / 2,
            p.y + (s.height as i32 - h) / 2,
        ),
        None => {
            let mon = win
                .primary_monitor()
                .ok()
                .flatten()
                .or_else(|| app.get_webview_window("main").and_then(|m| m.current_monitor().ok().flatten()));
            match mon {
                Some(m) => {
                    let p = m.position();
                    let s = m.size();
                    (
                        p.x + ((s.width as i32 - w) / 2).max(8),
                        p.y + ((s.height as i32 - h) / 2).max(8),
                    )
                }
                None => (200, 160),
            }
        }
    };
    /* 若窗口此刻正停在屏幕外“预热”（dialog_open / dialog_resize 之间、尚未由 dialog_show_now 显形），
       这里只更新它的目标位置（parked_pos），不能直接 set_position：那会把还停着的可见窗口提前挪回屏幕并停在
       一次性的中间位置，随后 reveal 又把它挪到按初始尺寸算的旧坐标 → 用户看到弹窗“先出现在下方再跳一下”。 */
    if is_parked(label) {
        retarget_parked(label, x, y);
        return;
    }
    let _ = win.set_position(tauri::PhysicalPosition::new(x, y));
}

/// 打开独立弹窗窗口。页面复用 index.html（?dlg=<kind>），弹窗 DOM/样式/逻辑全部沿用主页面那一套，
/// 只是把窗口本身做成一块圆角 + 亚克力的面板，由系统 DWM 把窗口后面的主界面糊化。
#[tauri::command]
async fn dialog_open(
    app: AppHandle,
    state: State<'_, AppState>,
    kind: String,
    width: f64,
    height: f64,
    payload: Option<serde_json::Value>,
    label: Option<String>,
) -> Result<(), String> {
    let lb = match label.as_deref() {
        Some("dlg-sub") => "dlg-sub".to_string(),
        _ => "dlg".to_string(),
    };
    dev_log(format!("dialog_open enter kind={} size={}x{} label={}", kind, width, height, lb));
    let pv = payload.unwrap_or(serde_json::Value::Null);
    dlg_states().lock().unwrap().insert(lb.clone(), (kind.clone(), pv.clone()));
    let init_payload = serde_json::json!({ "kind": kind, "payload": pv, "label": lb });
    if let Some(win) = app.get_webview_window(&lb) {
        // 复用同一扇弹窗窗口承载新的弹窗：先藏起来，换尺寸并重新居中，再把新内容推给弹窗页；
        // 窗口先停在屏幕外把新内容画好，等页面回报排好版（dialog_resize / dialog_ready）后再一次性挪回屏幕
        dlg_revealed().lock().unwrap().remove(&lb);
        parked_pos().lock().unwrap().remove(&lb);
        let _ = win.hide();
        let scale = win.scale_factor().unwrap_or(1.0).max(1.0);
        if width > 0.0 && height > 0.0 {
            let _ = win.set_size(tauri::PhysicalSize::new(
                (width * scale).round() as u32,
                (height * scale).round() as u32,
            ));
            place_dialog_window(&app, &lb);
        }
        let _ = app.emit_to(&lb, "dialog-init", init_payload);
        dialog_presence_show(&app, &lb);
        dialog_show_fallback(app.clone(), lb.clone());
        return Ok(());
    }
    let url = WebviewUrl::App(format!("index.html?dlg={}", kind).into());
    let mut wb = WebviewWindowBuilder::new(&app, lb.clone(), url)
        .title("BunnyZip")
        .inner_size(width, height)
        .resizable(false)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .visible(false);
    if let Some(dir) = &state.dev_data_dir {
        wb = wb.data_directory(PathBuf::from(dir));
    }
    let win = wb.build().map_err(|e| {
        dev_log(format!("dialog_open build ERR: {}", e));
        format!("创建弹窗窗口失败：{}", e)
    })?;
    apply_window_icon(&app, &lb);
    fix_borderless_window(&win);
    // 建窗时 tao 以物理像素套用尺寸（未乘 DPI 缩放），这里按实际缩放比改回物理尺寸，避免高分屏下内容被裁
    let scale = win.scale_factor().unwrap_or(1.0).max(1.0);
    if scale > 1.01 {
        let _ = win.set_size(tauri::PhysicalSize::new(
            (width * scale).round() as u32,
            (height * scale).round() as u32,
        ));
    }
    let dark_now = state.glass_theme.lock().unwrap().as_str() != "light";
    apply_window_glass_to(&app, &lb, dark_now);
    place_dialog_window(&app, &lb);
    schedule_borderless_refix(&app, &lb);
    dev_log("dialog_open built");
    dlg_revealed().lock().unwrap().remove(&lb);
    parked_pos().lock().unwrap().remove(&lb);
    let _ = app.emit_to(&lb, "dialog-init", init_payload.clone());
    let _ = init_payload;
    /* 窗口立刻停到屏幕外“隐形显示”：WebView2 与亚克力开始预热，等前端渲染完成调用 dialog_resize / dialog_ready 后再挪回屏幕 */
    dialog_presence_show(&app, &lb);
    dialog_show_fallback(app.clone(), lb.clone());
    Ok(())
}

static MAIN_AUTO_SHOW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// 在 UI 主线程显示主窗口（保持无边框 + 亚克力）
fn show_main_auto(app: &AppHandle) {
    let (ptx, prx) = std::sync::mpsc::channel::<u64>();
    paint_ack().lock().unwrap().insert("main".to_string(), ptx);
    let a2 = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(m) = a2.get_webview_window("main") {
            if m.is_visible().unwrap_or(false) {
                return;
            }
            fix_borderless_window(&m);
            park_window_offscreen(&m);
            let _ = m.show();
            fix_borderless_window(&m);
            let _ = m.set_focus();
            fix_borderless_window(&m);
            shown_at().lock().unwrap().insert("main".to_string(), std::time::Instant::now());
            let dark = a2.state::<AppState>().glass_theme.lock().unwrap().as_str() != "light";
            apply_window_glass_to(&a2, "main", dark);
            dev_log(format!("show_parked label=main t={}", now_ms()));
        }
    });
    reveal_window_after_paint(app, "main", 0, 1200, prx);
    schedule_borderless_refix(app, "main");
}

/// 主窗口页面渲染完成后调用：显示隐藏着的主窗口（启动时以隐藏主窗进入 CLI 进度流程则不显示）
#[tauri::command]
async fn main_ready(app: AppHandle) {
    dev_log(format!("main_ready t={}", now_ms()));
    if !MAIN_AUTO_SHOW.load(std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    show_main_auto(&app);
}

static DLG_REVEALED: std::sync::OnceLock<Mutex<std::collections::HashSet<String>>> =
    std::sync::OnceLock::new();
fn dlg_revealed() -> &'static Mutex<std::collections::HashSet<String>> {
    DLG_REVEALED.get_or_init(|| Mutex::new(std::collections::HashSet::new()))
}

/// 弹窗窗口先停到屏幕外“隐形显示”：WebView2 可以开始绘制、亚克力也可以开始预热，
/// 但用户看不到；等页面排好版再挪回屏幕，窗口出现时内容、尺寸、位置、磨砂都一步到位。
fn dialog_presence_show(app: &AppHandle, label: &str) {
    let Some(win) = app.get_webview_window(label) else { return };
    if win.is_visible().unwrap_or(false) {
        return;
    }
    #[cfg(windows)]
    show_and_settle_on_ui_parked(app, &win);
    #[cfg(not(windows))]
    {
        let _ = win.show();
        let _ = win.set_focus();
    }
    shown_at().lock().unwrap().insert(label.to_string(), std::time::Instant::now());
    dev_log(format!("presence_show label={} t={}", label, now_ms()));
}

/// 把停在屏幕外的弹窗窗口挪回最终位置（调用方保证此时窗口已离屏显示）
fn dialog_show_now(app: &AppHandle, label: &str) {
    dev_log(format!("dialog_show_now enter label={} t={}", label, now_ms()));
    if dlg_revealed().lock().unwrap().contains(label) {
        return;
    }
    let Some(win) = app.get_webview_window(label) else { return };
    dialog_presence_show(app, label);
    if !win.is_visible().unwrap_or(false) {
        return;
    }
    dlg_revealed().lock().unwrap().insert(label.to_string());
    let (ptx, prx) = std::sync::mpsc::channel::<u64>();
    paint_ack().lock().unwrap().insert(label.to_string(), ptx);
    reveal_window_after_paint(app, label, 0, 700, prx);
    schedule_borderless_refix(app, label);
}

/// 兜底：前端若因异常没有回报 dialog_ready / dialog_resize，超时后仍把弹窗显示出来
fn dialog_show_fallback(app: AppHandle, label: String) {
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(900));
        dialog_show_now(&app, &label);
    });
}

/// 弹窗页面渲染完成（或内容尺寸已确定）后通知原生显示窗口
#[tauri::command]
async fn dialog_ready(app: AppHandle, label: Option<String>) {
    let lb = match label.as_deref() {
        Some("dlg-sub") => "dlg-sub",
        _ => "dlg",
    };
    dialog_show_now(&app, lb);
}

/// 弹窗页加载完成后查询自己该显示哪种弹窗（避免 dialog-init 事件比页面先到而丢失）
#[tauri::command]
fn dialog_state(window: WebviewWindow) -> serde_json::Value {
    let label = window.label().to_string();
    if !dlg_is_label(&label) {
        return serde_json::json!({ "kind": null, "payload": null, "label": label });
    }
    let st = dlg_states().lock().unwrap().get(&label).cloned();
    match st {
        Some((kind, payload)) => serde_json::json!({ "kind": kind, "payload": payload, "label": label }),
        None => serde_json::json!({ "kind": null, "payload": null, "label": label }),
    }
}

/// 独立弹窗窗口 → 主窗口（以及其它弹窗窗口）：按钮动作、输入结果等回传
#[tauri::command]
fn dlg_post(app: AppHandle, msg: serde_json::Value) {
    let _ = app.emit("dlg-post", msg);
}

/// 主窗口 → 独立弹窗窗口：内容更新（如更新下载进度）
#[tauri::command]
fn dlg_send(app: AppHandle, msg: serde_json::Value) {
    let _ = app.emit("main-post", msg);
}

/// 弹窗内容尺寸变化时由前端调用：按内容重设窗口逻辑尺寸并重新居中；若窗口还没显示（首次打开），
/// 尺寸/位置确定后再显示，保证弹窗一次到位、不跳
#[tauri::command]
async fn dialog_resize(app: AppHandle, width: f64, height: f64, label: Option<String>) {
    let lb = match label.as_deref() {
        Some("dlg-sub") => "dlg-sub".to_string(),
        _ => "dlg".to_string(),
    };
    let Some(win) = app.get_webview_window(&lb) else { return };
    let scale = win.scale_factor().unwrap_or(1.0).max(1.0);
    let _ = win.set_size(tauri::PhysicalSize::new(
        (width * scale).round() as u32,
        (height * scale).round() as u32,
    ));
    place_dialog_window(&app, &lb);
    dialog_show_now(&app, &lb);
}

/// 弹窗窗口里改了设置后，通过后端把最新设置推给主窗口（跨窗口事件从后端发更稳）
#[tauri::command]
fn dlg_settings_emit(app: AppHandle, json: String) {
    let _ = app.emit_to("main", "dlg-settings-changed", serde_json::json!({ "json": json }));
}

#[tauri::command]
fn dialog_close(app: AppHandle, label: Option<String>) {
    let lb = match label.as_deref() {
        Some("dlg-sub") => "dlg-sub".to_string(),
        _ => "dlg".to_string(),
    };
    if let Some(win) = app.get_webview_window(&lb) {
        let _ = win.close();
    }
}

#[tauri::command]
fn dialog_focus(app: AppHandle, label: Option<String>) {
    let lb = match label.as_deref() {
        Some("dlg-sub") => "dlg-sub".to_string(),
        _ => "dlg".to_string(),
    };
    if let Some(win) = app.get_webview_window(&lb) {
        let _ = win.set_focus();
    }
}

#[tauri::command]
fn progress_state(window: WebviewWindow, state: State<AppState>) -> serde_json::Value {
    let label = window.label().to_string();
    let task = state.tasks.lock().unwrap().get(&label).cloned();
    match task {
        Some(t) => {
            let init = t.init.lock().unwrap().clone();
            let result = t.result.lock().unwrap().clone();
            serde_json::json!({ "init": init, "result": result })
        }
        None => serde_json::json!({ "init": null, "result": null }),
    }
}

#[tauri::command]
fn progress_finish(
    app: AppHandle,
    state: State<AppState>,
    task_id: String,
    result: serde_json::Value,
) -> Result<(), String> {
    dev_log(format!("progress_finish task_id={} label={}", task_id, state.tasks.lock().unwrap().get(&task_id).map(|t| t.label.clone()).unwrap_or_default()));
    let t = task_by_id(&state, &task_id)?;
    *t.result.lock().unwrap() = Some(result.clone());
    let _ = app.emit_to(&t.label, "progress-result", result);
    Ok(())
}

/// 需要输入密码时：隐藏启动流程暂时隐藏进度窗、显示主窗口；普通（主窗可见）任务只把主窗提到前台。
#[tauri::command]
fn progress_show_main(app: AppHandle, state: State<AppState>, task_id: Option<String>) {
    let task = task_id
        .as_deref()
        .and_then(|id| state.tasks.lock().unwrap().get(id).cloned());
    let hidden_flow = task.as_ref().map(|t| t.from_hidden).unwrap_or(false);
    if hidden_flow {
        if let Some(t) = task.as_ref() {
            if let Some(w) = app.get_webview_window(&t.label) {
                let _ = w.hide();
            }
        }
    }
    if let Some(m) = app.get_webview_window("main") {
        let _ = m.show();
        let _ = m.set_focus();
    }
}

/// 密码输入完毕：隐藏启动流程恢复显示进度窗并重新隐藏主窗；普通任务保持主窗可见，仅聚焦进度窗。
#[tauri::command]
fn progress_resume(app: AppHandle, state: State<AppState>, task_id: Option<String>) {
    let task = task_id
        .as_deref()
        .and_then(|id| state.tasks.lock().unwrap().get(id).cloned());
    let hidden_flow = task.as_ref().map(|t| t.from_hidden).unwrap_or(false);
    if hidden_flow {
        if let Some(m) = app.get_webview_window("main") {
            let _ = m.hide();
        }
    }
    if let Some(t) = task.as_ref() {
        if let Some(w) = app.get_webview_window(&t.label) {
            let _ = w.unminimize();
            let _ = w.show();
            let _ = w.set_focus();
        }
    }
}

/// 关闭进度小窗并清理任务：取消该任务的进行中工作、清理半成品；
/// 隐藏启动流程且已无任务时退出进程，否则回到主窗口。
#[tauri::command]
fn progress_close(
    app: AppHandle,
    state: State<AppState>,
    window: WebviewWindow,
    task_id: Option<String>,
) {
    let id = task_id.unwrap_or_else(|| window.label().to_string());
    dev_log(format!("progress_close id={} from={}", id, window.label()));
    if id == "main" {
        return;
    }
    let task = state.tasks.lock().unwrap().remove(&id);
    if let Some(t) = task.as_ref() {
        t.cancel.store(true, Ordering::Relaxed);
        set_worker_paused(t, false);
        purge_cancel_paths(&t.cancel_paths);
    }
    if let Some(w) = app.get_webview_window(&id) {
        let _ = w.destroy();
    }
    let no_tasks = state.tasks.lock().unwrap().is_empty();
    let hidden_origin = *state.cli_hidden_origin.lock().unwrap();
    if no_tasks && hidden_origin {
        app.exit(0);
        return;
    }
    if let Some(m) = app.get_webview_window("main") {
        let _ = m.show();
        let _ = m.set_focus();
    }
    // 只通知主窗口（原来用窗口 emit 全局广播，会把其它进度小窗也一起刷成「取消/关闭」）
    let _ = app.emit_to("main", "progress-closed", ());
}

/* ---------------- 独立错误弹窗（A 组：空间不足 / FAT32 / 无权限 / 位置不可用 / 打不开 / 缺分卷） ---------------- */

static ERRWIN_PAYLOAD: std::sync::OnceLock<Mutex<Option<serde_json::Value>>> = std::sync::OnceLock::new();
fn errwin_payload() -> &'static Mutex<Option<serde_json::Value>> {
    ERRWIN_PAYLOAD.get_or_init(|| Mutex::new(None))
}

/// 显示或更新错误弹窗（label = "errwin"）：窗口 485 宽，由页面按内容自适应高度
#[tauri::command]
async fn error_open(
    app: AppHandle,
    state: State<'_, AppState>,
    payload: serde_json::Value,
) -> Result<(), String> {
    *errwin_payload().lock().unwrap() = Some(payload.clone());
    if let Some(win) = app.get_webview_window("errwin") {
        let _ = app.emit_to("errwin", "errwin-init", payload);
        let _ = win.set_focus();
        return Ok(());
    }
    let mut wb = WebviewWindowBuilder::new(&app, "errwin", WebviewUrl::App("error.html".into()))
        .title("BunnyZip")
        .inner_size(485.0, 300.0)
        .resizable(false)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(false)
        .visible(false);
    if let Some(dir) = &state.dev_data_dir {
        wb = wb.data_directory(PathBuf::from(dir));
    }
    let win = wb.build().map_err(|e| format!("创建错误提示窗口失败：{}", e))?;
    apply_window_icon(&app, "errwin");
    fix_borderless_window(&win);
    let dark_now = state.glass_theme.lock().unwrap().as_str() != "light";
    apply_window_glass_to(&app, "errwin", dark_now);
    place_dialog_window(&app, "errwin");
    #[cfg(windows)]
    show_and_settle_on_ui(&app, &win);
    #[cfg(not(windows))]
    {
        let _ = win.show();
        let _ = win.set_focus();
    }
    schedule_borderless_refix(&app, "errwin");
    let _ = app.emit_to("errwin", "errwin-init", payload);
    Ok(())
}

/// 错误弹窗页面启动时查询当前内容（避免事件比页面先到）
#[tauri::command]
fn error_state() -> serde_json::Value {
    errwin_payload().lock().unwrap().clone().unwrap_or(serde_json::Value::Null)
}

#[tauri::command]
fn error_close(app: AppHandle) {
    *errwin_payload().lock().unwrap() = None;
    if let Some(win) = app.get_webview_window("errwin") {
        let _ = win.destroy();
    }
}

/// 错误弹窗/进度窗自适应尺寸后对齐到主窗口中心（避免页面自己算屏幕坐标）
#[tauri::command]
async fn window_center_on_main(app: AppHandle, label: String) {
    if let Some(win) = app.get_webview_window(&label) {
        let Ok(size) = win.outer_size() else { return };
        let anchor = app.get_webview_window("main").and_then(|m| {
            if m.is_visible().unwrap_or(false) {
                m.outer_position().ok().zip(m.outer_size().ok())
            } else {
                None
            }
        });
        if let Some((p, s)) = anchor {
            let x = p.x + (s.width as i32 - size.width as i32) / 2;
            let y = p.y + (s.height as i32 - size.height as i32) / 2;
            let _ = win.set_position(tauri::PhysicalPosition::new(x, y));
        }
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
    task_id: Option<String>,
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
    let task = task_or_temp(&state, task_id.as_deref());
    let ev_task = task.clone();
    let cancel = task.cancel.clone();
    cancel.store(false, Ordering::Relaxed);
    task.paused.store(false, Ordering::Relaxed);
    let enc_paths = task.cancel_paths.clone();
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
        let ev_task_e = ev_task.clone();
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
                emit_p(&app_ex, &ev_task_e.label, "compress-progress",
                    CompressPayload {
                        done,
                        total,
                        current: cur.map(|s| s.to_string()),
                        cur_size: 0,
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
        {
            let mut g = enc_paths.lock().unwrap();
            g.clear();
            g.push(tmp_out.clone());
        }
        let _ = std::fs::remove_file(&tmp_out);
        let app_cp = app.clone();
        let ev_task2 = ev_task.clone();
        let cp = sevenz::compress(
            &children,
            &tmp_out,
            fmt_id,
            lvl,
            new_pw2.as_deref(),
            0,
            cancel2.clone(),
            move |done, total, cur, cur_size, out, force| {
                let pct = 35.0
                    + if total > 0 {
                        (done as f64 / total as f64 * 65.0).min(65.0)
                    } else {
                        0.0
                    };
                emit_p(&app_cp, &ev_task2.label, "compress-progress",
                    CompressPayload {
                        done,
                        total,
                        current: cur.map(|s| s.to_string()),
                        cur_size,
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
    task_id: Option<String>,
    password: Option<String>,
) -> Result<TestStats, String> {
    let task = task_or_temp(&state, task_id.as_deref());
    let (archive_path, saved_pw) = {
        let g = state.archive.lock().unwrap();
        let ar = g.as_ref().ok_or_else(|| "没有打开的压缩包".to_string())?;
        (ar.path.clone(), ar.password().map(|s| s.to_string()))
    };
    let pw = password.filter(|s| !s.is_empty()).or(saved_pw);
    // 测试只读：用独立副本，不占用主窗口当前打开的压缩包
    let archive = sevenz::open_with_password(&archive_path, pw.as_deref())?;
    task.cancel.store(false, Ordering::Relaxed);
    let cancel = task.cancel.clone();
    let ev_task = task.clone();
    let app2 = app.clone();
    let res = tauri::async_runtime::spawn_blocking(move || {
        archive.test(cancel, move |done, total, cur, force| {
            emit_p(
                &app2,
                &ev_task.label,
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
    .await
    .map_err(|e| format!("测试线程异常：{}", e))?;
    res
}

/// 修改当前压缩包：添加文件/文件夹、删除指定条目
#[tauri::command]
async fn archive_update(
    app: AppHandle,
    state: State<'_, AppState>,
    task_id: Option<String>,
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
    let task = task_or_temp(&state, task_id.as_deref());
    let ev_task = task.clone();
    let cancel = task.cancel.clone();
    cancel.store(false, Ordering::Relaxed);
    task.paused.store(false, Ordering::Relaxed);
    {
        let mut g = task.cancel_paths.lock().unwrap();
        g.clear();
        g.push(tmp.clone());
    }

    let adds: Vec<PathBuf> = add.iter().map(PathBuf::from).collect();
    let app2 = app.clone();
    let tmp2 = tmp.clone();
    let res = match tauri::async_runtime::spawn_blocking(move || {
        let r = archive.update(&adds, &remove, &tmp2, cancel, move |done, total, cur, cur_size, out, force| {
            emit_p(&app2, &ev_task.label, "compress-progress",
                CompressPayload {
                    done,
                    total,
                    current: cur.map(|s| s.to_string()),
                    cur_size,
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


    if let Err(e) = res {
        sevenz::force_remove_file(&tmp);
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
    task_id: Option<String>,
    path: String,
    password: Option<String>,
) -> Result<(), String> {
    let ev_task = task_or_temp(&state, task_id.as_deref());
    let supplied_pw = password.filter(|s| !s.is_empty());
    let (archive_path, entry_index, entry_path, entry_size, entry_encrypted, img_indices, pw) = {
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
            entry.encrypted,
            img_indices,
            supplied_pw.clone().or_else(|| archive.password().map(|s| s.to_string())),
        )
    };

    // 加密条目：临时目录里可能还留着之前解出来的同名缓存（extracted_file_fresh 会直接命中），
    // 不能因为缓存存在就绕过密码——没密码必须让前端弹密码框；本次传入的新密码也要先校验通过，
    // 否则取消密码后双击仍能看到旧缓存，或输错密码也能靠旧缓存“打开成功”。
    if entry_encrypted {
        let Some(ref p) = pw else {
            return Err("该压缩包已加密，请输入密码".into());
        };
        if supplied_pw.is_some() {
            let ap = archive_path.clone();
            let pw1 = p.clone();
            let cache = state.open_arch.clone();
            tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
                with_cached_archive(&cache, &ap, Some(pw1.as_str()), |arch| arch.verify_password())
            })
            .await
            .map_err(|e| format!("解压线程异常：{}", e))??;
        }
    }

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
                        emit_p(
                            &app1,
                            &ev_task.label,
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
    task_id: Option<String>,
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
    let task = task_or_temp(&state, task_id.as_deref());
    let ev_task = task.clone();
    let cancel = task.cancel.clone();
    cancel.store(false, Ordering::Relaxed);
    task.paused.store(false, Ordering::Relaxed);

    let app2 = app.clone();
    let srcs: Vec<PathBuf> = sources.iter().map(PathBuf::from).collect();
    let out_path = PathBuf::from(&out);
    let fmt_id: u8 = match format.as_str() {
        "zip" => 1,
        _ => 7,
    };
    let lvl = level.min(9);
    let tmp_track = sevenz::compress_tmp_path(&out_path);
    {
        let mut g = task.cancel_paths.lock().unwrap();
        g.clear();
        g.push(tmp_track.clone());
    }
    let worker_tid = task.worker_tid.clone();
    let paused_flag = task.paused.clone();
    let tracked = task.cancel_paths.clone();

    let res = tauri::async_runtime::spawn_blocking(move || {
        #[cfg(windows)]
        {
            #[link(name = "kernel32")]
            extern "system" {
                fn GetCurrentThreadId() -> u32;
            }
            let tid = unsafe { GetCurrentThreadId() };
            *worker_tid.lock().unwrap() = Some(tid);
        }
        let r = sevenz::compress(
            &srcs,
            &out_path,
            fmt_id,
            lvl,
            password.as_deref(),
            vol_bytes,
            cancel,
            move |done, total, cur, cur_size, out_bytes, force| {
                emit_p(&app2, &ev_task.label, "compress-progress",
                    CompressPayload {
                        done,
                        total,
                        current: cur.map(|s| s.to_string()),
                        cur_size,
                        out: out_bytes,
                        force,
                        pct: None,
                        phase: None,
                    },
                );
            },
        );
        #[cfg(windows)]
        {
            *worker_tid.lock().unwrap() = None;
        }
        paused_flag.store(false, Ordering::Relaxed);
        // 收尾兜底：无论成功、取消还是失败，都不留下登记的半成品临时文件（成功时已改名/不存在）
        let list: Vec<PathBuf> = {
            let mut g = tracked.lock().unwrap();
            std::mem::take(&mut *g)
        };
        for p in list {
            if p.exists() {
                sevenz::force_remove_file(&p);
            }
        }
        r
    })
    .await
    .map_err(|e| format!("压缩线程异常：{}", e))?;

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

fn cancel_task(window: &WebviewWindow, state: &AppState, task_id: Option<String>, unpause: bool) {
    if let Some(t) = task_from_window(state, window, task_id) {
        // 先恢复被暂停的线程，否则它收不到取消标记、也永远不会走到清理逻辑
        if unpause {
            set_worker_paused(&t, false);
        }
        t.cancel.store(true, Ordering::Relaxed);
        // 立刻把正在写入的半成品（.bunnypart / .bunnypart.7z / .zip 等）从目录里摘掉
        purge_cancel_paths(&t.cancel_paths);
    }
}

#[tauri::command]
fn cancel_extract(window: WebviewWindow, state: State<AppState>, task_id: Option<String>) {
    cancel_task(&window, &state, task_id, false);
}

#[tauri::command]
fn cancel_compress(window: WebviewWindow, state: State<AppState>, task_id: Option<String>) {
    cancel_task(&window, &state, task_id, true);
}

#[tauri::command]
fn take_launch_action(state: State<AppState>) -> Option<LaunchAction> {
    if let Some(a) = state.launch.lock().unwrap().take() {
        return Some(a);
    }
    state.remote_launch.lock().unwrap().pop_front()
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
    task_id: Option<String>,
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
    let task = task_or_temp(&state, task_id.as_deref());
    let ev_task = task.clone();
    let cancel = task.cancel.clone();
    cancel.store(false, Ordering::Relaxed);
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
            move |done, total, cur, cur_size, out, force| {
                emit_p(&app2, &ev_task.label, "compress-progress",
                    CompressPayload {
                        done,
                        total,
                        current: cur.map(|s| s.to_string()),
                        cur_size,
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
    task_id: Option<String>,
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
    let task = task_or_temp(&state, task_id.as_deref());
    let ev_task = task.clone();
    let cancel = task.cancel.clone();
    cancel.store(false, Ordering::Relaxed);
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
            move |done, total, cur, cur_size, out, force| {
                emit_p(&app2, &ev_task.label, "compress-progress",
                    CompressPayload {
                        done,
                        total,
                        current: cur.map(|s| s.to_string()),
                        cur_size,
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
    task_id: Option<String>,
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
    let task = task_or_temp(&state, task_id.as_deref());
    let ev_task = task.clone();
    let cancel = task.cancel.clone();
    cancel.store(false, Ordering::Relaxed);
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
                move |done, total, cur, cur_size, out, force| {
                    emit_p(&app3, &ev_task.label, "compress-progress",
                        CompressPayload {
                            done,
                            total,
                            current: cur.map(|s| s.to_string()),
                            cur_size,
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
    task_id: Option<String>,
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
    let task = task_or_temp(&state, task_id.as_deref());
    let ev_task = task.clone();
    let cancel = task.cancel.clone();
    cancel.store(false, Ordering::Relaxed);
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
                move |done, total, cur, cur_size, out_bytes, force| {
                    emit_p(&app3, &ev_task.label, "compress-progress",
                        CompressPayload {
                            done,
                            total,
                            current: cur.map(|s| s.to_string()),
                            cur_size,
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
    parse_launch_args_from(args)
}

/// 解析一组启动参数（命令行启动与其它实例转发的参数共用）
pub(crate) fn parse_launch_args_from(args: Vec<String>) -> Option<LaunchAction> {
    if args.is_empty() {
        return None;
    }
    if args.iter().any(|a| a == "--assoc-setup") {
        return Some(LaunchAction { action: "assoc-setup".into(), paths: vec![] });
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
    // 多实例：已有实例在运行时，先把本次启动参数转发给它（由它弹进度小窗 / 打开压缩包），自己直接退出。
    // 只有转发失败（例如对端是没带转发功能的旧版本）才退回「独立数据目录的多开」路径。
    // 开发/回归测试隔离：测试实例不参与单实例转发，也不占用正式实例的 IPC 端口
    let dev_isolated = std::env::var("BZ_DEV_ISOLATED").is_ok();
    dev_log(format!("main start pid={} dev_isolated={}", std::process::id(), dev_isolated));
    let secondary_instance = if dev_isolated { false } else { another_instance_running() };
    // 注意：配置里的 data_directory 只接受相对路径（相对于 local_dir/<label>），绝对路径会被 Tauri 忽略；
    // 进度窗走 WebviewWindowBuilder::data_directory，使用解析后的绝对路径，二者指向同一目录。
    let dev_rel: Option<String> = if dev_isolated {
        Some(format!("BunnyZip\\devtest-{}", std::process::id()))
    } else {
        None
    };
    let dev_data_dir: Option<String> = dev_rel.as_ref().map(|rel| {
        let base = std::env::var("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir());
        base.join("main").join(rel).to_string_lossy().to_string()
    });
    if secondary_instance && ipc::forward_to_primary(raw.clone()) {
        return;
    }
    let remote_launch: ipc::Queue = Arc::new(Mutex::new(std::collections::VecDeque::new()));
    if !secondary_instance && !dev_isolated {
        ipc::start_server(remote_launch.clone());
    }
    // 多实例兜底：第一个实例用默认 WebView2 数据目录；已有实例运行时，新实例改用独立数据目录
    let mut context = tauri::generate_context!();
    let mut instance_dirs: Vec<PathBuf> = Vec::new();
    if secondary_instance || dev_isolated {
        let rel = if let Some(d) = &dev_rel {
            d.clone()
        } else {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            format!("BunnyZip/instances/{}-{}", std::process::id(), stamp)
        };
        for w in context.config_mut().app.windows.iter_mut() {
            w.data_directory = Some(PathBuf::from(&rel));
        }
        // 退出时清理本实例专属的 WebView2 数据目录（相对路径由 Tauri 解析为 local_dir/<label>/<rel>）
        if !dev_isolated {
            if let Ok(local) = std::env::var("LOCALAPPDATA") {
                for label in ["main", "progress"] {
                    instance_dirs.push(PathBuf::from(&local).join(label).join(&rel));
                }
            }
        }
    }
    dev_log("builder start");
    // 交给主线程（事件循环）建窗之前先装好建窗钩子
    #[cfg(windows)]
    {
        frameless_creation::install();
    }
    let run_res = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState {
            archive: Mutex::new(None),
            thumb_arch: Arc::new(Mutex::new(None)),
            open_arch: Arc::new(Mutex::new(None)),
            bg_open_arch: Arc::new(Mutex::new(None)),
            open_bg_cancel: Mutex::new(None),
            launch: Mutex::new(launch),
            tasks: Mutex::new(HashMap::new()),
            task_seq: AtomicU64::new(0),
            cli_hidden_origin: Mutex::new(start_hidden),
            primary_instance: !secondary_instance,
            glass_theme: Mutex::new("dark".into()),
            glass_custom: Mutex::new(None),
            remote_launch,
            dev_data_dir,
        })
        .on_window_event(|window, event| {
            match event {
                tauri::WindowEvent::Resized(_) | tauri::WindowEvent::ScaleFactorChanged { .. } => {
                    // 尺寸变化后圆角裁剪 region 需要按新窗口矩形重算。
                    // 注意：apply_window_glass_to 内部会 SetWindowRgn，而 SetWindowRgn 自身又会触发一次
                    // Resized，若每次都无条件重算会形成「Resized → SetWindowRgn → Resized」死循环，
                    // 所以这里只在窗口尺寸/最大化状态/主题真的变了时才重新套用。
                    let label = window.label().to_string();
                    if label == "main" || label.starts_with("progress") || dlg_is_label(&label) {
                        let app = window.app_handle();
                        if let Some(st) = app.try_state::<AppState>() {
                            let dark_now = st.glass_theme.lock().unwrap().as_str() != "light";
                            let geom = window
                                .outer_size()
                                .ok()
                                .map(|s| (s.width as i32, s.height as i32, window.is_maximized().unwrap_or(false), dark_now));
                            let changed = match geom {
                                Some(g) => {
                                    let mut last = glass_geom_map().lock().unwrap();
                                    let prev = last.get(&label).copied();
                                    if prev == Some(g) {
                                        false
                                    } else {
                                        last.insert(label.clone(), g);
                                        true
                                    }
                                }
                                None => false,
                            };
                            if changed {
                                if let Ok(hw) = window.hwnd() {
                                    fix_borderless_hwnd(hw.0);
                                }
                                apply_window_glass_to(app, &label, dark_now);
                            }
                        }
                    }
                }
                tauri::WindowEvent::CloseRequested { api, .. } => {
                    match window.label() {
                        // 主窗口关闭即退出整个应用（进度小窗常驻隐藏，否则进程会残留在后台）
                        "main" => {
                            window.app_handle().exit(0);
                        }
                        // 进度小窗：拦截 Alt+F4 / 系统关闭，交给前端走统一的取消 + 收尾流程
                        l if l.starts_with("progress") => {
                            api.prevent_close();
                            let _ = window.emit("progress-close-request", ());
                        }
                        _ => {}
                    }
                }
                tauri::WindowEvent::Destroyed => {
                    let label = window.label().to_string();
                    if label.starts_with("progress") {
                        if let Some(st) = window.app_handle().try_state::<AppState>() {
                            st.tasks.lock().unwrap().remove(&label);
                        }
                    }
                    if dlg_is_label(&label) {
                        let kind = dlg_states()
                            .lock()
                            .unwrap()
                            .get(&label)
                            .map(|x| x.0.clone())
                            .unwrap_or_default();
                        let _ = window.app_handle().emit_to(
                            "main",
                            "dialog-closed",
                            serde_json::json!({ "kind": kind, "label": label }),
                        );
                    }
                }
                _ => {}
            }
        })
        .setup(move |app| {
            dev_log("setup enter");
            sevenz::cleanup_volume_cache();
            ipc::attach_app(app.handle().clone());
            // WebView 窗口由配置直接创建，Tauri 不会自动套用默认图标：
            // 主窗口与进度小窗都显式设置一遍，避免任务栏显示空白图标
            apply_window_icon(app.handle(), "main");
            dev_log(format!("setup main win={}", app.get_webview_window("main").is_some()));
            if let Some(m) = app.get_webview_window("main") {
                fix_borderless_window(&m);
                apply_window_glass_to(app.handle(), "main", true);
                native_drop::init(&m);
            }
            MAIN_AUTO_SHOW.store(!start_hidden, std::sync::atomic::Ordering::SeqCst);
            if !start_hidden {
                /* 主窗先保持隐藏，等前端页面渲染完成调用 main_ready 再显示，避免先露空白磨砂框再蹦出界面；
                   超时兜底，防止前端异常时窗口一直不出现 */
                let a_fb = app.handle().clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(1500));
                    if !MAIN_AUTO_SHOW.load(std::sync::atomic::Ordering::SeqCst) {
                        return;
                    }
                    let Some(m) = a_fb.get_webview_window("main") else { return };
                    if m.is_visible().unwrap_or(false) {
                        return;
                    }
                    show_main_auto(&a_fb);
                });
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
            drag_out_entries,
            drag_drop_release_target,
            drag_out_to_folder,
            test_archive,
            archive_update,
            open_entry,
            reveal_path,
            copy_text,
            compress_start,
            quick_compress_target,
            cancel_extract,
            cancel_compress,
            pause_compress,
            set_window_theme,
            devmode_enabled,
            menu_lab_broadcast,
            menu_pop_present,
            menu_pop_warm,
            menu_pop_hide,
            menu_pop_state,
            menu_pop_event,
            menu_pop_rendered,
            menu_lab_windows,
            menu_lab_open_window,
            menu_lab_focus_window,
            menu_lab_demo_progress,
            menu_lab_demo_error,
            window_glass_lab,
            window_shape_lab,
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
            diagnose_open_failure,
            preflight_extract,
            ui_action,
            error_open,
            error_state,
            error_close,
            window_center_on_main,
            progress_open,
            dialog_open,
            dialog_state,
            dialog_resize,
            dialog_ready,
            window_painted,
            dlg_settings_emit,
            dlg_post,
            dlg_send,
            dialog_close,
            dialog_focus,
            progress_state,
            progress_finish,
            progress_show_main,
            progress_resume,
            progress_close,
            show_main_window,
            main_ready,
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
