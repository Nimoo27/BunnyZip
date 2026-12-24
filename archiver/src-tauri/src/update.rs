//! 检查更新：可选地通过 WinHTTP 读取更新清单并比较版本。
//! 更新源地址来自环境变量 `BUNNYZIP_UPDATE_URL`，或 `%APPDATA%\com.rin75.bunnyzip\update_url.txt` 第一行。
//! 清单格式：`{ "version": "1.3.0", "url": "https://...", "notes": "更新说明" }`
//! 未配置更新源时只做本地版本检查。

use serde::{Deserialize, Serialize};

#[derive(Serialize)]
pub struct UpdateCheck {
    pub current: String,
    pub latest: String,
    pub has_update: bool,
    pub configured: bool,
    pub url: String,
    pub notes: String,
}

#[derive(Deserialize)]
struct Manifest {
    #[serde(alias = "latest")]
    version: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    notes: String,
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
    v.trim()
        .trim_start_matches(['v', 'V'])
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<u64>().ok())
        .collect()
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
    false
}

#[cfg(windows)]
mod http {
    use std::ffi::c_void;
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
        fn WinHttpCloseHandle(h_internet: *mut c_void) -> i32;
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

    pub fn get_text(url: &str) -> Result<String, String> {
        let (https, host, port, path) = split_url(url)?;
        unsafe {
            let agent = wide("BunnyZip");
            let session = Handle(WinHttpOpen(agent.as_ptr(), 0, ptr::null(), ptr::null(), 0));
            if session.0.is_null() {
                return Err("无法初始化网络会话".into());
            }
            let _ = WinHttpSetTimeouts(session.0, 6000, 6000, 8000, 10000);
            let host_w = wide(&host);
            let connect = Handle(WinHttpConnect(session.0, host_w.as_ptr(), port, 0));
            if connect.0.is_null() {
                return Err("无法连接更新服务器".into());
            }
            let verb = wide("GET");
            let path_w = wide(&path);
            let flags = if https { 0x0080_0000u32 } else { 0 };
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
            if WinHttpSendRequest(request.0, ptr::null(), 0, ptr::null_mut(), 0, 0, 0) == 0 {
                return Err("发送请求失败".into());
            }
            if WinHttpReceiveResponse(request.0, ptr::null_mut()) == 0 {
                return Err("读取更新服务器响应失败".into());
            }
            let mut status: u32 = 0;
            let mut len: u32 = std::mem::size_of::<u32>() as u32;
            let ok = WinHttpQueryHeaders(
                request.0,
                0x2000_0013, // WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER
                ptr::null(),
                &mut status as *mut u32 as *mut c_void,
                &mut len,
                ptr::null_mut(),
            );
            if ok == 0 || status != 200 {
                return Err(format!("更新服务器返回状态 {}", status));
            }
            let mut body: Vec<u8> = Vec::new();
            loop {
                let mut avail: u32 = 0;
                if WinHttpQueryDataAvailable(request.0, &mut avail) == 0 {
                    break;
                }
                if avail == 0 {
                    break;
                }
                let want = avail.min(64 * 1024);
                let mut buf = vec![0u8; want as usize];
                let mut read: u32 = 0;
                if WinHttpReadData(request.0, buf.as_mut_ptr() as *mut c_void, want, &mut read) == 0
                    || read == 0
                {
                    break;
                }
                body.extend_from_slice(&buf[..read as usize]);
                if body.len() > 512 * 1024 {
                    return Err("更新清单过大".into());
                }
            }
            String::from_utf8(body).map_err(|_| "更新清单不是有效的 UTF-8 文本".to_string())
        }
    }

    #[cfg(not(windows))]
    pub fn get_text(_url: &str) -> Result<String, String> {
        Err("当前平台不支持在线检查更新".into())
    }
}

pub fn check() -> Result<UpdateCheck, String> {
    let current = env!("CARGO_PKG_VERSION").to_string();
    let Some(url) = feed_url() else {
        return Ok(UpdateCheck {
            current: current.clone(),
            latest: current,
            has_update: false,
            configured: false,
            url: String::new(),
            notes: String::new(),
        });
    };
    let text = http::get_text(&url).map_err(|e| format!("无法连接更新源：{}", e))?;
    let manifest: Manifest =
        serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| format!("更新清单格式错误：{}", e))?;
    let latest = manifest.version.trim().to_string();
    if latest.is_empty() {
        return Err("更新清单缺少版本号".into());
    }
    let has_update = version_is_newer(&latest, &current);
    Ok(UpdateCheck {
        current,
        latest,
        has_update,
        configured: true,
        url: manifest.url,
        notes: manifest.notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions() {
        assert!(version_is_newer("1.3.0", "1.2.0"));
        assert!(version_is_newer("1.2.1", "1.2.0"));
        assert!(version_is_newer("v2.0", "1.9.9"));
        assert!(!version_is_newer("1.2.0", "1.2.0"));
        assert!(!version_is_newer("1.1.9", "1.2.0"));
        assert!(!version_is_newer("bad", "1.2.0"));
    }
}
