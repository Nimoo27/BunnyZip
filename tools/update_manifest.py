#!/usr/bin/env python
"""生成 docs/update/latest.json —— 更新检查的备用清单镜像（不走 api.github.com）。

用法：
  python tools/update_manifest.py <版本号> <安装包路径> [说明文本文件]

示例：
  python tools/update_manifest.py 0.3.16-beta BunnyZip/BunnyZip-Setup-0.3.16-beta.exe
  python tools/update_manifest.py 0.3.16-beta BunnyZip/BunnyZip-Setup-0.3.16-beta.exe notes.txt

每次发版后运行一次并提交 docs/update/latest.json：
  - jsDelivr / raw.githubusercontent 会直接提供该清单，App 在 GitHub API 限额时用它完成一键更新。
"""
import hashlib
import json
import os
import sys

REPO = "Nimoo27/BunnyZip"
ROOT = os.path.normpath(os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
OUT = os.path.join(ROOT, "docs", "update", "latest.json")


def main():
    if len(sys.argv) < 3:
        print(__doc__)
        raise SystemExit(2)
    version = sys.argv[1].strip().lstrip("vV")
    exe = sys.argv[2]
    if not os.path.isfile(exe):
        raise SystemExit("安装包不存在: " + exe)
    name = os.path.basename(exe)
    if not (name.lower().startswith("bunnyzip-setup") and name.lower().endswith(".exe")):
        raise SystemExit("安装包文件名不符合 BunnyZip-Setup*.exe: " + name)
    notes = ""
    if len(sys.argv) >= 4 and os.path.isfile(sys.argv[3]):
        notes = open(sys.argv[3], encoding="utf-8").read().strip()
    data = open(exe, "rb").read()
    manifest = {
        "version": version,
        "url": "https://github.com/%s/releases/tag/v%s" % (REPO, version),
        "notes": notes,
        "asset_url": "https://github.com/%s/releases/download/v%s/%s" % (REPO, version, name),
        "asset_name": name,
        "asset_size": len(data),
        "sha256": hashlib.sha256(data).hexdigest(),
    }
    os.makedirs(os.path.dirname(OUT), exist_ok=True)
    with open(OUT, "w", encoding="utf-8", newline="\n") as f:
        json.dump(manifest, f, ensure_ascii=False, indent=2)
        f.write("\n")
    print("wrote", OUT)
    print(json.dumps(manifest, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
