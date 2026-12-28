//! 自动更新：从 GitHub Releases 检查新版本、下载安装包并静默安装。
//!
//! 默认更新源：`https://api.github.com/repos/Nimoo27/BunnyZip/releases/latest`
//! （取 `tag_name` 作为版本号，`body` 作为更新说明，资产中名为 `BunnyZip-Setup*.exe` 的安装包用于自动更新）。
//! 可用环境变量 `BUNNYZIP_UPDATE_URL` 或 `%APPDATA%\com.rin75.bunnyzip\update_url.txt` 第一行覆盖为自建清单，
//! 清单格式：`{ "version": "1.3.0", "url": "https://...", "notes": "说明", "asset_url": "安装包直链",
//! "asset_name": "BunnyZip-Setup-1.3.0.exe", "asset_size": 123, "sha256": "..." }`，除 version 外均可省略。

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// 用户点了更新弹窗的关闭/取消时置位；每次下载开始前复位
static CANCEL: AtomicBool = AtomicBool::new(false);
/// 同一时刻只允许一个更新下载任务（取消后立刻重试时避免两个任务同时写一个文件）
static DOWNLOADING: AtomicBool = AtomicBool::new(false);
/// 被用户取消时的统一错误文案
pub const CANCELED: &str = "已取消更新";

pub fn cancel_download() {
    CANCEL.store(true, Ordering::SeqCst);
}

fn cancelled() -> bool {
    CANCEL.load(Ordering::SeqCst)
}

struct DownloadGuard;
impl Drop for DownloadGuard {
    fn drop(&mut self) {
        DOWNLOADING.store(false, Ordering::SeqCst);
    }
}

pub const API_LATEST: &str = "https://api.github.com/repos/Nimoo27/BunnyZip/releases/latest";
pub const RELEASES_PAGE: &str = "https://github.com/Nimoo27/BunnyZip/releases";
/// 仓库内置的更新清单镜像（随每次发版更新）：不走 api.github.com，不受匿名 60 次/小时/IP 限额影响
pub const MANIFEST_MIRRORS: [&str; 2] = [
    "https://cdn.jsdelivr.net/gh/Nimoo27/BunnyZip@main/docs/update/latest.json",
    "https://raw.githubusercontent.com/Nimoo27/BunnyZip/main/docs/update/latest.json",
];
/// 非 API 的发布订阅（github.com 直接提供）：API 与清单镜像都不可用时的最后兜底
pub const ATOM_FEED: &str = "https://github.com/Nimoo27/BunnyZip/releases.atom";

#[derive(Serialize, Clone, Debug)]
pub struct UpdateCheck {
    pub current: String,
    pub latest: String,
    pub has_update: bool,
    /// 是否成功读取到了更新源（GitHub 仓库还没有 Release 时为 false）
    pub configured: bool,
    pub source: String,
    pub url: String,
    pub notes: String,
    pub asset_url: String,
    pub asset_name: String,
    pub asset_size: u64,
    pub sha256: String,
    pub published_at: String,
}

#[derive(Serialize, Clone)]
pub struct UpdateProgress {
    pub done: u64,
    pub total: u64,
}

#[derive(Deserialize)]
struct Manifest {
    #[serde(alias = "latest")]
    version: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    notes: String,
    #[serde(default)]
    asset_url: String,
    #[serde(default)]
    asset_name: String,
    #[serde(default)]
    asset_size: u64,
    #[serde(default)]
    sha256: String,
}

#[derive(Deserialize)]
struct GhAsset {
    #[serde(default)]
    name: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    browser_download_url: String,
    #[serde(default)]
    digest: Option<String>,
}

#[derive(Deserialize)]
struct GhRelease {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    published_at: String,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

fn config_dir() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("APPDATA")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        })?;
    Some(base.join("com.rin75.bunnyzip"))
}

fn feed_url() -> Option<String> {
    if let Ok(u) = std::env::var("BUNNYZIP_UPDATE_URL") {
        let u = u.trim().to_string();
        if !u.is_empty() {
            return Some(u);
        }
    }
    let p = config_dir()?.join("update_url.txt");
    let text = std::fs::read_to_string(p).ok()?;
    text.lines()
        .map(|l| l.trim())
        .find(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|s| s.to_string())
}

fn parse_version(v: &str) -> Vec<u64> {
    // 只取核心数字段：先去掉预发布（-beta）与构建元数据（+xxx）部分
    let core = v.trim().trim_start_matches(['v', 'V']);
    let core = core.split(['-', '+']).next().unwrap_or("");
    core.split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<u64>().ok())
        .collect()
}

fn parse_prerelease(v: &str) -> Option<Vec<String>> {
    let s = v.trim().trim_start_matches(['v', 'V']);
    let s = s.split('+').next().unwrap_or(s);
    let idx = s.find('-')?;
    let pre = &s[idx + 1..];
    if pre.is_empty() {
        return None;
    }
    Some(pre.split('.').map(|x| x.to_string()).collect())
}

/// 语义化版本预发布标识比较：无预发布 > 有预发布；逐段比较，数字段按数值、且低于字母段。
fn cmp_prerelease(a: &Option<Vec<String>>, b: &Option<Vec<String>>) -> std::cmp::Ordering {
    use std::cmp::Ordering::*;
    match (a, b) {
        (None, None) => Equal,
        (None, Some(_)) => Greater,
        (Some(_), None) => Less,
        (Some(x), Some(y)) => {
            for i in 0..x.len().max(y.len()) {
                match (x.get(i), y.get(i)) {
                    (None, None) => break,
                    (None, Some(_)) => return Less,
                    (Some(_), None) => return Greater,
                    (Some(p), Some(q)) => {
                        let ord = match (p.parse::<u64>(), q.parse::<u64>()) {
                            (Ok(px), Ok(qx)) => px.cmp(&qx),
                            (Ok(_), Err(_)) => Less,
                            (Err(_), Ok(_)) => Greater,
                            (Err(_), Err(_)) => p.cmp(q),
                        };
                        if ord != Equal {
                            return ord;
                        }
                    }
                }
            }
            Equal
        }
    }
}

pub fn version_is_newer(latest: &str, current: &str) -> bool {
    let a = parse_version(latest);
    let b = parse_version(current);
    for i in 0..a.len().max(b.len()) {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        if x != y {
            return x > y;
        }
    }
    cmp_prerelease(&parse_prerelease(latest), &parse_prerelease(current))
        == std::cmp::Ordering::Greater
}

fn is_installer_name(name: &str) -> bool {
    let n = name.trim().to_ascii_lowercase();
    n.starts_with("bunnyzip-setup")
        && n.ends_with(".exe")
        && !n.contains('/')
        && !n.contains('\\')
        && !n.contains("..")
}

pub fn updates_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("com.rin75.bunnyzip").join("updates")
}

#[cfg(windows)]
mod http {
    use std::ffi::c_void;
    use std::fs::File;
    use std::io::{BufWriter, Write};
    use std::path::Path;
    use std::ptr;

    #[link(name = "winhttp")]
    extern "system" {
        fn WinHttpOpen(
            psz_agent: *const u16,
            dw_access_type: u32,
            psz_proxy: *const u16,
            psz_proxy_bypass: *const u16,
            dw_flags: u32,
        ) -> *mut c_void;
        fn WinHttpConnect(
            h_session: *mut c_void,
            pswz_server_name: *const u16,
            n_server_port: u16,
            dw_reserved: u32,
        ) -> *mut c_void;
        fn WinHttpOpenRequest(
            h_connect: *mut c_void,
            pwsz_verb: *const u16,
            pwsz_object_name: *const u16,
            pwsz_version: *const u16,
            pwsz_referrer: *const u16,
            ppwsz_accept_types: *const *const u16,
            dw_flags: u32,
        ) -> *mut c_void;
        fn WinHttpSendRequest(
            h_request: *mut c_void,
            lpsz_headers: *const u16,
            dw_headers_length: u32,
            lp_optional: *mut c_void,
            dw_optional_length: u32,
            dw_total_length: u32,
            dw_context: usize,
        ) -> i32;
        fn WinHttpReceiveResponse(h_request: *mut c_void, lp_reserved: *mut c_void) -> i32;
        fn WinHttpQueryHeaders(
            h_request: *mut c_void,
            dw_info_level: u32,
            pwsz_name: *const u16,
            lp_buffer: *mut c_void,
            lpdw_buffer_length: *mut u32,
            lpdw_index: *mut u32,
        ) -> i32;
        fn WinHttpQueryDataAvailable(
            h_request: *mut c_void,
            lpdw_number_of_bytes_available: *mut u32,
        ) -> i32;
        fn WinHttpReadData(
            h_request: *mut c_void,
            lp_buffer: *mut c_void,
            dw_number_of_bytes_to_read: u32,
            lpdw_number_of_bytes_read: *mut u32,
        ) -> i32;
        fn WinHttpSetTimeouts(
            h_internet: *mut c_void,
            resolve_timeout: i32,
            connect_timeout: i32,
            send_timeout: i32,
            receive_timeout: i32,
        ) -> i32;
        fn WinHttpSetOption(
            h_internet: *mut c_void,
            dw_option: u32,
            lp_buffer: *mut c_void,
            dw_buffer_length: u32,
        ) -> i32;
        fn WinHttpCloseHandle(h_internet: *mut c_void) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetLastError() -> u32;
    }
    fn last_err() -> u32 {
        unsafe { GetLastError() }
    }

