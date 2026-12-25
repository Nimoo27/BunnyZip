#![cfg_attr(not(test), windows_subsystem = "windows")]

use std::fs;
use std::process::{Command, Stdio};

/// Thin self-extracting bootstrapper:
/// - Zero WebView2 / third-party DLL dependency itself, so Windows loader never fails at startup.
/// - Extracts the real installer exe + Microsoft WebView2Loader.dll into an isolated %TEMP% folder,
///   runs the real installer with identical arguments (inheriting elevation, so only one UAC prompt),
///   waits for completion, cleans up temp files and forwards the exact exit code.
fn main() {
    std::process::exit(run());
}

fn run() -> i32 {
    let tmp = std::env::temp_dir().join(format!("BunnyZipInstRun_{}", std::process::id()));
    if fs::create_dir_all(&tmp).is_err() {
        return 2;
    }
    let core_exe = tmp.join("BunnyZipSetupCore.exe");
    let loader_dll = tmp.join("WebView2Loader.dll");

    if fs::write(&core_exe, include_bytes!(concat!(env!("OUT_DIR"), "/core.exe"))).is_err() {
        return 2;
    }
    if fs::write(
        &loader_dll,
        include_bytes!(concat!(env!("OUT_DIR"), "/WebView2Loader.dll")),
    )
    .is_err()
    {
        return 2;
    }

    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let res = Command::new(&core_exe)
        .args(&args)
        .current_dir(std::env::current_dir().unwrap_or_else(|_| tmp.clone()))
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status();

    // Give detached WebView2 helper processes a moment to release file handles, then clean up
    for _ in 0..20 {
        match fs::remove_dir_all(&tmp) {
            Ok(_) => break,
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(150)),
        }
    }

    match res {
        Ok(st) => st.code().unwrap_or(0),
        Err(_) => 1,
    }
}
