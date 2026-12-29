#![cfg_attr(not(test), windows_subsystem = "windows")]

mod ops;
mod payload;

use std::cell::RefCell;
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde_json::{json, Value};
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::platform::run_return::EventLoopExtRunReturn;
use tao::platform::windows::WindowExtWindows;
use tao::window::WindowBuilder;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2CapturePreviewCompletedHandler, ICoreWebView2CapturePreviewCompletedHandler_Impl,
    COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
};
use windows::core::{implement, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND};
use windows::Win32::System::Com::{IStream, STREAM_SEEK};
use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, MessageBoxW, SetWindowPos, ShowWindow, MB_ICONERROR, MB_ICONINFORMATION, MB_OK,
    MB_OKCANCEL, SWP_NOACTIVATE, SWP_NOSIZE, SW_SHOWNOACTIVATE, SM_CXSCREEN, SM_CYSCREEN,
};
use wry::{http::Request, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows};

const APP_HTML: &str = include_str!("../ui/index.html");
const ICON_PNG: &[u8] = include_bytes!("../ui/icon.png");
const FONT_REG: &[u8] = include_bytes!("../vendor/HarmonyOS_SansSC_Regular.ttf");
const FONT_BOLD: &[u8] = include_bytes!("../vendor/HarmonyOS_SansSC_Bold.ttf");

enum UserEvent {
    Ui(String),
    CaptureTick(usize),
    DoCapture,
}

#[implement(ICoreWebView2CapturePreviewCompletedHandler)]
struct CaptureCallback {
    stream: IStream,
    out_path: PathBuf,
    next_idx: usize,
    proxy: tao::event_loop::EventLoopProxy<UserEvent>,
}

impl ICoreWebView2CapturePreviewCompletedHandler_Impl for CaptureCallback_Impl {
    fn Invoke(&self, errorcode: windows_core::HRESULT) -> windows_core::Result<()> {
        if let Some(parent) = self.out_path.parent() {
            cap_log(parent, &format!("Invoke hr={} path={:?}", errorcode.0, self.out_path));
        }
        if errorcode.0 >= 0 {
            let bytes = read_istream(&self.stream);
            if !bytes.is_empty() {
                let _ = fs::write(&self.out_path, bytes);
            }
        }
        let _ = self.proxy.send_event(UserEvent::CaptureTick(self.next_idx));
        Ok(())
    }
}

fn cap_log(cap_dir: &Path, msg: &str) {
    use std::io::Write;
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(cap_dir.join("cap_trace.log")) {
        let _ = writeln!(f, "{:?} {}", std::time::SystemTime::now(), msg);
    }
}

fn read_istream(stream: &IStream) -> Vec<u8> {
    unsafe {
        let _ = stream.Seek(0, STREAM_SEEK(0), None);
        let mut out = Vec::new();
        loop {
            let mut buf = [0u8; 65536];
            let mut read_n = 0u32;
            let hr = stream.Read(buf.as_mut_ptr() as *mut _, buf.len() as u32, Some(&mut read_n));
            if read_n > 0 {
                out.extend_from_slice(&buf[..read_n as usize]);
            }
            if read_n == 0 || hr.is_err() {
                break;
            }
        }
        out
    }
}

fn write_temp_ui() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("BunnyZipSetupUI_{}", ops::pid()));
    let fonts = dir.join("fonts");
    let _ = fs::create_dir_all(&fonts);
    let _ = fs::write(dir.join("index.html"), APP_HTML);
    let _ = fs::write(dir.join("icon.png"), ICON_PNG);
    let _ = fs::write(fonts.join("HarmonyOS_SansSC_Regular.ttf"), FONT_REG);
    let _ = fs::write(fonts.join("HarmonyOS_SansSC_Bold.ttf"), FONT_BOLD);
    dir
}

fn file_url(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    let mut out = String::from("file:///");
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b':' | b'.' | b'_' | b'-') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn eval_msg(webview: &WebView, v: &Value) {
    let js = format!("window.__fromRust({});", serde_json::to_string(v).unwrap_or_default());
    let _ = webview.evaluate_script(&js);
}

