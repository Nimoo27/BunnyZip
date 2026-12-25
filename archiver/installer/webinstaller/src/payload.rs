use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use flate2::read::GzDecoder;

pub const PAYLOAD_GZ: &[u8] = include_bytes!("../payload.tar.gz");
pub const META_JSON: &str = include_str!("../payload_meta.json");

pub fn total_payload_bytes() -> u64 {
    serde_json::from_str::<serde_json::Value>(META_JSON)
        .ok()
        .and_then(|v| v.get("total_bytes").and_then(|n| n.as_u64()))
        .unwrap_or(53_500_000)
}

/// NSIS `PrepOverwrite`: delete if possible; if locked, rename to `.old` / `.old2` so install can proceed.
pub fn prep_overwrite(target: &Path) {
    if !target.exists() {
        return;
    }
    let try_delete = |p: &Path| -> bool {
        if let Ok(md) = fs::metadata(p) {
            let mut perm = md.permissions();
            if perm.readonly() {
                perm.set_readonly(false);
                let _ = fs::set_permissions(p, perm);
            }
        }
        fs::remove_file(p).is_ok()
    };
    if try_delete(target) {
        return;
    }
    let old1 = target.with_file_name(format!("{}.old", file_name(target)));
    let old2 = target.with_file_name(format!("{}.old2", file_name(target)));
    let _ = try_delete(&old1);
    if fs::rename(target, &old1).is_ok() {
        return;
    }
    let _ = try_delete(&old2);
    if fs::rename(target, &old2).is_ok() {
        return;
    }
    let _ = fs::remove_file(&old1);
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default()
}

fn read_exact_or_eof<R: Read>(r: &mut R, mut buf: &mut [u8]) -> io::Result<usize> {
    let mut total = 0usize;
    while !buf.is_empty() {
        match r.read(buf) {
            Ok(0) => break,
            Ok(n) => {
                total += n;
                buf = &mut buf[n..];
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(total)
}

fn parse_octal(raw: &[u8]) -> u64 {
    let s = String::from_utf8_lossy(raw);
    let t = s.trim_matches(|c: char| c == '\0' || c == ' ' || c == '\r' || c == '\n');
    if t.is_empty() {
        0
    } else {
        u64::from_str_radix(t, 8).unwrap_or(0)
    }
}

fn is_safe_rel(name: &str) -> bool {
    if name.starts_with('/') || name.starts_with('\\') || name.contains(':') {
        return false;
    }
    Path::new(name)
        .components()
        .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
}

pub struct ExtractOutcome {
    pub written_files: usize,
    pub written_bytes: u64,
}

/// Stream-extract USTAR + gzip payload into `dest` with byte-accurate progress and cancellation.
pub fn extract_payload(
    dest: &Path,
    total_expected: u64,
    cancel: &Arc<AtomicBool>,
    mut on_progress: impl FnMut(f32, &str),
) -> io::Result<ExtractOutcome> {
    fs::create_dir_all(dest)?;
    let mut dec = GzDecoder::new(std::io::Cursor::new(PAYLOAD_GZ));
    let mut hdr = [0u8; 512];
    let mut written_files = 0usize;
    let mut written_bytes = 0u64;
    let mut last_report = 0u64;

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        let n = read_exact_or_eof(&mut dec, &mut hdr)?;
        if n < 512 || hdr.iter().all(|&b| b == 0) {
            break;
        }
        let nul_pos = hdr[..100].iter().position(|&b| b == 0).unwrap_or(100);
        let name = String::from_utf8_lossy(&hdr[..nul_pos]).trim().to_string();
        let size = parse_octal(&hdr[124..136]);
        let typeflag = hdr[156];

        if name.is_empty() || !is_safe_rel(&name) {
            skip_bytes(&mut dec, size + ((512 - size % 512) % 512))?;
            continue;
        }

        if typeflag == b'5' {
            fs::create_dir_all(dest.join(&name))?;
            skip_bytes(&mut dec, ((512 - size % 512) % 512) + size)?;
            continue;
        }

        let target = dest.join(&name);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        prep_overwrite(&target);
        let mut opts = OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        let mut out: File = opts.open(&target)?;

        let mut remaining = size;
        let mut buf = vec![0u8; 256 * 1024];
        while remaining > 0 {
            if cancel.load(Ordering::Relaxed) {
                drop(out);
                let _ = fs::remove_file(&target);
                return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
            }
            let want = remaining.min(buf.len() as u64) as usize;
            let got = read_exact_or_eof(&mut dec, &mut buf[..want])?;
            if got == 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "payload truncated"));
            }
            out.write_all(&buf[..got])?;
            remaining -= got as u64;
            written_bytes += got as u64;

            if written_bytes - last_report >= 512 * 1024 || remaining == 0 {
                last_report = written_bytes;
                let pct = if total_expected > 0 {
                    (written_bytes as f64 / total_expected as f64).min(1.0) as f32
                } else {
                    1.0
                };
                on_progress(pct, &name);
            }
        }
        drop(out);
        let pad = (512 - (size % 512)) % 512;
        skip_bytes(&mut dec, pad)?;
        written_files += 1;
        let pct = if total_expected > 0 {
            (written_bytes as f64 / total_expected as f64).min(1.0) as f32
        } else {
            1.0
        };
        on_progress(pct, &name);
    }

    Ok(ExtractOutcome {
        written_files,
        written_bytes,
    })
}

fn skip_bytes<R: Read>(r: &mut R, mut n: u64) -> io::Result<()> {
    let mut scratch = [0u8; 8192];
    while n > 0 {
        let want = n.min(scratch.len() as u64) as usize;
        let got = read_exact_or_eof(r, &mut scratch[..want])?;
        if got == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "tar padding truncated"));
        }
        n -= got as u64;
    }
    Ok(())
}