    struct Handle(*mut c_void);
    impl Drop for Handle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn normalize_proxy(v: &str) -> String {
        let mut s = v.trim().to_string();
        let lower = s.to_ascii_lowercase();
        for p in [
            "http://",
            "https://",
            "socks5h://",
            "socks5://",
            "socks4://",
            "socks://",
        ] {
            if lower.starts_with(p) {
                s = s[p.len()..].to_string();
                break;
            }
        }
        if let Some(i) = s.find('/') {
            s.truncate(i);
        }
        if let Some(i) = s.rfind('@') {
            s = s[i + 1..].to_string();
        }
        s
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn RegOpenKeyExW(
            hkey: usize,
            subkey: *const u16,
            options: u32,
            sam: u32,
            result: *mut usize,
        ) -> i32;
        fn RegQueryValueExW(
            hkey: usize,
            value_name: *const u16,
            reserved: *mut u32,
            typ: *mut u32,
            data: *mut u8,
            size: *mut u32,
        ) -> i32;
        fn RegCloseKey(hkey: usize) -> i32;
    }

    fn reg_read_dword(key: usize, name: &str) -> Option<u32> {
        let n = wide(name);
        let mut typ: u32 = 0;
        let mut val: u32 = 0;
        let mut size: u32 = 4;
        let rc = unsafe {
            RegQueryValueExW(
                key,
                n.as_ptr(),
                ptr::null_mut(),
                &mut typ,
                &mut val as *mut u32 as *mut u8,
                &mut size,
            )
        };
        if rc == 0 {
            Some(val)
        } else {
            None
        }
    }

    fn reg_read_str(key: usize, name: &str) -> Option<String> {
        let n = wide(name);
        let mut typ: u32 = 0;
        let mut size: u32 = 0;
        let rc = unsafe {
            RegQueryValueExW(key, n.as_ptr(), ptr::null_mut(), &mut typ, ptr::null_mut(), &mut size)
        };
        if rc != 0 || size == 0 || size > 8192 {
            return None;
        }
        let mut buf = vec![0u8; size as usize + 2];
        let mut size2 = size;
        let rc = unsafe {
            RegQueryValueExW(key, n.as_ptr(), ptr::null_mut(), &mut typ, buf.as_mut_ptr(), &mut size2)
        };
        if rc != 0 {
            return None;
        }
        let wide_buf: Vec<u16> = buf
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let len = wide_buf.iter().position(|&c| c == 0).unwrap_or(wide_buf.len());
        String::from_utf16(&wide_buf[..len]).ok()
    }

    /// 读取 Windows「Internet 选项」里的系统代理（Clash / v2ray 等开启“系统代理”时写的就是这里）
    fn system_proxy() -> Option<(String, String)> {
        let sub = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings");
        let mut key: usize = 0;
        let rc = unsafe { RegOpenKeyExW(0x8000_0001, sub.as_ptr(), 0, 0x0001, &mut key) };
        if rc != 0 {
            return None;
        }
        let enabled = reg_read_dword(key, "ProxyEnable").unwrap_or(0);
        let server = reg_read_str(key, "ProxyServer");
        let ov = reg_read_str(key, "ProxyOverride").unwrap_or_default();
        unsafe { RegCloseKey(key) };
        if enabled == 0 {
            return None;
        }
        let server = server?;
        let s = server.trim();
        if s.is_empty() {
            return None;
        }
        let pick = if s.contains('=') {
            let mut https_one: Option<String> = None;
            let mut http_one: Option<String> = None;
            for part in s.split(';') {
                if let Some((k, v)) = part.split_once('=') {
                    let k = k.trim().to_ascii_lowercase();
                    let v = v.trim().to_string();
                    if k == "https" {
                        https_one = Some(v.clone());
                    }
                    if k == "http" {
                        http_one = Some(v);
                    }
                }
            }
            https_one.or(http_one)?
        } else {
            s.to_string()
        };
        Some((normalize_proxy(&pick), ov))
    }

