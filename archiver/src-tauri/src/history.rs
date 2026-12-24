//! 本机持久化的小数据：最近打开的压缩包、压缩包本地注释。
//! 存放于 `%APPDATA%\com.rin75.bunnyzip\`（与密码管理器同目录）。

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_RECENT: usize = 12;

#[derive(Clone, Serialize, Deserialize)]
struct StoredRecent {
    path: String,
    name: String,
    time: u64,
}

#[derive(Clone, Serialize)]
pub struct RecentItem {
    pub path: String,
    pub name: String,
    pub time: u64,
    pub exists: bool,
}

fn config_dir() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        })?;
    Some(base.join("com.rin75.bunnyzip"))
}

fn recent_path() -> Option<PathBuf> {
    Some(config_dir()?.join("recent.json"))
}

fn comments_path() -> Option<PathBuf> {
    Some(config_dir()?.join("comments.json"))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn path_key(path: &str) -> String {
    path.replace('/', "\\").to_lowercase()
}

fn load_stored() -> Vec<StoredRecent> {
    let Some(p) = recent_path() else {
        return Vec::new();
    };
    let Ok(raw) = std::fs::read(&p) else {
        return Vec::new();
    };
    serde_json::from_slice::<Vec<StoredRecent>>(&raw).unwrap_or_default()
}

fn save_stored(items: &[StoredRecent]) {
    let Some(p) = recent_path() else { return };
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(raw) = serde_json::to_vec_pretty(items) {
        let _ = std::fs::write(&p, raw);
    }
}

fn display_name(path: &str) -> String {
    PathBuf::from(path)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| path.to_string())
}

/// 记录一次成功打开的压缩包（置顶、去重、最多保留 12 条）
pub fn add_recent(path: &str) {
    let path = path.trim();
    if path.is_empty() {
        return;
    }
    let key = path_key(path);
    let mut items = load_stored();
    items.retain(|it| path_key(&it.path) != key);
    items.insert(
        0,
        StoredRecent {
            path: path.to_string(),
            name: display_name(path),
            time: now_ms(),
        },
    );
    items.truncate(MAX_RECENT);
    save_stored(&items);
}

pub fn list_recent() -> Vec<RecentItem> {
    load_stored()
        .into_iter()
        .map(|it| RecentItem {
            exists: PathBuf::from(&it.path).exists(),
            path: it.path,
            name: it.name,
            time: it.time,
        })
        .collect()
}

pub fn clear_recent() {
    save_stored(&[]);
}

pub fn remove_recent(path: &str) {
    let key = path_key(path);
    let mut items = load_stored();
    let before = items.len();
    items.retain(|it| path_key(&it.path) != key);
    if items.len() != before {
        save_stored(&items);
    }
}

fn load_comments() -> HashMap<String, String> {
    let Some(p) = comments_path() else {
        return HashMap::new();
    };
    let Ok(raw) = std::fs::read(&p) else {
        return HashMap::new();
    };
    serde_json::from_slice::<HashMap<String, String>>(&raw).unwrap_or_default()
}

fn save_comments(map: &HashMap<String, String>) -> Result<(), String> {
    let p = comments_path().ok_or_else(|| "无法确定数据目录".to_string())?;
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("无法创建数据目录：{}", e))?;
    }
    let raw = serde_json::to_vec_pretty(map).map_err(|e| format!("序列化注释失败：{}", e))?;
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, &raw).map_err(|e| format!("写入注释失败：{}", e))?;
    if std::fs::rename(&tmp, &p).is_err() {
        let _ = std::fs::copy(&tmp, &p);
        let _ = std::fs::remove_file(&tmp);
    }
    Ok(())
}

pub fn get_comment(path: &str) -> String {
    load_comments()
        .get(&path_key(path))
        .cloned()
        .unwrap_or_default()
}

pub fn set_comment(path: &str, comment: &str) -> Result<(), String> {
    let mut map = load_comments();
    let key = path_key(path);
    let text = comment.trim_end().to_string();
    if text.trim().is_empty() {
        map.remove(&key);
    } else {
        map.insert(key, text);
    }
    save_comments(&map)
}