fn msg_box(hwnd: HWND, text: &str, title: &str, ok_cancel: bool) -> bool {
    unsafe {
        let t: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
        let cap: Vec<u16> = title.encode_utf16().chain(Some(0)).collect();
        let style = if ok_cancel {
            MB_OKCANCEL | MB_ICONINFORMATION
        } else {
            MB_OK | MB_ICONERROR
        };
        let r = MessageBoxW(Some(hwnd), PCWSTR(t.as_ptr()), PCWSTR(cap.as_ptr()), style);
        r.0 == 1
    }
}

fn ensure_webview2_runtime(hwnd: HWND) -> bool {
    if ops::webview2_runtime_installed() {
        return true;
    }
    let go = msg_box(
        hwnd,
        "本机尚未安装 WebView2 运行库（BunnyZip 界面与安装器需要此组件）。\n\n点击「确定」将自动联网下载并安装微软官方运行库（约 1～2 分钟），完成后自动打开安装界面。",
        "BunnyZip 安装 - 缺少 WebView2 运行库",
        true,
    );
    if !go {
        return false;
    }
    if ops::install_webview2_runtime() {
        return true;
    }
    msg_box(
        hwnd,
        "WebView2 运行库自动安装未完成。请检查网络连接后重试，或手动安装微软 WebView2 Runtime。",
        "BunnyZip 安装",
        false,
    );
    false
}

fn position_window(hwnd: HWND, x: i32, y: i32, no_activate: bool) {
    unsafe {
        let flags = SWP_NOSIZE | if no_activate { SWP_NOACTIVATE } else { Default::default() };
        let _ = SetWindowPos(hwnd, None, x, y, 0, 0, flags);
    }
}