    /// 返回 (WinHttpOpen 的访问类型, 代理宽字符串, 绕过列表宽字符串)
    /// 代理优先级：环境变量 HTTPS_PROXY/HTTP_PROXY/ALL_PROXY -> Windows 系统代理 -> 直连
    fn proxy_config() -> (u32, Option<Vec<u16>>, Option<Vec<u16>>) {
        const ACCESS_NO_PROXY: u32 = 1;
        const ACCESS_NAMED_PROXY: u32 = 3;
        fn push_bypass(list: &mut Vec<String>, item: &str) {
            // WinHTTP 的绕过列表不接受 IPv6 字面量与带端口的项，整条列表会因此报 87（参数错误）
            let it = item.trim();
            if it.is_empty() || it.contains(':') {
                return;
            }
            if !it
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '*' | '-' | '_' | '<' | '>'))
            {
                return;
            }
            if !list.iter().any(|x| x == it) {
                list.push(it.to_string());
            }
        }
        let mut bypass: Vec<String> = Vec::new();
        if let Ok(np) = std::env::var("NO_PROXY").or_else(|_| std::env::var("no_proxy")) {
            for p in np.split(|c| c == ',' || c == ';') {
                push_bypass(&mut bypass, p);
            }
        }
        let env_p = ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"]
            .iter()
            .find_map(|k| std::env::var(k).ok())
            .map(|v| normalize_proxy(&v))
            .filter(|v| !v.is_empty());
        let picked = if let Some(p) = env_p {
            Some((p, bypass))
        } else if let Some((p, ov)) = system_proxy() {
            for item in ov.split(|c| c == ';' || c == ',') {
                push_bypass(&mut bypass, item);
            }
            Some((p, bypass))
        } else {
            None
        };
        match picked {
            Some((p, b)) => {
                let pw = wide(&p);
                let bw = if b.is_empty() {
                    None
                } else {
                    Some(wide(&b.join(";")))
                };
                (ACCESS_NAMED_PROXY, Some(pw), bw)
            }
            None => (ACCESS_NO_PROXY, None, None),
        }
    }

    fn split_url(url: &str) -> Result<(bool, String, u16, String), String> {
        let (https, rest) = if let Some(r) = url.strip_prefix("https://") {
            (true, r)
        } else if let Some(r) = url.strip_prefix("http://") {
            (false, r)
        } else {
            return Err("更新源地址必须以 http:// 或 https:// 开头".into());
        };
        let (hostport, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        if hostport.is_empty() {
            return Err("更新源地址缺少主机名".into());
        }
        let (host, port) = if let Some((h, p)) = hostport.rsplit_once(':') {
            if let Ok(port) = p.parse::<u16>() {
                (h.to_string(), port)
            } else {
                (hostport.to_string(), if https { 443 } else { 80 })
            }
        } else {
            (hostport.to_string(), if https { 443 } else { 80 })
        };
        Ok((https, host, port, path.to_string()))
    }

    pub(super) struct Response {
        request: Handle,
        _connect: Handle,
        _session: Handle,
    }

    fn open(url: &str, headers: &str, follow: bool) -> Result<Response, String> {
        let (https, host, port, path) = split_url(url)?;
        unsafe {
            let agent = wide("BunnyZip");
            let (access, proxy_w, bypass_w) = proxy_config();
            let proxy_ptr = proxy_w.as_ref().map_or(ptr::null(), |v| v.as_ptr());
            let bypass_ptr = bypass_w.as_ref().map_or(ptr::null(), |v| v.as_ptr());
            let session = Handle(WinHttpOpen(agent.as_ptr(), access, proxy_ptr, bypass_ptr, 0));
            if session.0.is_null() {
                return Err(format!(
                    "无法初始化网络会话（错误 {}，代理 {}）",
                    last_err(),
                    if access == 3 { "已启用" } else { "直连" }
                ));
            }
            let _ = WinHttpSetTimeouts(session.0, 8000, 8000, 10000, 30000);
            let host_w = wide(&host);
            let connect = Handle(WinHttpConnect(session.0, host_w.as_ptr(), port, 0));
            if connect.0.is_null() {
                return Err("无法连接更新服务器".into());
            }
            let verb = wide("GET");
            let path_w = wide(&path);
            let flags: u32 = if https { 0x0080_0000 } else { 0 };
            let request = Handle(WinHttpOpenRequest(
                connect.0,
                verb.as_ptr(),
                path_w.as_ptr(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                flags,
            ));
            if request.0.is_null() {
                return Err("无法创建更新请求".into());
            }
            if follow {
                // WINHTTP_OPTION_REDIRECT_POLICY = 88, WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS = 2
                // GitHub 的资产下载地址会 302 跳转到 objects.githubusercontent.com
                let policy: u32 = 2;
                let _ = WinHttpSetOption(
                    request.0,
                    88,
                    &policy as *const u32 as *mut c_void,
                    4,
                );
            }
            let hw = wide(headers);
            let (hp, hl) = if headers.is_empty() {
                (ptr::null(), 0u32)
            } else {
                (hw.as_ptr(), (hw.len() - 1) as u32)
            };
            if WinHttpSendRequest(request.0, hp, hl, ptr::null_mut(), 0, 0, 0) == 0 {
                return Err("发送请求失败".into());
            }
            if WinHttpReceiveResponse(request.0, ptr::null_mut()) == 0 {
                return Err("读取更新服务器响应失败".into());
            }
            Ok(Response {
                request,
                _connect: connect,
                _session: session,
            })
        }
    }

    impl Response {
        pub fn status(&self) -> u32 {
            let mut status: u32 = 0;
            let mut len: u32 = std::mem::size_of::<u32>() as u32;
            let ok = unsafe {
                WinHttpQueryHeaders(
                    self.request.0,
                    0x2000_0013, // WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER
                    ptr::null(),
                    &mut status as *mut u32 as *mut c_void,
                    &mut len,
                    ptr::null_mut(),
                )
            };
            if ok == 0 {
                0
            } else {
                status
            }
        }

        pub fn content_length(&self) -> u64 {
            let mut len: u32 = 0;
            let mut sz: u32 = std::mem::size_of::<u32>() as u32;
            let ok = unsafe {
                WinHttpQueryHeaders(
                    self.request.0,
                    0x2000_0005, // WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER
                    ptr::null(),
                    &mut len as *mut u32 as *mut c_void,
                    &mut sz,
                    ptr::null_mut(),
                )
            };
            if ok == 0 {
                0
            } else {
                len as u64
            }
        }

        pub fn read_chunk(&self, buf: &mut [u8]) -> Result<usize, String> {
            unsafe {
                let mut avail: u32 = 0;
                if WinHttpQueryDataAvailable(self.request.0, &mut avail) == 0 {
                    return Err("读取响应失败".into());
                }
                if avail == 0 {
                    return Ok(0);
                }
                let want = avail.min(buf.len() as u32);
                let mut read: u32 = 0;
                if WinHttpReadData(
                    self.request.0,
                    buf.as_mut_ptr() as *mut c_void,
                    want,
                    &mut read,
                ) == 0
                {
                    return Err("读取响应数据失败".into());
                }
                Ok(read as usize)
            }
        }
    }

    pub fn get_text(url: &str, headers: &str) -> Result<(u32, String), String> {
        let resp = open(url, headers, true)?;
        let status = resp.status();
        if status != 200 {
            return Ok((status, String::new()));
        }
        let mut body: Vec<u8> = Vec::new();
        let mut buf = [0u8; 32 * 1024];
        loop {
            let n = resp.read_chunk(&mut buf)?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&buf[..n]);
            if body.len() > 1024 * 1024 {
                return Err("更新信息过大".into());
            }
        }
        String::from_utf8(body)
            .map(|s| (status, s))
            .map_err(|_| "更新信息不是有效的 UTF-8 文本".to_string())
    }

    impl Response {
    /// 读取响应头 `Content-Range: bytes start-end/total`
    pub fn content_range(&self) -> Option<(u64, u64, u64)> {
        let mut buf = [0u16; 96];
        let mut len: u32 = (buf.len() * 2) as u32;
        let name = wide("Content-Range");
        let ok = unsafe {
            WinHttpQueryHeaders(
                self.request.0,
                0xFFFF, // WINHTTP_QUERY_CUSTOM
                name.as_ptr(),
                buf.as_mut_ptr() as *mut c_void,
                &mut len,
                ptr::null_mut(),
            )
        };
        if ok == 0 || len < 2 {
            return None;
        }
        let n = ((len as usize + 1) / 2).min(buf.len());
        let s = String::from_utf16_lossy(&buf[..n]);
        let s = s.trim_end_matches('\0').trim();
        let rest = s.strip_prefix("bytes")?.trim();
        let (range, total) = rest.split_once('/')?;
        let total: u64 = total.trim().parse().ok()?;
        let (a, b) = range.trim().split_once('-')?;
        Some((a.trim().parse().ok()?, b.trim().parse().ok()?, total))
    }
    }

    /// 分段下载的最小包体大小：小于该值直接单连接
    const PARALLEL_MIN: u64 = 1024 * 1024;
    /// 每个分块的大小：小块动态排队，快连接可以多领几块，不会被慢连接拖死
    const CHUNK_SIZE: u64 = 1024 * 1024;
    /// 并发下载连接数（工作线程数）
    const PARALLEL_PARTS: usize = 8;
    /// 单个分块失败后的最大重试次数（重试从已写入位置继续，不从头下）
    const CHUNK_RETRIES: u32 = 3;

    /// 探测服务器是否支持 Range（GitHub Release 资产均支持）以及总大小
    fn probe_range(url: &str) -> Option<u64> {
        let resp = open(
            url,
            "User-Agent: BunnyZip\r\nAccept: */*\r\nRange: bytes=0-0\r\n",
            true,
        )
        .ok()?;
        if resp.status() != 206 {
            return None;
        }
        let (_, _, total) = resp.content_range()?;
        if total < PARALLEL_MIN {
            return None;
        }
        Some(total)
    }

    /// 下载 [pos, end] 区间并写入文件；`pos` 随已落盘字节推进，
    /// 中途断线后再次调用会带着最新 `pos` 继续请求 Range，不会重复下载已写入部分。
    fn download_range_into(
        url: &str,
        file: &File,
        pos: &mut u64,
        end: u64,
        done: &std::sync::atomic::AtomicU64,
        abort: &std::sync::atomic::AtomicBool,
    ) -> Result<(), String> {
        use std::os::windows::fs::FileExt;
        use std::sync::atomic::Ordering as Ord;
        let headers = format!(
            "User-Agent: BunnyZip\r\nAccept: */*\r\nRange: bytes={}-{}\r\n",
            *pos, end
        );
        let resp = open(url, &headers, true)?;
        let status = resp.status();
        if status != 206 {
            return Err(format!("分段下载返回状态 {}", status));
        }
        let mut buf = vec![0u8; 64 * 1024];
        while *pos <= end {
            if abort.load(Ord::SeqCst) {
                return Err("已中止".into());
            }
            if super::cancelled() {
                return Err(super::CANCELED.to_string());
            }
            let want = ((end - *pos + 1) as usize).min(buf.len());
            let n = resp.read_chunk(&mut buf[..want])?;
            if n == 0 {
                return Err("连接提前中断".into());
            }
            file.seek_write(&buf[..n], *pos)
                .map_err(|e| format!("写入更新文件失败：{}", e))?;
            *pos += n as u64;
            done.fetch_add(n as u64, Ord::Relaxed);
        }
        Ok(())
    }

    /// 多连接分块并行下载（1 MiB 一块，8 个工作线程动态领块，写入同一文件的对应偏移）。
    /// 单块超时/断流只重试该块并从已写入位置续传，进度不会倒退，更不会整包从 0 重下。
    fn download_parallel(
        url: &str,
        dest: &Path,
        total: u64,
        on_progress: &mut dyn FnMut(u64, u64),
    ) -> Result<u64, String> {
        use std::sync::atomic::{AtomicBool as Flag, AtomicU64, AtomicUsize, Ordering as Ord};

        let file = File::create(dest).map_err(|e| format!("无法创建更新文件：{}", e))?;
        file.set_len(total)
            .map_err(|e| format!("无法创建更新文件：{}", e))?;
        let nchunks = ((total + CHUNK_SIZE - 1) / CHUNK_SIZE) as usize;
        let workers_n = PARALLEL_PARTS.min(nchunks).max(1);
        let next = AtomicUsize::new(0);
        let done = AtomicU64::new(0);
        let abort = Flag::new(false);
        let mut errors: Vec<String> = Vec::new();
        std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for _ in 0..workers_n {
                let file_ref = &file;
                let done_ref = &done;
                let abort_ref = &abort;
                let next_ref = &next;
                handles.push(scope.spawn(move || -> Result<(), String> {
                    loop {
                        if super::cancelled() {
                            return Err(super::CANCELED.to_string());
                        }
                        if abort_ref.load(Ord::SeqCst) {
                            return Err("已中止".into());
                        }
                        let idx = next_ref.fetch_add(1, Ord::SeqCst);
                        if idx >= nchunks {
                            return Ok(());
                        }
                        let start = idx as u64 * CHUNK_SIZE;
                        let end = ((start + CHUNK_SIZE).min(total)) - 1;
                        let mut pos = start;
                        let mut attempt: u32 = 0;
                        loop {
                            if super::cancelled() {
                                return Err(super::CANCELED.to_string());
                            }
                            if abort_ref.load(Ord::SeqCst) {
                                return Err("已中止".into());
                            }
                            match download_range_into(url, file_ref, &mut pos, end, done_ref, abort_ref) {
                                Ok(()) => break,
                                Err(e) => {
                                    if super::cancelled() {
                                        return Err(super::CANCELED.to_string());
                                    }
                                    if e == super::CANCELED {
                                        return Err(e);
                                    }
                                    attempt += 1;
                                    if attempt > CHUNK_RETRIES {
                                        abort_ref.store(true, Ord::SeqCst);
                                        return Err(format!("第 {} 块下载失败：{}", idx + 1, e));
                                    }
                                    // 退避后从 pos（已写入位置）继续，不重下已拿到的那部分
                                    for _ in 0..attempt {
                                        if abort_ref.load(Ord::SeqCst) || super::cancelled() {
                                            break;
                                        }
                                        std::thread::sleep(std::time::Duration::from_millis(400));
                                    }
                                }
                            }
                        }
                    }
                }));
            }
            loop {
                if super::cancelled() {
                    abort.store(true, Ord::SeqCst);
                }
                on_progress(done.load(Ord::Relaxed).min(total), total);
                if handles.iter().all(|h| h.is_finished()) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(60));
            }
            for h in handles {
                match h.join() {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => errors.push(e),
                    Err(_) => errors.push("下载线程异常".into()),
                }
            }
        });
        if super::cancelled() {
            return Err(super::CANCELED.to_string());
        }
        // 优先报告真正的失败原因，而不是其它线程被中止时的“已中止”
        if let Some(e) = errors.into_iter().find(|e| e != "已中止") {
            return Err(e);
        }
        let d = done.load(Ord::Relaxed);
        if d < total {
            return Err("分段下载数据不完整".into());
        }
        on_progress(d, total);
        Ok(d)
    }

    fn download_single(
        url: &str,
        dest: &Path,
        on_progress: &mut dyn FnMut(u64, u64),
    ) -> Result<u64, String> {
        let resp = open(url, "User-Agent: BunnyZip\r\nAccept: */*\r\n", true)?;
        let status = resp.status();
        if status != 200 {
            return Err(format!("下载服务器返回状态 {}", status));
        }
        let total = resp.content_length();
        let file = File::create(dest).map_err(|e| format!("无法创建更新文件：{}", e))?;
        let mut w = BufWriter::with_capacity(256 * 1024, file);
        let mut buf = vec![0u8; 128 * 1024];
        let mut done: u64 = 0;
        on_progress(0, total);
        loop {
            if super::cancelled() {
                return Err(super::CANCELED.to_string());
            }
            let n = resp.read_chunk(&mut buf)?;
            if n == 0 {
                break;
            }
            w.write_all(&buf[..n])
                .map_err(|e| format!("写入更新文件失败：{}", e))?;
            done += n as u64;
            if super::cancelled() {
                return Err(super::CANCELED.to_string());
            }
            on_progress(done, total);
        }
        w.flush().map_err(|e| format!("写入更新文件失败：{}", e))?;
        drop(w);
        Ok(done)
    }

    pub fn download(
        url: &str,
        dest: &Path,
        on_progress: &mut dyn FnMut(u64, u64),
    ) -> Result<u64, String> {
        if let Some(total) = probe_range(url) {
            // 支持 Range：只走分块并行下载。失败时直接报错并保留（或由上层清理）本次结果，
            // 绝不回退到单连接从 0 重下——那会让跑到末尾的进度条突然归零重来。
            return download_parallel(url, dest, total, on_progress);
        }
        download_single(url, dest, on_progress)
    }
}

