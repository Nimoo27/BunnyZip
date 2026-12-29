#!/usr/bin/env python
"""构建“发布用”BunnyZip.exe：剔除开发者模式（源码仓库仍保留开发者模式代码）。

用法（在项目根目录或任意目录执行均可）：
  python tools/build_release.py            # 构建并复制到 BunnyZip/BunnyZip.exe
  python tools/build_release.py --no-copy  # 只构建，不覆盖 BunnyZip/BunnyZip.exe
  python tools/build_release.py --inno     # 顺带用 Inno Setup 打包安装程序

它会：
  1. 把 archiver/dist 复制到临时目录，跳过 menulab.html，并删除所有
     <!-- BZ_DEV_START --> ... <!-- BZ_DEV_END --> / /* BZ_DEV_START */ ... /* BZ_DEV_END */ 块；
  2. 用 --no-default-features --features custom-protocol 编译（Rust 侧 devmode 特性关闭）；
  3. 通过 TAURI_CONFIG 环境变量把 frontendDist 指到剔除后的临时 dist 再嵌入 exe；
  4. 结束后删除临时目录，不改动仓库里的任何源码文件。

本地开发/调试仍用普通构建（默认带 devmode 特性）：
  cargo build --release --features custom-protocol
"""
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile

ROOT = os.path.normpath(os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
TAURI_DIR = os.path.join(ROOT, "archiver", "src-tauri")
DIST = os.path.join(ROOT, "archiver", "dist")
BUNNY_DIR = os.path.join(ROOT, "BunnyZip")
BIN = os.path.join(BUNNY_DIR, "BunnyZip.exe")
ISCC = r"C:/Users/Rin75/AppData/Local/Programs/Inno Setup 6/ISCC.exe"
ISS_DIR = os.path.join(ROOT, "archiver", "installer", "inno")
ISS = os.path.join(ISS_DIR, "BunnyZipInno.iss")

RE_HTML = re.compile(r"[ \t]*<!--\s*BZ_DEV_START\s*-->.*?<!--\s*BZ_DEV_END\s*-->[ \t]*\r?\n?", re.S)
RE_JS = re.compile(r"[ \t]*/\*\s*BZ_DEV_START\s*\*/.*?/\*\s*BZ_DEV_END\s*\*/[ \t]*\r?\n?", re.S)


def stage_dist(stage):
    shutil.copytree(
        DIST,
        stage,
        dirs_exist_ok=True,
        ignore=shutil.ignore_patterns("menulab.html", "*.bak", "*.map"),
    )
    removed = 0
    for name in os.listdir(stage):
        if not name.lower().endswith((".html", ".htm", ".js", ".css")):
            continue
        p = os.path.join(stage, name)
        with open(p, "r", encoding="utf-8-sig") as f:
            txt = f.read()
        new, n1 = RE_HTML.subn("", txt)
        new, n2 = RE_JS.subn("", new)
        if n1 or n2:
            removed += n1 + n2
            with open(p, "w", encoding="utf-8", newline="\n") as f:
                f.write(new)
    if os.path.exists(os.path.join(stage, "menulab.html")):
        raise SystemExit("menulab.html 未被剔除")
    for name in os.listdir(stage):
        if name.lower().endswith((".html", ".htm", ".js", ".css")):
            with open(os.path.join(stage, name), "r", encoding="utf-8-sig") as f:
                if "BZ_DEV_START" in f.read():
                    raise SystemExit("仍有未剔除的开发者模式区块: " + name)
    print("[stage] 已剔除开发者模式区块 %d 处，并移除 menulab.html" % removed)


def main():
    no_copy = "--no-copy" in sys.argv
    run_inno = "--inno" in sys.argv

    stage = tempfile.mkdtemp(prefix="bz-release-dist-")
    try:
        stage_dist(stage)
        env = dict(os.environ)
        mingw = os.path.join(ROOT, "tools", "mingw64", "bin")
        env["PATH"] = mingw + os.pathsep + env.get("PATH", "")
        # 必须是相对路径（相对 tauri.conf.json 所在目录）：绝对路径 C:/... 会被 Tauri 当成 URL scheme
        # 而不是目录，导致前端资源不被嵌入、运行时去读临时目录（临时目录已删 → 白屏）
        rel_stage = os.path.relpath(stage, TAURI_DIR).replace("\\", "/")
        env["TAURI_CONFIG"] = json.dumps({"build": {"frontendDist": rel_stage}})
        # 强制重新展开 generate_context!，确保嵌入的是剔除后的前端资源
        main_rs = os.path.join(TAURI_DIR, "src", "main.rs")
        os.utime(main_rs, None)

        cmd = ["cargo", "build", "--release", "--no-default-features", "--features", "custom-protocol"]
        print("[build] cwd=%s cmd=%s" % (TAURI_DIR, " ".join(cmd)))
        r = subprocess.run(cmd, cwd=TAURI_DIR, env=env)
        if r.returncode != 0:
            raise SystemExit("cargo build 失败")

        out = os.path.join(TAURI_DIR, "target", "release", "bunnyzip.exe")
        if not os.path.isfile(out):
            raise SystemExit("未找到构建产物: " + out)
        print("[ok] %s  %d B" % (out, os.path.getsize(out)))
        if not no_copy:
            os.makedirs(BUNNY_DIR, exist_ok=True)
            shutil.copy2(out, BIN)
            print("[ok] 已复制到 %s  %d B" % (BIN, os.path.getsize(BIN)))
        if run_inno:
            if not os.path.isfile(ISCC):
                raise SystemExit("未找到 ISCC: " + ISCC)
            r2 = subprocess.run([ISCC, ISS], cwd=ISS_DIR)
            if r2.returncode != 0:
                raise SystemExit("ISCC 打包失败")
            print("[ok] Inno 安装包已生成")
    finally:
        shutil.rmtree(stage, ignore_errors=True)


if __name__ == "__main__":
    main()