fn main() {
    let args: Vec<String> = std::env::args_os()
        .map(|s| s.to_string_lossy().to_string())
        .collect();
    let lower: Vec<String> = args.iter().map(|s| s.to_lowercase()).collect();
    let is_silent = lower.iter().any(|a| a == "/s");
    let auto_update = lower.iter().any(|a| a.contains("/autoupdate=1"));
    let uninstall_flag = lower.iter().any(|a| a == "/uninstall" || a == "--uninstall");
    let self_exe = std::env::current_exe().unwrap_or_default();
    let self_name = self_exe
        .file_name()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let is_uninstall = uninstall_flag || self_name == "uninstall.exe";

    let selftest_dir = lower
        .iter()
        .position(|a| a == "--selftest")
        .and_then(|i| args.get(i + 1))
        .map(PathBuf::from);

    let capture_dir = lower
        .iter()
        .position(|a| a == "--capture")
        .and_then(|i| args.get(i + 1))
        .map(PathBuf::from);

    // Explicit install directory: /D=... (NSIS compatible)
    let cli_dir = args.iter().find_map(|a| {
        if a.len() > 3 && a[..3].eq_ignore_ascii_case("/D=") {
            Some(a[3..].trim_matches('"').to_string())
        } else {
            None
        }
    });

    if let Some(dir) = selftest_dir {
        run_selftest(&dir);
        return;
    }

    if is_silent {
        if is_uninstall {
            let dir = resolve_uninstall_dir(&self_exe);
            match ops::run_uninstall(&dir, false, |_, _| {}) {
                Ok(()) => std::process::exit(0),
                Err(_) => std::process::exit(1),
            }
        } else {
            let target = cli_dir
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(ops::default_install_dir()));
            let cancel = Arc::new(AtomicBool::new(false));
            match ops::run_install(&target, false, true, auto_update, &cancel, |_, _| {}) {
                Ok(_) => std::process::exit(0),
                Err(_) => std::process::exit(1),
            }
        }
    }

    // GUI mode
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
        );
    }

    // Check/install WebView2 Runtime BEFORE creating any WebView2 instance
    if !ensure_webview2_runtime(HWND::default()) {
        std::process::exit(2);
    }

    let install_dir_str = if is_uninstall {
        resolve_uninstall_dir(&self_exe).to_string_lossy().to_string()
    } else {
        cli_dir.clone().unwrap_or_else(ops::default_install_dir)
    };

    let mut event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let is_capture = capture_dir.is_some();

    let win_title = if is_uninstall {
        "卸载 BunnyZip".to_string()
    } else {
        format!("{} {} 安装", ops::APP_NAME, ops::APP_VERSION)
    };
    let window = WindowBuilder::new()
        .with_title(&win_title)
        .with_decorations(false)
        .with_resizable(false)
        .with_maximizable(false)
        .with_minimizable(true)
        .with_visible(false)
        .with_inner_size(LogicalSize::new(660.0, 470.0))
        .build(&event_loop)
        .expect("create window");

    let hwnd = HWND(window.hwnd() as *mut _);
    // Win11 rounded corners + native DWM shadow (ignored harmlessly on Win10)
    unsafe {
        let pref = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &pref as *const _ as *const _,
            std::mem::size_of_val(&pref) as u32,
        );
    }

    if is_capture {
        // Move completely offscreen and show without activating (never steals focus)
        position_window(hwnd, -32000, -32000, true);
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        position_window(hwnd, -32000, -32000, true);
    } else {
        // Center on current primary work area and show normally (user-initiated launch)
        unsafe {
            let sw = GetSystemMetrics(SM_CXSCREEN);
            let sh = GetSystemMetrics(SM_CYSCREEN);
            let scale = window.scale_factor();
            let pw = (660.0 * scale) as i32;
            let ph = (470.0 * scale) as i32;
            position_window(hwnd, ((sw - pw) / 2).max(0), ((sh - ph) / 2).max(0), false);
            let _ = ShowWindow(hwnd, windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL);
        }
    }

    let ui_dir = write_temp_ui();
    let url = file_url(&ui_dir.join("index.html"));
    let mut web_context = WebContext::new(Some(ui_dir.join("webview_data")));

    let proxy_for_ipc = event_loop.create_proxy();
    if let Some(cd) = &capture_dir { cap_log(cd, "before webview build"); }
    let webview = WebViewBuilder::new_with_web_context(&mut web_context)
        .with_url(&url)
        .with_additional_browser_args(
            "--disable-backgrounding-occluded-windows --disable-renderer-backgrounding --disable-background-timer-throttling",
        )
        .with_ipc_handler(move |req: Request<String>| {
            let _ = proxy_for_ipc.send_event(UserEvent::Ui(req.body().clone()));
        })
        .build(&window)
        .expect("create webview");

    if let Some(cd) = &capture_dir { cap_log(cd, "after webview build"); }
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let mut installing = false;
    let mut exit_immediately = false;
    let current_install_dir = RefCell::new(install_dir_str.clone());

    let cap_pages = ["welcome", "dir", "inst", "finish"];
    let cap_names = ["p1_welcome.png", "p2_dir.png", "p3_inst.png", "p4_finish.png"];
    let cap_out = capture_dir.clone().unwrap_or_default();
    let cap_idx: Rc<std::cell::Cell<usize>> = Rc::new(std::cell::Cell::new(0));
    let cap_started = Rc::new(std::cell::Cell::new(false));
    let cap_dir_for_cell = Rc::new(cap_out.clone());

    let loop_proxy = event_loop.create_proxy();
    let run_result = event_loop.run_return(|event, _, elwt| {
        *elwt = ControlFlow::Wait;
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if installing {
                    cancel_flag.store(true, Ordering::Relaxed);
                    exit_immediately = true;
                }
                *elwt = ControlFlow::ExitWithCode(0);
            }
            Event::UserEvent(UserEvent::CaptureTick(i)) => {
                cap_log(&cap_dir_for_cell, &format!("CaptureTick {}", i));
                if i >= cap_pages.len() {
                    let _ = fs::write(cap_dir_for_cell.join("capture_done.json"), b"{\"ok\":true}");
                    *elwt = ControlFlow::ExitWithCode(0);
                    return;
                }
                cap_idx.set(i);
                let js = format!("window.__demoState('{}');", cap_pages[i]);
                let _ = webview.evaluate_script(&js);
                let proxy2 = loop_proxy.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(650));
                    let _ = proxy2.send_event(UserEvent::DoCapture);
                });
            }
            Event::UserEvent(UserEvent::DoCapture) => {
                let i = cap_idx.get();
                cap_log(&cap_dir_for_cell, &format!("DoCapture {}", i));
                if i >= cap_pages.len() {
                    return;
                }
                unsafe {
                    let stream = match CreateStreamOnHGlobal(
                        windows::Win32::Foundation::HGLOBAL::default(),
                        true,
                    ) {
                        Ok(s) => s,
                        Err(_) => {
                            let _ = loop_proxy.send_event(UserEvent::CaptureTick(i + 1));
                            return;
                        }
                    };
                    let cb = CaptureCallback {
                        stream: stream.clone(),
                        out_path: cap_dir_for_cell.join(cap_names[i]),
                        next_idx: i + 1,
                        proxy: loop_proxy.clone(),
                    };
                    let handler: ICoreWebView2CapturePreviewCompletedHandler = cb.into();
                    let wv = webview.webview();
                    let _ = wv.CapturePreview(
                        COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
                        &stream,
                        &handler,
                    );
                }
            }
            Event::UserEvent(UserEvent::Ui(raw)) => {
                let v: Value = match serde_json::from_str(&raw) {
                    Ok(v) => v,
                    Err(_) => return,
                };

                // Messages pushed from background Rust threads carry "__rust": true
                if v.get("__rust").is_some() {
                    eval_msg(&webview, &v);
                    return;
                }

                let cmd = v.get("cmd").and_then(|c| c.as_str()).unwrap_or("");
                match cmd {
                    "ui_ready" => {
                        if is_capture { cap_log(&cap_out, "ui_ready received"); }
                        let required_mb = (payload::total_payload_bytes() as f64 / 1024.0 / 1024.0 * 10.0).round() / 10.0;
                        let free_gb = ops::disk_free_gb(&current_install_dir.borrow());
                        eval_msg(
                            &webview,
                            &json!({
                                "type": "init",
                                "mode": if is_uninstall { "uninstall" } else { "install" },
                                "install_dir": *current_install_dir.borrow(),
                                "free_gb": free_gb,
                                "required_mb": required_mb,
                            }),
                        );
                        if is_capture && !cap_started.get() {
                            cap_started.set(true);
                            let proxy2 = loop_proxy.clone();
                            std::thread::spawn(move || {
                                std::thread::sleep(std::time::Duration::from_millis(1200));
                                let _ = proxy2.send_event(UserEvent::CaptureTick(0));
                            });
                        }
                    }
                    "min" => window.set_minimized(true),
                    "drag" => {
                        if !is_capture {
                            let _ = window.drag_window();
                        }
                    }
                    "page" => {}
                    "close" => {
                        if installing {
                            cancel_flag.store(true, Ordering::Relaxed);
                            exit_immediately = true;
                        }
                        *elwt = ControlFlow::ExitWithCode(0);
                    }
                    "cancel_inst" => {
                        cancel_flag.store(true, Ordering::Relaxed);
                        exit_immediately = true;
                        *elwt = ControlFlow::ExitWithCode(0);
                    }
                    "browse" => {
                        let cur = current_install_dir.borrow().clone();
                        if let Some(picked) = ops::pick_folder(hwnd, &cur) {
                            *current_install_dir.borrow_mut() = picked.clone();
                            let free_gb = ops::disk_free_gb(&picked);
                            eval_msg(&webview, &json!({ "type": "dir", "path": picked, "free_gb": free_gb }));
                        }
                    }
                    "start" => {
                        if installing {
                            return;
                        }
                        installing = true;
                        let dir_str = v
                            .get("dir")
                            .and_then(|s| s.as_str())
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| current_install_dir.borrow().clone());
                        *current_install_dir.borrow_mut() = dir_str.clone();
                        let target = PathBuf::from(dir_str);
                        let proxy_bg = loop_proxy.clone();
                        let cancel_bg = cancel_flag.clone();
                        cancel_bg.store(false, Ordering::Relaxed);
                        std::thread::spawn(move || {
                            let res = ops::run_install(
                                &target,
                                false,
                                false,
                                false,
                                &cancel_bg,
                                |pct, text| {
                                    let _ = proxy_bg.send_event(UserEvent::Ui(
                                        json!({ "__rust": true, "type": "progress", "pct": pct, "text": text })
                                            .to_string(),
                                    ));
                                },
                            );
                            match res {
                                Ok(rep) => {
                                    let _ = proxy_bg.send_event(UserEvent::Ui(
                                        json!({
                                            "__rust": true,
                                            "type": "install_done",
                                            "menu_warn": rep.menu_warning.unwrap_or_default(),
                                        })
                                        .to_string(),
                                    ));
                                }
                                Err(e) if e == "__cancelled__" => {
                                    std::process::exit(0);
                                }
                                Err(e) => {
                                    let _ = proxy_bg.send_event(UserEvent::Ui(
                                        json!({ "__rust": true, "type": "install_error", "error": e })
                                            .to_string(),
                                    ));
                                }
                            }
                        });
                    }
                    "start_uninstall" => {
                        if installing {
                            return;
                        }
                        installing = true;
                        let target = PathBuf::from(current_install_dir.borrow().clone());
                        let proxy_bg = loop_proxy.clone();
                        std::thread::spawn(move || {
                            let res = ops::run_uninstall(&target, false, |pct, text| {
                                let _ = proxy_bg.send_event(UserEvent::Ui(
                                    json!({ "__rust": true, "type": "progress", "pct": pct, "text": text })
                                        .to_string(),
                                ));
                            });
                            match res {
                                Ok(()) => {
                                    let _ = proxy_bg.send_event(UserEvent::Ui(
                                        json!({ "__rust": true, "type": "uninstall_done" }).to_string(),
                                    ));
                                }
                                Err(e) => {
                                    let _ = proxy_bg.send_event(UserEvent::Ui(
                                        json!({ "__rust": true, "type": "uninstall_error", "error": e }).to_string(),
                                    ));
                                }
                            }
                        });
                    }
                    "finish" => {
                        let run_assoc = v.get("run_assoc").and_then(|b| b.as_bool()).unwrap_or(false);
                        if run_assoc && !is_uninstall {
                            let exe = PathBuf::from(current_install_dir.borrow().clone()).join(ops::APP_EXE);
                            if exe.exists() {
                                let _ = Command::new(exe)
                                    .arg("--assoc-setup")
                                    .creation_flags(0x08000000)
                                    .stdin(Stdio::null())
                                    .spawn();
                            }
                        }
                        *elwt = ControlFlow::ExitWithCode(0);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    });

    drop(webview);
    drop(window);
    drop(web_context);
    std::thread::sleep(std::time::Duration::from_millis(250));
    let _ = fs::remove_dir_all(&ui_dir);

    if exit_immediately {
        std::process::exit(0);
    }
    std::process::exit(run_result);
}