#[cfg(not(windows))]
mod http {
    use std::path::Path;

    pub fn get_text(_url: &str, _headers: &str) -> Result<(u32, String), String> {
        Err("当前平台不支持在线检查更新".into())
    }

    pub fn download(
        _url: &str,
        _dest: &Path,
        _on_progress: &mut dyn FnMut(u64, u64),
    ) -> Result<u64, String> {
        Err("当前平台不支持在线更新".into())
    }
}

fn parse_manifest(text: &str) -> Result<Manifest, String> {
    serde_json::from_str(text.trim_start_matches('\u{feff}').trim())
        .map_err(|e| format!("更新清单格式错误：{}", e))
}

fn manifest_to_check(current: &str, manifest: Manifest, source: &str) -> Result<UpdateCheck, String> {
    let latest = manifest
        .version
        .trim()
        .trim_start_matches(['v', 'V'])
        .to_string();
    if latest.is_empty() {
        return Err("更新清单缺少版本号".into());
    }
    let has_update = version_is_newer(&latest, current);
    Ok(UpdateCheck {
        current: current.to_string(),
        latest,
        has_update,
        configured: true,
        source: source.to_string(),
        url: if manifest.url.trim().is_empty() {
            RELEASES_PAGE.to_string()
        } else {
            manifest.url.trim().to_string()
        },
        notes: manifest.notes.trim().to_string(),
        asset_url: manifest.asset_url.trim().to_string(),
        asset_name: manifest.asset_name.trim().to_string(),
        asset_size: manifest.asset_size,
        sha256: manifest.sha256.trim().to_string(),
        published_at: String::new(),
    })
}

/// 查询 GitHub 最新发布（或自定义清单），与当前版本比较。
/// 依次尝试：自定义清单 → GitHub Releases API → 仓库内清单镜像（jsDelivr / raw）→ 发布 Atom 订阅。
pub fn check() -> Result<UpdateCheck, String> {
    let current = env!("CARGO_PKG_VERSION").to_string();

    // 1) 自定义更新源（自建清单，调试/镜像用）
    if let Some(url) = feed_url() {
        let (status, text) = http::get_text(&url, "User-Agent: BunnyZip\r\n")
            .map_err(|e| format!("无法连接更新源：{}", e))?;
        if status != 200 {
            return Err(format!("更新服务器返回状态 {}", status));
        }
        let manifest = parse_manifest(&text)?;
        return manifest_to_check(&current, manifest, "manifest");
    }

    // 2) 默认：GitHub Releases API（信息最全，含安装包大小与 SHA-256）
    match check_github_api(&current) {
        Ok(r) => Ok(r),
        Err(api_err) => {
            // 3) 匿名 API 限额（60 次/小时/IP）用尽或网络异常：改走仓库内清单镜像，仍可一键更新
            if let Ok(r) = check_manifest_mirrors(&current) {
                return Ok(r);
            }
            // 4) 最后兜底：github.com 公开的发布 Atom 订阅（不受 API 限额影响，但无直链，引导去发布页）
            if let Ok(r) = check_atom_feed(&current) {
                return Ok(r);
            }
            Err(api_err)
        }
    }
}

fn check_github_api(current: &str) -> Result<UpdateCheck, String> {
    let headers = "User-Agent: BunnyZip\r\nAccept: application/vnd.github+json\r\n";
    let (status, text) =
        http::get_text(API_LATEST, headers).map_err(|e| format!("无法连接 GitHub：{}", e))?;
    if status == 404 {
        // 仓库还没有任何 Release
        return Ok(UpdateCheck {
            current: current.to_string(),
            latest: current.to_string(),
            has_update: false,
            configured: false,
            source: "github".into(),
            url: RELEASES_PAGE.into(),
            notes: String::new(),
            asset_url: String::new(),
            asset_name: String::new(),
            asset_size: 0,
            sha256: String::new(),
            published_at: String::new(),
        });
    }
    if status == 403 || status == 429 {
        return Err("GitHub API 请求过于频繁，请稍后再试".into());
    }
    if status != 200 {
        return Err(format!("GitHub 返回状态 {}", status));
    }
    parse_github_release(&text, current)
}

