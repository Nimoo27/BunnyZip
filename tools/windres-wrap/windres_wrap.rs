// windres 预处理兼容包装器（安装为 tools/mingw64/bin/windres.exe）
//
// 原因：迁移包 tools/mingw64 只有 bin/，缺 gcc 的 cc1.exe 与运行时 DLL，
// GNU windres 默认调 gcc 预处理 .rc 会失败（preprocessing failed），
// 导致 tauri-build 编译 resource.rc 报错。
//
// 做法：真正的 windres 改名为同目录的 windres-real.exe；本程序冒充 windres：
//   1) 普通调用（带 --input/--output 等）：转发给 windres-real.exe，并追加
//      --preprocessor "<自身路径>"；
//   2) 被 windres 当预处理器调用（参数只剩 -I<dir> 和 .rc 路径）：把 .rc
//      原样输出到 stdout。Tauri 生成的 resource.rc 只有 VERSIONINFO / ICON /
//      manifest，没有 #include / #ifdef，原样输出即可通过。
//
// 重新编译（需 PATH 里有 rustc）：
//   rustc -O tools/windres-wrap/windres_wrap.rs -o tools/mingw64/bin/windres.exe

use std::io::Write;
use std::process::{Command, ExitCode};

fn is_preprocessor_invocation(args: &[String]) -> bool {
    let has_windres_flag = args.iter().skip(1).any(|a| {
        matches!(
            a.as_str(),
            "--input" | "--output" | "--version" | "--help" | "-h" | "-V"
        )
    });
    if has_windres_flag {
        return false;
    }
    // windres 调预处理器时只传 -I<dir> 和 .rc 路径
    args.iter()
        .skip(1)
        .any(|a| a.to_ascii_lowercase().ends_with(".rc"))
}

fn run_preprocessor(args: &[String]) -> ExitCode {
    // 最后一个存在且以 .rc 结尾的参数就是资源脚本
    let input = args.iter().skip(1).rev().find(|a| {
        a.to_ascii_lowercase().ends_with(".rc") && std::path::Path::new(a.as_str()).is_file()
    });
    let Some(path) = input else {
        return ExitCode::from(1);
    };
    match std::fs::read(path) {
        Ok(bytes) => {
            let mut out = std::io::stdout();
            match out.write_all(&bytes).and_then(|_| out.flush()) {
                Ok(_) => ExitCode::SUCCESS,
                Err(_) => ExitCode::from(1),
            }
        }
        Err(_) => ExitCode::from(1),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if is_preprocessor_invocation(&args) {
        return run_preprocessor(&args);
    }
    let Ok(self_exe) = std::env::current_exe() else {
        return ExitCode::from(1);
    };
    let Some(dir) = self_exe.parent() else {
        return ExitCode::from(1);
    };
    let real = dir.join("windres-real.exe");
    // windres 通过 popen 拼命令行，路径带空格时需自行加引号
    let pp_arg = format!("\"{}\"", self_exe.display());
    match Command::new(&real)
        .args(&args[1..])
        .arg("--preprocessor")
        .arg(&pp_arg)
        .status()
    {
        Ok(s) if s.success() => ExitCode::SUCCESS,
        Ok(s) => ExitCode::from(s.code().unwrap_or(1) as u8),
        Err(_) => ExitCode::from(1),
    }
}