fn resolve_uninstall_dir(self_exe: &Path) -> PathBuf {
    if self_exe
        .file_name()
        .map(|s| s.to_string_lossy().eq_ignore_ascii_case("uninstall.exe"))
        .unwrap_or(false)
    {
        if let Some(parent) = self_exe.parent() {
            return parent.to_path_buf();
        }
    }
    if let Some(loc) = ops::current_install_dir_from_reg() {
        return PathBuf::from(loc);
    }
    PathBuf::from(ops::default_install_dir())
}

/// Offline self-test (no admin needed, no HKLM/desktop shortcuts/external commands).
fn run_selftest(dir: &Path) {
    let _ = fs::create_dir_all(dir);
    let report_file = dir.join("selftest_result.json");
    let fail = |msg: String| -> ! {
        let _ = fs::write(&report_file, serde_json::to_string_pretty(&json!({"ok": false, "error": msg})).unwrap());
        println!("SELFTEST FAIL: {msg}");
        std::process::exit(1);
    };

    let app_dir = dir.join("BunnyZipInstallTarget");
    let cancel = Arc::new(AtomicBool::new(false));

    // Pass 1: fresh install into test dir
    if let Err(e) = ops::run_install(&app_dir, true, false, false, &cancel, |_, _| {}) {
        fail(format!("pass1 install failed: {e}"));
    }

    // Verify payload files and byte sizes against repository BunnyZip/ folder
    let repo_src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../BunnyZip");
    let check_files = [
        ("BunnyZip.exe", "BunnyZip.exe"),
        ("7z.dll", "7z.dll"),
        ("WebView2Loader.dll", "WebView2Loader.dll"),
        ("7z-License.txt", "7z-License.txt"),
        ("bunnyzip_ctx.dll", "bunnyzip_ctx.dll"),
        ("shell/AppxManifest.xml", "shell/AppxManifest.xml"),
        ("shell/install.ps1", "shell/install.ps1"),
        ("shell/uninstall.ps1", "shell/uninstall.ps1"),
        ("shell/Assets/StoreLogo.png", "shell/Assets/StoreLogo.png"),
        ("shell/Assets/Square44x44Logo.png", "shell/Assets/Square44x44Logo.png"),
        ("shell/Assets/Square44x44Logo.targetsize-16.png", "shell/Assets/Square44x44Logo.targetsize-16.png"),
        ("shell/Assets/Square150x150Logo.png", "shell/Assets/Square150x150Logo.png"),
        ("icons/zip.ico", "icons/zip.ico"),
        ("icons/generic.ico", "icons/generic.ico"),
    ];
    for (rel, src_rel) in check_files {
        let dst = app_dir.join(rel);
        let src = repo_src.join(src_rel);
        let a = fs::metadata(&dst).map(|m| m.len()).unwrap_or(0);
        let b = fs::metadata(&src).map(|m| m.len()).unwrap_or(u64::MAX);
        if a == 0 || a != b {
            fail(format!("size mismatch for {rel}: got {a}, expected {b}"));
        }
    }
    if !app_dir.join("icon.ico").exists()
        || !app_dir.join("shell/microsoft.system.package.metadata").is_dir()
        || !app_dir.join("uninstall.exe").exists()
    {
        fail("missing icon.ico / sparse metadata dir / uninstall.exe".to_string());
    }

    // Simulate locked overwrite: dirty 7z-License.txt, pass 2 must prep-overwrite & restore
    let lic = app_dir.join("7z-License.txt");
    let _ = fs::write(&lic, b"DIRTY_OVERWRITE_TEST");
    if let Err(e) = ops::run_install(&app_dir, true, false, false, &cancel, |_, _| {}) {
        fail(format!("pass2 overwrite failed: {e}"));
    }
    let lic_src_len = fs::metadata(repo_src.join("7z-License.txt")).map(|m| m.len()).unwrap_or(0);
    let lic_new_len = fs::metadata(&lic).map(|m| m.len()).unwrap_or(0);
    if lic_new_len != lic_src_len || lic_new_len < 1000 {
        fail(format!("overwrite did not restore 7z-License.txt: {lic_new_len} vs {lic_src_len}"));
    }

    // Cancellation test: pre-set cancel must abort cleanly
    let cancel_dir = dir.join("CancelTarget");
    let cancel_now = Arc::new(AtomicBool::new(true));
    match ops::run_install(&cancel_dir, true, false, false, &cancel_now, |_, _| {}) {
        Err(e) if e == "__cancelled__" => {}
        other => fail(format!("cancel test expected cancellation, got {:?}", other.is_ok())),
    }

    // Uninstall test
    if let Err(e) = ops::run_uninstall(&app_dir, true, |_, _| {}) {
        fail(format!("uninstall failed: {e}"));
    }
    let remaining: Vec<_> = fs::read_dir(&app_dir)
        .map(|rd| rd.flatten().map(|e| e.path().display().to_string()).collect())
        .unwrap_or_default();
    if !remaining.is_empty() {
        fail(format!("uninstall left residual files: {:?}", remaining));
    }

    let _ = fs::write(
        &report_file,
        serde_json::to_string_pretty(&json!({ "ok": true, "checks": "extract, byte-size parity, prep-overwrite, cancel, clean uninstall" })).unwrap(),
    );
    println!("SELFTEST PASS");
    std::process::exit(0);
}