fn parse_github_release(text: &str, current: &str) -> Result<UpdateCheck, String> {
    let rel: GhRelease =
        serde_json::from_str(text).map_err(|e| format!("GitHub 发布信息解析失败：{}", e))?;
    let tag = rel.tag_name.trim().to_string();
    let latest = tag.trim_start_matches(['v', 'V']).to_string();
    if latest.is_empty() {
        return Err("GitHub 发布信息缺少版本号".into());
    }
    let asset = rel.assets.iter().find(|a| is_installer_name(&a.name));
    let sha256 = asset
        .and_then(|a| a.digest.clone())
        .map(|d| {
            d.trim()
                .trim_start_matches("sha256:")
                .to_ascii_lowercase()
        })
        .unwrap_or_default();
    Ok(UpdateCheck {
        has_update: version_is_newer(&tag, current),
        current: current.to_string(),
        latest,
        configured: true,
        source: "github".into(),
        url: if rel.html_url.is_empty() {
            RELEASES_PAGE.into()
        } else {
            rel.html_url
        },
        notes: rel.body.trim().to_string(),
        asset_url: asset.map(|a| a.browser_download_url.clone()).unwrap_or_default(),
        asset_name: asset.map(|a| a.name.clone()).unwrap_or_default(),
        asset_size: asset.map(|a| a.size).unwrap_or(0),
        sha256,
        published_at: rel.published_at,
    })
}

fn fetch_manifest_mirror(url: &str, current: &str) -> Result<UpdateCheck, String> {
    let headers = "User-Agent: BunnyZip\r\nAccept: application/json\r\n";
    let (status, text) = http::get_text(url, headers)?;
    if status != 200 {
        return Err(format!("更新清单镜像返回状态 {}", status));
    }
    let m = parse_manifest(&text)?;
    let r = manifest_to_check(current, m, "github")?;
    // CDN 镜像可能滞后：版本号比当前程序还旧说明是过期缓存，不能当成“已是最新”
    if version_is_newer(current, &r.latest) {
        return Err(format!("更新清单镜像版本过旧（v{}）", r.latest));
    }
    Ok(r)
}

fn check_manifest_mirrors(current: &str) -> Result<UpdateCheck, String> {
    check_manifest_mirrors_from(current, &MANIFEST_MIRRORS)
}

/// 并行查询所有清单镜像，返回版本最新的有效结果。
/// 不能按顺序取第一个成功的响应：jsDelivr 等 CDN 边缘缓存可能长时间停留在旧版本，
/// 会导致更新检查误报“已是最新版本”。只要任一镜像（如 raw）已更新就应取到新版本。
fn check_manifest_mirrors_from(current: &str, urls: &[&str]) -> Result<UpdateCheck, String> {
    let results: Vec<Result<UpdateCheck, String>> = std::thread::scope(|scope| {
        let handles: Vec<_> = urls
            .iter()
            .map(|url| {
                let url = *url;
                scope.spawn(move || fetch_manifest_mirror(url, current))
            })
            .collect();
        handles
            .into_iter()
            .map(|h| {
                h.join()
                    .unwrap_or_else(|_| Err("更新清单镜像线程异常".into()))
            })
            .collect()
    });
    let mut best: Option<UpdateCheck> = None;
    let mut last_err = String::from("更新清单镜像不可用");
    for r in results {
        match r {
            Ok(c) => {
                let replace = match &best {
                    None => true,
                    Some(b) => version_is_newer(&c.latest, &b.latest),
                };
                if replace {
                    best = Some(c);
                }
            }
            Err(e) => last_err = e,
        }
    }
    best.ok_or(last_err)
}

fn check_atom_feed(current: &str) -> Result<UpdateCheck, String> {
    let headers = "User-Agent: BunnyZip\r\nAccept: application/atom+xml, application/xml\r\n";
    let (status, text) = http::get_text(ATOM_FEED, headers)
        .map_err(|e| format!("无法连接 GitHub 发布订阅：{}", e))?;
    if status != 200 {
        return Err(format!("GitHub 发布订阅返回状态 {}", status));
    }
    parse_atom_latest(&text, current)
}

fn parse_atom_latest(xml: &str, current: &str) -> Result<UpdateCheck, String> {
    let start = xml.find("<entry>").ok_or("发布订阅中没有发布条目")?;
    let rest = &xml[start..];
    let end = rest.find("</entry>").unwrap_or(rest.len());
    let entry = &rest[..end];
    let tag = extract_release_tag(entry).ok_or("发布订阅条目缺少版本链接")?;
    let latest = tag.trim().trim_start_matches(['v', 'V']).to_string();
    if latest.is_empty() {
        return Err("发布订阅条目缺少版本号".into());
    }
    let notes = xml_text_between(entry, "<content", "</content>")
        .map(|raw| html_to_text(&decode_xml_entities(&raw)))
        .unwrap_or_default();
    let published_at = xml_text_between(entry, "<updated>", "</updated>").unwrap_or_default();
    Ok(UpdateCheck {
        current: current.to_string(),
        has_update: version_is_newer(&tag, current),
        latest,
        configured: true,
        source: "github".into(),
        url: format!("{}/tag/{}", RELEASES_PAGE, tag),
        notes,
        asset_url: String::new(),
        asset_name: String::new(),
        asset_size: 0,
        sha256: String::new(),
        published_at,
    })
}

fn extract_release_tag(entry: &str) -> Option<String> {
    let key = "/releases/tag/";
    let i = entry.find(key)?;
    let after = &entry[i + key.len()..];
    let end = after
        .find(|c: char| c == '"' || c == '\'' || c == '<' || c.is_whitespace())
        .unwrap_or(after.len());
    let tag = after[..end].trim_matches('/').to_string();
    if tag.is_empty() {
        None
    } else {
        Some(tag)
    }
}

/// 取形如 `<open ...>内容</close>` 或 `<open>内容</close>` 的标签文本。
fn xml_text_between(s: &str, open: &str, close: &str) -> Option<String> {
    let i = s.find(open)?;
    let after_open = &s[i + open.len()..];
    let start = if open.ends_with('>') {
        i + open.len()
    } else {
        i + open.len() + after_open.find('>')? + 1
    };
    let body = &s[start..];
    let j = body.find(close)?;
    Some(body[..j].trim().to_string())
}

fn decode_xml_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        if let Some(j) = after.find(';') {
            let ent = &after[..j];
            if ent.len() <= 12 && ent.chars().all(|c| c.is_ascii_alphanumeric() || c == '#') {
                let named: Option<char> = match ent {
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "amp" => Some('&'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    "nbsp" => Some(' '),
                    _ => None,
                };
                let rep = named.or_else(|| {
                    if let Some(hex) = ent
                        .strip_prefix("#x")
                        .or_else(|| ent.strip_prefix("#X"))
                    {
                        u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
                    } else if let Some(dec) = ent.strip_prefix('#') {
                        dec.parse::<u32>().ok().and_then(char::from_u32)
                    } else {
                        None
                    }
                });
                if let Some(ch) = rep {
                    out.push(ch);
                    rest = &after[j + 1..];
                    continue;
                }
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

/// 把发布说明 HTML 转成纯文本（段落空行分隔、列表逐行）。
fn html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut chars = html.chars();
    while let Some(c) = chars.next() {
        if c != '<' {
            // 源 HTML 里的排版换行按空白处理，换行只由块级标签决定
            out.push(if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c });
            continue;
        }
        let mut tag = String::new();
        for t in chars.by_ref() {
            if t == '>' {
                break;
            }
            if tag.len() < 24 {
                tag.push(t);
            }
        }
        let t = tag.trim().to_ascii_lowercase();
        let closing = t.starts_with('/');
        let name: String = t
            .trim_start_matches('/')
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect();
        if matches!(name.as_str(), "br" | "hr") {
            out.push('\n');
        } else if closing {
            if matches!(name.as_str(), "p" | "ul" | "ol" | "div" | "blockquote" | "pre" | "table") {
                out.push_str("\n\n");
            } else if matches!(
                name.as_str(),
                "li" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "tr"
            ) {
                out.push('\n');
            }
        }
    }
    let decoded = decode_xml_entities(&out);
    let mut lines: Vec<String> = Vec::new();
    for line in decoded.lines() {
        let l = line.trim();
        if l.is_empty() {
            if lines.last().map(|x: &String| !x.is_empty()).unwrap_or(false) {
                lines.push(String::new());
            }
        } else {
            lines.push(l.to_string());
        }
    }
    while lines.last().map(|x| x.is_empty()).unwrap_or(false) {
        lines.pop();
    }
    lines.join("\n")
}

/// 下载更新安装包到 `%LOCALAPPDATA%\com.rin75.bunnyzip\updates\`，返回安装包路径。
pub fn download(
    url: &str,
    name: &str,
    sha256: &str,
    on_progress: &mut dyn FnMut(u64, u64),
) -> Result<String, String> {
    let url = url.trim();
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("更新包地址无效".into());
    }
    let name = name.trim();
    if !is_installer_name(name) {
        return Err("更新包名称无效".into());
    }
    if DOWNLOADING.swap(true, Ordering::SeqCst) {
        return Err("已有更新正在下载，请稍候".into());
    }
    let _guard = DownloadGuard;
    CANCEL.store(false, Ordering::SeqCst);

    let dir = updates_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("无法创建更新目录：{}", e))?;
    let dest = dir.join(name);
    let _ = std::fs::remove_file(&dest);
    let done = match http::download(url, &dest, on_progress) {
        Ok(d) => d,
        Err(e) => {
            let _ = std::fs::remove_file(&dest);
            return Err(e);
        }
    };
    if cancelled() {
        let _ = std::fs::remove_file(&dest);
        return Err(CANCELED.to_string());
    }
    if done == 0 {
        let _ = std::fs::remove_file(&dest);
        return Err("下载的更新包为空".into());
    }
    if !sha256.trim().is_empty() {
        let want = sha256
            .trim()
            .trim_start_matches("sha256:")
            .to_ascii_lowercase();
        let got = sha256_file(&dest)?;
        if got != want {
            let _ = std::fs::remove_file(&dest);
            return Err("更新包校验失败（SHA-256 不匹配），已删除下载的文件".into());
        }
    }
    Ok(dest.to_string_lossy().to_string())
}

