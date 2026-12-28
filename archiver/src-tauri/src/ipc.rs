//! 单实例请求转发：已经有 BunnyZip 在运行时（主窗口开着、或右键快速压缩/解压的隐藏实例还没结束），
//! 新启动的进程不再自己开一套窗口和 WebView2 环境，而是把「打开 / 压缩 / 解压」参数通过本地回环
//! TCP 交给已运行的实例处理，然后立即退出。
//!
//! 之前多开时每个进程要各自准备 WebView2 数据目录，偶尔会起不来窗口：用户右键压缩后看不到进度小窗，
//! 压缩却在后台悄悄跑；这些没有窗口的进程还会一直占着实例互斥体，导致关掉主窗口后新开的也是同样下场。
//! 改成转发后任意时刻只有一个进程在跑界面，进度小窗一定由它来弹。

use crate::LaunchAction;
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};

const MAGIC: &str = "BUNNYZIP/1\t";

pub type Queue = Arc<Mutex<VecDeque<LaunchAction>>>;

fn port_file() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
    let dir = base.join("BunnyZip");
    let _ = std::fs::create_dir_all(&dir);
    Some(dir.join("ipc.port"))
}

static APP: OnceLock<AppHandle> = OnceLock::new();

/// 主实例：登记 AppHandle，之后收到的转发请求才能显示主窗口 / 通知前端页面
pub fn attach_app(app: AppHandle) {
    let _ = APP.set(app);
}

/// 主实例：在启动阶段就开启回环监听（先于 WebView 创建），把端口写进 port 文件。
/// 这样即使主实例还在初始化，新启动的进程也能把请求排进队列稍后处理。
pub fn start_server(queue: Queue) -> Queue {
    let listener = match TcpListener::bind(("127.0.0.1", 0)) {
        Ok(l) => l,
        Err(_) => return queue,
    };
    let port = match listener.local_addr() {
        Ok(a) => a.port(),
        Err(_) => return queue,
    };
    if let Some(f) = port_file() {
        let _ = std::fs::write(&f, port.to_string());
    }
    let q = queue.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            let _ = s.set_read_timeout(Some(Duration::from_millis(1000)));
            let mut line = String::new();
            let reader = match s.try_clone() {
                Ok(c) => c,
                Err(_) => continue,
            };
            let mut r = BufReader::new(reader);
            if r.read_line(&mut line).unwrap_or(0) == 0 {
                continue;
            }
            let trimmed = line.trim_end_matches(['\r', '\n']);
            let Some(rest) = trimmed.strip_prefix(MAGIC) else {
                let _ = s.write_all(b"NO\n");
                continue;
            };
            let args: Vec<String> = serde_json::from_str(rest).unwrap_or_default();
            deliver(args, &q);
            let _ = s.write_all(b"OK\n");
            let _ = s.flush();
        }
    });
    queue
}

/// 把转发来的参数交给主实例：需要主窗口的动作先把主窗口拉出来，再把动作压进队列并通知前端
fn deliver(args: Vec<String>, queue: &Queue) {
    let act = crate::parse_launch_args_from(args);
    let needs_main = match &act {
        None => true,
        Some(a) => matches!(a.action.as_str(), "open" | "compress" | "assoc-setup"),
    };
    if let Some(app) = APP.get() {
        if needs_main {
            if let Some(m) = app.get_webview_window("main") {
                if let Some(st) = app.try_state::<crate::AppState>() {
                    *st.cli_hidden_origin.lock().unwrap() = false;
                }
                let _ = m.unminimize();
                let _ = m.show();
                let _ = m.set_focus();
            }
        }
        if let Some(a) = act {
            queue.lock().unwrap().push_back(a);
            let _ = app.emit_to("main", "launch-request", ());
        }
    } else if let Some(a) = act {
        queue.lock().unwrap().push_back(a);
    }
}

/// 后启动的进程：把本次启动参数转发给已运行的实例；成功返回 true（调用方直接退出即可）
pub fn forward_to_primary(args: Vec<String>) -> bool {
    let Some(pf) = port_file() else { return false };
    let Ok(txt) = std::fs::read_to_string(&pf) else { return false };
    let Ok(port) = txt.trim().parse::<u16>() else { return false };
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_millis(500)) else {
        return false;
    };
    let _ = s.set_write_timeout(Some(Duration::from_millis(800)));
    let _ = s.set_read_timeout(Some(Duration::from_millis(1200)));
    let payload = format!(
        "{}{}\n",
        MAGIC,
        serde_json::to_string(&args).unwrap_or_else(|_| "[]".to_string())
    );
    if s.write_all(payload.as_bytes()).is_err() {
        return false;
    }
    let _ = s.flush();
    let mut resp = String::new();
    let mut r = BufReader::new(s);
    let _ = r.read_line(&mut resp);
    resp.trim() == "OK"
}
