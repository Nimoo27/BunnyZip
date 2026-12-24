//! 密码管理器：按条目保存压缩包密码，使用 Windows DPAPI 加密存储（仅当前用户可解密）。

use serde::{Deserialize, Serialize};
use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr;

#[derive(Serialize, Deserialize, Clone)]
pub struct PwEntry {
    pub id: u32,
    pub title: String,
    pub password: String,
}

#[repr(C)]
struct DataBlob {
    cb_data: u32,
    pb_data: *mut u8,
}

#[link(name = "crypt32")]
extern "system" {
    fn CryptProtectData(
        p_in: *const DataBlob,
        desc: *const u16,
        entropy: *const c_void,
        reserved: *mut c_void,
        prompt: *const c_void,
        flags: u32,
        p_out: *mut DataBlob,
    ) -> i32;
    fn CryptUnprotectData(
        p_in: *const DataBlob,
        desc: *mut *mut u16,
        entropy: *const c_void,
        reserved: *mut c_void,
        prompt: *const c_void,
        flags: u32,
        p_out: *mut DataBlob,
    ) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn LocalFree(h: *mut c_void) -> *mut c_void;
}

fn data_path() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        })?;
    Some(base.join("com.rin75.bunnyzip").join("passwords.dat"))
}

fn load() -> Vec<PwEntry> {
    let Some(p) = data_path() else {
        return Vec::new();
    };
    let Ok(raw) = std::fs::read(&p) else {
        return Vec::new();
    };
    if raw.is_empty() {
        return Vec::new();
    }
    let mut out = DataBlob {
        cb_data: 0,
        pb_data: ptr::null_mut(),
    };
    let ok = unsafe {
        CryptUnprotectData(
            &DataBlob {
                cb_data: raw.len() as u32,
                pb_data: raw.as_ptr() as *mut u8,
            },
            ptr::null_mut(),
            ptr::null(),
            ptr::null_mut(),
            ptr::null(),
            0,
            &mut out,
        )
    };
    if ok == 0 || out.pb_data.is_null() {
        return Vec::new();
    }
    let data = unsafe { std::slice::from_raw_parts(out.pb_data, out.cb_data as usize).to_vec() };
    unsafe {
        LocalFree(out.pb_data as *mut c_void);
    }
    serde_json::from_slice(&data).unwrap_or_default()
}

fn save(entries: &[PwEntry]) -> Result<(), String> {
    let p = data_path().ok_or_else(|| "无法确定数据目录".to_string())?;
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let data = serde_json::to_vec(entries).map_err(|e| e.to_string())?;
    let mut out = DataBlob {
        cb_data: 0,
        pb_data: ptr::null_mut(),
    };
    let ok = unsafe {
        CryptProtectData(
            &DataBlob {
                cb_data: data.len() as u32,
                pb_data: data.as_ptr() as *mut u8,
            },
            ptr::null(),
            ptr::null(),
            ptr::null_mut(),
            ptr::null(),
            0,
            &mut out,
        )
    };
    if ok == 0 || out.pb_data.is_null() {
        return Err("无法加密保存密码".into());
    }
    let enc = unsafe { std::slice::from_raw_parts(out.pb_data, out.cb_data as usize).to_vec() };
    unsafe {
        LocalFree(out.pb_data as *mut c_void);
    }
    std::fs::write(&p, &enc).map_err(|e| format!("无法写入密码文件：{}", e))
}

pub fn list() -> Vec<PwEntry> {
    load()
}

pub fn upsert(id: Option<u32>, title: String, password: String) -> Result<Vec<PwEntry>, String> {
    let title = title.trim().to_string();
    if title.is_empty() {
        return Err("请填写名称".into());
    }
    if password.is_empty() {
        return Err("请填写密码".into());
    }
    let mut items = load();
    if let Some(id) = id {
        if let Some(it) = items.iter_mut().find(|x| x.id == id) {
            it.title = title;
            it.password = password;
        } else {
            let nid = items.iter().map(|x| x.id).max().unwrap_or(0) + 1;
            items.push(PwEntry {
                id: nid,
                title,
                password,
            });
        }
    } else if let Some(it) = items.iter_mut().find(|x| x.title.eq_ignore_ascii_case(&title)) {
        it.password = password;
    } else {
        let nid = items.iter().map(|x| x.id).max().unwrap_or(0) + 1;
        items.push(PwEntry {
            id: nid,
            title,
            password,
        });
    }
    save(&items)?;
    Ok(items)
}

pub fn delete(id: u32) -> Result<Vec<PwEntry>, String> {
    let mut items = load();
    items.retain(|x| x.id != id);
    save(&items)?;
    Ok(items)
}