/// 以管理员权限静默运行安装包（`/S /AUTOUPDATE=1`），安装完成后由安装脚本自动启动新版。
#[cfg(windows)]
pub fn install(path: &str) -> Result<(), String> {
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
    }
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    let p = PathBuf::from(path.trim());
    if !p.is_file() {
        return Err("更新包不存在，请重新下载".into());
    }
    let name = p
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string();
    if !is_installer_name(&name) {
        return Err("更新包名称无效".into());
    }
    let dir = std::fs::canonicalize(updates_dir()).map_err(|e| format!("更新目录无效：{}", e))?;
    let canon = std::fs::canonicalize(&p).map_err(|e| format!("更新包无效：{}", e))?;
    if canon.parent() != Some(dir.as_path()) {
        return Err("更新包不在更新目录中".into());
    }
    let verb = wide("runas");
    let file = wide(&canon.to_string_lossy());
    let params = wide("/S /AUTOUPDATE=1");
    let r = unsafe {
        ShellExecuteW(
            0,
            verb.as_ptr(),
            file.as_ptr(),
            params.as_ptr(),
            std::ptr::null(),
            0,
        )
    };
    if r > 32 {
        return Ok(());
    }
    Err(format!(
        "无法启动安装程序（错误 {}），可能取消了管理员授权",
        r
    ))
}

#[cfg(not(windows))]
pub fn install(_path: &str) -> Result<(), String> {
    Err("当前平台不支持自动安装更新".into())
}

