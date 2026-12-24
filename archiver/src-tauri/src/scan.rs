//! 压缩包恶意软件启发式扫描：按文件类型、双扩展名、隐藏控制字符与属性给出风险提示。
//! 纯本地静态检查，不执行压缩包内任何文件。

use crate::sevenz::Entry;
use serde::Serialize;
use std::time::Instant;

#[derive(Serialize, Clone, Debug)]
pub struct ScanFinding {
    pub path: String,
    pub name: String,
    pub reason: String,
    /// "high" | "warn"
    pub level: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct ScanResult {
    pub scanned: usize,
    pub findings: Vec<ScanFinding>,
    pub elapsed_ms: u64,
}

/// 直接运行可能影响系统的可执行文件 / 脚本 / 快捷方式
const EXEC_EXTS: &[&str] = &[
    "exe", "scr", "com", "pif", "cpl", "msi", "msp", "mst", "msc", "bat", "cmd", "vbs", "vbe",
    "js", "jse", "wsf", "wsh", "ps1", "psm1", "psd1", "hta", "lnk", "reg", "jar", "gadget",
    "application", "appref-ms", "xll", "dll", "ocx", "sys", "drv", "scf", "url", "chm",
];

/// 常被拿来做双扩展名伪装的文档 / 图片 / 压缩包后缀
const DECOY_EXTS: &[&str] = &[
    "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "rtf", "txt", "csv", "jpg", "jpeg", "png",
    "gif", "bmp", "webp", "zip", "rar", "7z", "mp3", "mp4", "avi", "wav", "html", "htm",
];

const RTL_CHARS: &[char] = &[
    '\u{202E}', '\u{202D}', '\u{202A}', '\u{202B}', '\u{202C}', '\u{200F}', '\u{200E}', '\u{2066}',
    '\u{2067}', '\u{2068}', '\u{2069}',
];

fn lower_ext(name: &str) -> String {
    match name.rfind('.') {
        Some(i) if i + 1 < name.len() => name[i + 1..].to_ascii_lowercase(),
        _ => String::new(),
    }
}

fn is_high(level: &str) -> bool {
    level == "high"
}

pub fn scan(entries: &[Entry]) -> ScanResult {
    let t0 = Instant::now();
    let files: Vec<&Entry> = entries.iter().filter(|e| !e.is_dir).collect();
    let mut findings = Vec::new();

    for e in &files {
        let name = if e.name.is_empty() {
            e.path.rsplit('/').next().unwrap_or(&e.path)
        } else {
            e.name.as_str()
        };
        let lower_name = name.to_lowercase();
        let ext = lower_ext(name);
        let mut reasons: Vec<&str> = Vec::new();
        let mut high = false;

        if e.path.chars().any(|c| RTL_CHARS.contains(&c)) || name.chars().any(|c| RTL_CHARS.contains(&c)) {
            reasons.push("文件名包含双向控制字符，可能伪装真实扩展名");
            high = true;
        }

        // 双扩展名：invoice.pdf.exe、photo.jpg.scr
        let mut double_ext = false;
        if EXEC_EXTS.contains(&ext.as_str()) {
            if let Some(stem) = name.rsplit_once('.').map(|(s, _)| s) {
                let prev = lower_ext(stem);
                if DECOY_EXTS.contains(&prev.as_str()) {
                    double_ext = true;
                    reasons.push("双扩展名伪装（文档/图片后缀后仍为可执行文件）");
                    high = true;
                }
            }
        }
        if !double_ext && EXEC_EXTS.contains(&ext.as_str()) {
            reasons.push("可执行文件或脚本，运行后可能影响系统");
            high = true;
        }

        if lower_name == "autorun.inf" {
            reasons.push("自动运行配置文件，插入介质后可能被系统执行");
            high = true;
        }

        // 脚本型 .js 等在压缩包里也常被当作 HTML/混入，高危已经覆盖；此处补隐藏/系统属性
        if (e.attrib & 0x2) != 0 || (e.attrib & 0x4) != 0 {
            reasons.push("带有隐藏或系统属性");
        }
        if name.ends_with('.') || name.ends_with(' ') {
            reasons.push("文件名以点或空格结尾，可能掩盖真实类型");
        }

        if reasons.is_empty() {
            continue;
        }
        // 去重并保持顺序
        let mut uniq: Vec<&str> = Vec::new();
        for r in reasons {
            if !uniq.contains(&r) {
                uniq.push(r);
            }
        }
        findings.push(ScanFinding {
            path: e.path.clone(),
            name: name.to_string(),
            reason: uniq.join("；"),
            level: if high { "high".into() } else { "warn".into() },
        });
    }

    findings.sort_by(|a, b| {
        is_high(&b.level)
            .cmp(&is_high(&a.level))
            .then_with(|| a.path.to_lowercase().cmp(&b.path.to_lowercase()))
    });

    ScanResult {
        scanned: files.len(),
        findings,
        elapsed_ms: t0.elapsed().as_millis() as u64,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str) -> Entry {
        Entry {
            index: 0,
            path: path.into(),
            name: path.rsplit('/').next().unwrap_or(path).into(),
            size: 10,
            packed: 10,
            mtime: 0,
            is_dir: false,
            encrypted: false,
            crc: 0,
            method: String::new(),
            attrib: 0x20,
            comment: String::new(),
            host_os: "NTFS".into(),
        }
    }

    #[test]
    fn flags_risky_entries() {
        let items = vec![
            entry("docs/readme.txt"),
            entry("photo.jpg.exe"),
            entry("setup.exe"),
            entry("autorun.inf"),
            entry("safe.pdf"),
            entry("run.bat"),
        ];
        let r = scan(&items);
        assert_eq!(r.scanned, 6);
        let names: Vec<&str> = r.findings.iter().map(|f| f.name.as_str()).collect();
        assert!(names.contains(&"photo.jpg.exe"));
        assert!(names.contains(&"setup.exe"));
        assert!(names.contains(&"autorun.inf"));
        assert!(names.contains(&"run.bat"));
        assert!(!names.contains(&"safe.pdf"));
        assert!(!names.contains(&"readme.txt"));
    }
}