/// 计算字符串/字节的 SHA-256（十六进制小写）。
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    h.iter().map(|x| format!("{:08x}", x)).collect()
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let data = std::fs::read(path).map_err(|e| format!("读取更新包失败：{}", e))?;
    Ok(sha256_hex(&data))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 下载相关测试串行执行，避免共用 DOWNLOADING / CANCEL 全局状态互相干扰
    static DL_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn compares_versions() {
        assert!(version_is_newer("1.3.0", "1.2.0"));
        assert!(version_is_newer("1.2.1", "1.2.0"));
        assert!(version_is_newer("v2.0", "1.9.9"));
        assert!(!version_is_newer("1.2.0", "1.2.0"));
        assert!(!version_is_newer("1.1.9", "1.2.0"));
        assert!(!version_is_newer("bad", "1.2.0"));
        // beta 预发布：同核心版本下 beta 低于正式版，beta.N 递增，且核心版本优先
        assert!(version_is_newer("1.3.9", "1.3.9-beta"));
        assert!(!version_is_newer("1.3.9-beta", "1.3.9"));
        assert!(!version_is_newer("1.3.9-beta", "1.3.9-beta"));
        assert!(version_is_newer("v1.3.9-beta.2", "1.3.9-beta.1"));
        assert!(version_is_newer("1.3.9-beta", "1.3.9-alpha"));
        assert!(version_is_newer("1.3.10-beta", "1.3.9-beta"));
        assert!(!version_is_newer("1.3.9-beta", "1.3.10-beta"));
        assert!(version_is_newer("1.4.0-beta", "1.3.9-beta.9"));
    }

    #[test]
    fn installer_names() {
        assert!(is_installer_name("BunnyZip-Setup-1.4.0.exe"));
        assert!(is_installer_name("bunnyzip-setup.exe"));
        assert!(!is_installer_name("BunnyZip.exe"));
        assert!(!is_installer_name("BunnyZip-Setup-1.4.0.zip"));
        assert!(!is_installer_name("../BunnyZip-Setup.exe"));
        assert!(!is_installer_name("sub/BunnyZip-Setup.exe"));
    }

    #[test]
    fn manifest_to_check_parses_and_hashes() {
        let m = parse_manifest(
            "\u{feff}{\"version\":\"v2.0.0\",\"url\":\"https://example.com/releases\",\"notes\":\"说明\",\"asset_url\":\"https://example.com/BunnyZip-Setup-2.0.0.exe\",\"asset_name\":\"BunnyZip-Setup-2.0.0.exe\",\"asset_size\":123456,\"sha256\":\"abc123\"}",
        )
        .unwrap();
        let r = manifest_to_check("1.3.7", m, "github").unwrap();
        assert_eq!(r.latest, "2.0.0");
        assert!(r.has_update);
        assert_eq!(r.source, "github");
        assert_eq!(r.asset_name, "BunnyZip-Setup-2.0.0.exe");
        assert_eq!(r.asset_size, 123456);
        assert_eq!(r.sha256, "abc123");
        let same = parse_manifest("{\"version\":\"1.3.7\"}").unwrap();
        let r2 = manifest_to_check("1.3.7", same, "github").unwrap();
        assert!(!r2.has_update);
        assert_eq!(r2.url, RELEASES_PAGE);
        assert!(parse_manifest("{bad").is_err());
    }

    #[test]
    fn mirror_check_picks_newest_and_rejects_stale_cache() {
        use std::io::{Read, Write};
        fn serve(body: &'static str) -> String {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            std::thread::spawn(move || {
                if let Ok((mut sock, _)) = listener.accept() {
                    let mut buf = [0u8; 2048];
                    let _ = sock.read(&mut buf);
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes());
                }
            });
            format!("http://127.0.0.1:{}/latest.json", port)
        }
        // 旧缓存镜像排在前，也应取两个镜像中版本较新的清单
        let stale = serve(r#"{"version":"1.3.7","notes":"old"}"#);
        let fresh = serve(r#"{"version":"1.3.9","notes":"new"}"#);
        let r = check_manifest_mirrors_from("1.3.8", &[&stale, &fresh]).unwrap();
        assert_eq!(r.latest, "1.3.9");
        assert!(r.has_update);
        assert_eq!(r.notes, "new");
        // 只有过期缓存时不能误报“最新版本 v1.3.7”，应视为镜像不可用
        let only_stale = serve(r#"{"version":"1.3.7"}"#);
        assert!(check_manifest_mirrors_from("1.3.8", &[&only_stale]).is_err());
    }

    #[test]
    fn atom_feed_parses_latest_release() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns="http://www.w3.org/2005/Atom">
  <title>Release notes from BunnyZip</title>
  <entry>
    <id>tag:github.com,2008:Repository/1/v2.1.0</id>
    <updated>2026-12-26T02:35:46Z</updated>
    <link rel="alternate" type="text/html" href="https://github.com/Nimoo27/BunnyZip/releases/tag/v2.1.0"/>
    <title>BunnyZip 2.1.0</title>
    <content type="html">&lt;p&gt;&lt;strong&gt;更新内容&lt;/strong&gt;&lt;/p&gt;
&lt;ul&gt;
&lt;li&gt;修复 A &amp;amp; B&lt;/li&gt;
&lt;li&gt;优化 C 中文&lt;/li&gt;
&lt;/ul&gt;</content>
  </entry>
  <entry>
    <id>tag:github.com,2008:Repository/1/v2.0.0</id>
    <link rel="alternate" type="text/html" href="https://github.com/Nimoo27/BunnyZip/releases/tag/v2.0.0"/>
    <title>BunnyZip 2.0.0</title>
    <content type="html">&lt;p&gt;old&lt;/p&gt;</content>
  </entry>
</feed>"#;
        let r = parse_atom_latest(xml, "1.3.7").unwrap();
        assert_eq!(r.latest, "2.1.0");
        assert!(r.has_update);
        assert_eq!(r.source, "github");
        assert!(r.configured);
        assert_eq!(
            r.url,
            "https://github.com/Nimoo27/BunnyZip/releases/tag/v2.1.0"
        );
        assert_eq!(r.notes, "更新内容\n\n修复 A & B\n优化 C 中文");
        assert_eq!(r.published_at, "2026-12-26T02:35:46Z");
        assert!(r.asset_url.is_empty());
        assert!(!parse_atom_latest(xml, "2.1.0").unwrap().has_update);
        assert!(parse_atom_latest("<feed></feed>", "1.3.7").is_err());
    }

    #[test]
    fn entity_decoding_is_safe() {
        assert_eq!(
            decode_xml_entities("a &lt; b &amp;&amp; c &#20013;&#x6587; &unknown; 中文&"),
            "a < b && c 中文 &unknown; 中文&"
        );
    }

    #[test]
    #[ignore]
    fn live_atom_fallback_check() {
        let r = check_atom_feed("1.3.6").unwrap();
        println!("atom check => {}", serde_json::to_string(&r).unwrap());
        assert_eq!(r.latest, "1.3.6");
        assert!(!r.has_update);
        assert!(r.url.contains("/releases/tag/"));
        assert!(r.notes.contains("更新内容"));
        assert!(r.notes.contains('\n'));
    }

    #[test]
    #[ignore]
    fn live_mirror_check() {
        let r = check_manifest_mirrors("1.3.7").unwrap();
        println!("mirror check => {}", serde_json::to_string(&r).unwrap());
        assert_eq!(r.latest, "1.3.7");
        assert!(r.asset_name.starts_with("BunnyZip-Setup-1.3.7"));
        assert!(!r.sha256.is_empty());
        assert!(r.asset_size > 1_000_000);
    }

    #[test]
    #[ignore]
    fn live_github_check() {
        let r = check().unwrap();
        println!("github check => {}", serde_json::to_string(&r).unwrap());
        assert_eq!(r.current, env!("CARGO_PKG_VERSION"));
    }

    /// 走 Range + 302 重定向的本地服务器：验证 8 路分段并行下载路径的完整性与进度
    #[test]
    fn download_parallel_with_range_redirect() {
        let _dl = DL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::Arc;

        let payload: Vec<u8> = (0..1_500_000u32)
            .map(|i| ((i * 31 + 7) % 251) as u8)
            .collect();
        let want = sha256_hex(&payload);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let body = Arc::new(payload.clone());
        let ranges_served = Arc::new(AtomicUsize::new(0));
        let ranges_srv = ranges_served.clone();
        let srv = std::thread::spawn(move || {
            let mut workers = Vec::new();
            while !stop2.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut sock, _)) => {
                        let body = body.clone();
                        let ranges_srv = ranges_srv.clone();
                        workers.push(std::thread::spawn(move || {
                            let _ = sock.set_nonblocking(false);
                            let _ = sock.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                            let _ = sock.set_write_timeout(Some(std::time::Duration::from_secs(5)));
                            let mut req = Vec::new();
                            let mut tmp = [0u8; 2048];
                            loop {
                                match sock.read(&mut tmp) {
                                    Ok(0) => break,
                                    Ok(n) => {
                                        req.extend_from_slice(&tmp[..n]);
                                        if req.windows(4).any(|w| w == b"\r\n\r\n") {
                                            break;
                                        }
                                    }
                                    Err(_) => break,
                                }
                            }
                            let text = String::from_utf8_lossy(&req).to_string();
                            let path = text
                                .lines()
                                .next()
                                .and_then(|l| l.split_whitespace().nth(1))
                                .unwrap_or("")
                                .to_string();
                            if path.ends_with("/BunnyZip-Setup-9.9.9.exe") {
                                let _ = sock.write_all(b"HTTP/1.1 302 Found\r\nLocation: /real.exe\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                                let _ = sock.flush();
                                return;
                            }
                            let range = text.lines().find_map(|l| {
                                let (k, v) = l.split_once(':')?;
                                if k.trim().eq_ignore_ascii_case("range") {
                                    let v = v.trim().strip_prefix("bytes=")?;
                                    let (a, b) = v.split_once('-')?;
                                    Some((
                                        a.trim().parse::<usize>().ok()?,
                                        b.trim().parse::<usize>().ok()?,
                                    ))
                                } else {
                                    None
                                }
                            });
                            if let Some((a, b)) = range {
                                let a = a.min(body.len().saturating_sub(1));
                                let b = b.min(body.len().saturating_sub(1));
                                let part = &body[a..=b];
                                ranges_srv.fetch_add(1, Ordering::SeqCst);
                                let head = format!(
                                    "HTTP/1.1 206 Partial Content\r\nContent-Type: application/octet-stream\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                    a, b, body.len(), part.len()
                                );
                                let _ = sock.write_all(head.as_bytes());
                                let _ = sock.write_all(part);
                            } else {
                                let head = format!(
                                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                    body.len()
                                );
                                let _ = sock.write_all(head.as_bytes());
                                let _ = sock.write_all(&body);
                            }
                            let _ = sock.flush();
                        }));
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
            for w in workers {
                let _ = w.join();
            }
        });
        let url = format!("http://127.0.0.1:{}/BunnyZip-Setup-9.9.9.exe", port);
        let mut samples: Vec<(u64, u64)> = Vec::new();
        let r = download(&url, "BunnyZip-Setup-9.9.9.exe", &want, &mut |d, t| {
            samples.push((d, t));
        });
        stop.store(true, Ordering::SeqCst);
        let _ = srv.join();
        let path = r.unwrap_or_else(|e| panic!("download failed: {}", e));
        let got = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(got.len(), payload.len());
        assert!(got == payload, "parallel download content mismatch");
        assert!(
            ranges_served.load(Ordering::SeqCst) >= 2,
            "expected ranged requests, got {}",
            ranges_served.load(Ordering::SeqCst)
        );
        assert!(!samples.is_empty());
        assert!(samples.iter().any(|&(_, t)| t == payload.len() as u64));
        assert_eq!(samples.last().unwrap().0, payload.len() as u64);
    }

    /// 某一块中途断流：只重试这一块并从已写入位置续传，进度不倒退，绝不整包从 0 重下
    #[test]
    fn download_retries_failed_chunk_from_position_without_restart() {
        let _dl = DL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Mutex};

        let payload: Vec<u8> = (0..(2 * 1024 * 1024u32 + 500_000))
            .map(|i| ((i * 17 + 3) % 251) as u8)
            .collect();
        let total = payload.len();
        let want = sha256_hex(&payload);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let body = Arc::new(payload.clone());
        let failed_once = Arc::new(AtomicBool::new(false));
        let failed_srv = failed_once.clone();
        let ranges = Arc::new(Mutex::new(Vec::<(usize, usize)>::new()));
        let ranges_srv = ranges.clone();
        let srv = std::thread::spawn(move || {
            let mut workers = Vec::new();
            while !stop2.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut sock, _)) => {
                        let body = body.clone();
                        let failed_srv = failed_srv.clone();
                        let ranges_srv = ranges_srv.clone();
                        workers.push(std::thread::spawn(move || {
                            let _ = sock.set_nonblocking(false);
                            let _ = sock.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                            let _ = sock.set_write_timeout(Some(std::time::Duration::from_secs(5)));
                            let mut req = Vec::new();
                            let mut tmp = [0u8; 2048];
                            loop {
                                match sock.read(&mut tmp) {
                                    Ok(0) => break,
                                    Ok(n) => {
                                        req.extend_from_slice(&tmp[..n]);
                                        if req.windows(4).any(|w| w == b"\r\n\r\n") {
                                            break;
                                        }
                                    }
                                    Err(_) => break,
                                }
                            }
                            let text = String::from_utf8_lossy(&req).to_string();
                            let range = text.lines().find_map(|l| {
                                let (k, v) = l.split_once(':')?;
                                if k.trim().eq_ignore_ascii_case("range") {
                                    let v = v.trim().strip_prefix("bytes=")?;
                                    let (a, b) = v.split_once('-')?;
                                    Some((
                                        a.trim().parse::<usize>().ok()?,
                                        b.trim().parse::<usize>().ok()?,
                                    ))
                                } else {
                                    None
                                }
                            });
                            if let Some((a, b)) = range {
                                let a = a.min(total.saturating_sub(1));
                                let b = b.min(total.saturating_sub(1));
                                ranges_srv.lock().unwrap().push((a, b));
                                let head = format!(
                                    "HTTP/1.1 206 Partial Content\r\nContent-Type: application/octet-stream\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                    a, b, total, b - a + 1
                                );
                                let _ = sock.write_all(head.as_bytes());
                                // 第二块（起点 1 MiB）第一次请求只发 100000 字节就断流
                                if a == 1024 * 1024 && !failed_srv.swap(true, Ordering::SeqCst) {
                                    let _ = sock.write_all(&body[a..a + 100_000]);
                                    let _ = sock.flush();
                                    return;
                                }
                                let _ = sock.write_all(&body[a..=b]);
                                let _ = sock.flush();
                            }
                        }));
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
            for w in workers {
                let _ = w.join();
            }
        });
        let url = format!("http://127.0.0.1:{}/BunnyZip-Setup-9.9.9.exe", port);
        let mut samples: Vec<(u64, u64)> = Vec::new();
        let r = download(&url, "BunnyZip-Setup-9.9.9.exe", &want, &mut |d, t| {
            samples.push((d, t));
        });
        stop.store(true, Ordering::SeqCst);
        let _ = srv.join();
        let path = r.unwrap_or_else(|e| panic!("download failed: {}", e));
        let got = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert!(got == payload, "resumed download content mismatch");
        let rs = ranges.lock().unwrap().clone();
        // 重试应从第二块断流处（1 MiB + 100000）继续，而不是回到块首或整个包重新开始
        assert!(
            rs.contains(&(1024 * 1024 + 100_000, 2 * 1024 * 1024 - 1)),
            "expected resume range from interrupted offset, got {:?}",
            rs
        );
        assert!(
            rs.iter().filter(|&&(a, b)| a == 0 && b > 0).count() == 1,
            "download restarted from zero: {:?}",
            rs
        );
        // 进度单调不倒退（允许相等）
        for w in samples.windows(2) {
            assert!(w[1].0 >= w[0].0, "progress went backwards: {:?} -> {:?}", w[0], w[1]);
        }
        assert_eq!(samples.last().unwrap().0, total as u64);
        assert_eq!(samples.last().unwrap().1, total as u64);
    }

    /// 慢速流式下载中途取消：应尽快返回「已取消更新」并清理半成品文件
    #[test]
    fn download_cancel_midway() {
        let _dl = DL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        let total = 2 * 1024 * 1024usize;
        let payload = vec![0x5au8; total];
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let body = Arc::new(payload);
        let srv = std::thread::spawn(move || {
            let mut workers = Vec::new();
            while !stop2.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut sock, _)) => {
                        let body = body.clone();
                        workers.push(std::thread::spawn(move || {
                            let _ = sock.set_nonblocking(false);
                            let _ = sock.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                            let _ = sock.set_write_timeout(Some(std::time::Duration::from_secs(5)));
                            let mut req = [0u8; 2048];
                            let _ = sock.read(&mut req);
                            // 忽略 Range 直接 200 慢速流出，走单连接路径
                            let head = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            );
                            if sock.write_all(head.as_bytes()).is_err() {
                                return;
                            }
                            for chunk in body.chunks(32 * 1024) {
                                if sock.write_all(chunk).is_err() {
                                    return;
                                }
                                let _ = sock.flush();
                                std::thread::sleep(std::time::Duration::from_millis(15));
                            }
                        }));
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
            for w in workers {
                let _ = w.join();
            }
        });
        let name = "BunnyZip-Setup-9.9.8.exe";
        let stale = updates_dir().join(name);
        let _ = std::fs::remove_file(&stale);
        let url = format!("http://127.0.0.1:{}/{}", port, name);
        let canceler = std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(250));
            cancel_download();
        });
        let t0 = std::time::Instant::now();
        let mut samples = 0usize;
        let r = download(&url, name, "", &mut |_, _| {
            samples += 1;
        });
        let elapsed = t0.elapsed();
        let _ = canceler.join();
        stop.store(true, Ordering::SeqCst);
        let _ = srv.join();
        assert_eq!(r.unwrap_err(), CANCELED);
        assert!(
            elapsed < std::time::Duration::from_millis(1500),
            "cancel took too long: {:?}",
            elapsed
        );
        assert!(samples > 0);
        assert!(!stale.exists(), "partial download file should be removed");
    }

    #[test]
    #[ignore]
    fn live_download_redirect_and_hash() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        eprintln!(
            "proxy env: HTTPS_PROXY={:?} HTTP_PROXY={:?} NO_PROXY={:?}",
            std::env::var("HTTPS_PROXY"),
            std::env::var("HTTP_PROXY"),
            std::env::var("NO_PROXY")
        );
        let payload: Vec<u8> = b"hello-bunnyzip-update-payload-0123456789".repeat(4096);
        let want = sha256_hex(&payload);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let body = payload.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let srv = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
            let mut served = 0usize;
            while !stop2.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut sock, _)) => {
                        let _ = sock.set_nonblocking(false);
                        let _ = sock.set_read_timeout(Some(std::time::Duration::from_secs(3)));
                        let mut req = [0u8; 4096];
                        let n = sock.read(&mut req).unwrap_or(0);
                        let line = String::from_utf8_lossy(&req[..n])
                            .lines()
                            .next()
                            .unwrap_or("")
                            .to_string();
                        served += 1;
                        eprintln!("[srv] #{} {}", served, line);
                        if line.contains("/BunnyZip-Setup-9.9.9.exe") {
                            let _ = sock.write_all(
                                b"HTTP/1.1 302 Found\r\nLocation: /real.exe\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            );
                        } else {
                            let head = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            );
                            let _ = sock.write_all(head.as_bytes());
                            let _ = sock.write_all(&body);
                        }
                        let _ = sock.flush();
                        let _ = sock.shutdown(std::net::Shutdown::Both);
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                    Err(_) => break,
                }
                if served >= 6 {
                    break;
                }
            }
            eprintln!("[srv] exit after {} conns", served);
        });
        let url = format!("http://127.0.0.1:{}/BunnyZip-Setup-9.9.9.exe", port);
        let mut seen: Vec<(u64, u64)> = Vec::new();
        let r = download(&url, "BunnyZip-Setup-9.9.9.exe", &want, &mut |d, t| seen.push((d, t)));
        eprintln!("first download => {:?} (progress samples {})", r, seen.len());
        let path = r.unwrap();
        let _ = std::fs::remove_file(&path);
        assert!(!seen.is_empty());
        assert_eq!(seen.last().unwrap().0, payload.len() as u64);
        let bad = download(&url, "BunnyZip-Setup-9.9.9.exe", "deadbeef", &mut |_, _| {});
        eprintln!("bad-hash download => {:?}", bad);
        assert!(bad.is_err());
        stop.store(true, Ordering::SeqCst);
        let _ = srv.join();
    }

    #[test]
    #[ignore]
    fn live_manifest_override_check() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let manifest = r#"{"version":"9.9.9","url":"https://example.com/releases","notes":"测试说明","asset_url":"https://example.com/BunnyZip-Setup-9.9.9.exe","asset_name":"BunnyZip-Setup-9.9.9.exe","asset_size":123456,"sha256":"abc123"}"#;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut req = [0u8; 2048];
            let _ = sock.read(&mut req);
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                manifest.len(),
                manifest
            );
            let _ = sock.write_all(resp.as_bytes());
            let _ = sock.flush();
        });
        std::env::set_var("BUNNYZIP_UPDATE_URL", format!("http://127.0.0.1:{}/manifest.json", port));
        let r = check().unwrap();
        std::env::remove_var("BUNNYZIP_UPDATE_URL");
        let _ = srv.join();
        assert_eq!(r.source, "manifest");
        assert_eq!(r.latest, "9.9.9");
        assert!(r.has_update);
        assert_eq!(r.asset_name, "BunnyZip-Setup-9.9.9.exe");
        assert_eq!(r.asset_size, 123456);
        assert_eq!(r.sha256, "abc123");
    }

    #[test]
    fn sha256_vectors() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }
}
