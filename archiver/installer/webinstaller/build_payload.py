"""Build the embedded payload.tar.gz (POSIX USTAR, gzip) + metadata for the web installer.

USTAR format keeps tar headers trivial to parse in streaming Rust (no GNU long-name extensions).
"""
import io
import json
import os
import tarfile

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.abspath(os.path.join(HERE, "..", "..", ".."))
SRC = os.path.join(REPO, "BunnyZip")
ICON_SRC = os.path.join(REPO, "archiver", "src-tauri", "icons", "icon.ico")

OUT_TGZ = os.path.join(HERE, "payload.tar.gz")
OUT_META = os.path.join(HERE, "payload_meta.json")

FILES = [
    ("BunnyZip.exe", os.path.join(SRC, "BunnyZip.exe")),
    ("7z.dll", os.path.join(SRC, "7z.dll")),
    ("WebView2Loader.dll", os.path.join(SRC, "WebView2Loader.dll")),
    ("7z-License.txt", os.path.join(SRC, "7z-License.txt")),
    ("bunnyzip_ctx.dll", os.path.join(SRC, "bunnyzip_ctx.dll")),
    ("icon.ico", ICON_SRC),
    ("shell/AppxManifest.xml", os.path.join(SRC, "shell", "AppxManifest.xml")),
    ("shell/install.ps1", os.path.join(SRC, "shell", "install.ps1")),
    ("shell/uninstall.ps1", os.path.join(SRC, "shell", "uninstall.ps1")),
]
for name in sorted(os.listdir(os.path.join(SRC, "shell", "Assets"))):
    if name.lower().endswith(".png"):
        FILES.append((f"shell/Assets/{name}", os.path.join(SRC, "shell", "Assets", name)))
for name in sorted(os.listdir(os.path.join(SRC, "icons"))):
    if name.lower().endswith(".ico"):
        FILES.append((f"icons/{name}", os.path.join(SRC, "icons", name)))

DIRS = ["shell/microsoft.system.package.metadata/"]


def main():
    for arc, p in FILES:
        if not os.path.isfile(p):
            raise FileNotFoundError(p)
    total_bytes = sum(os.path.getsize(p) for _, p in FILES)

    def reset_mtime(ti):
        ti.mtime = 0
        ti.uid = ti.gid = 0
        ti.uname = ti.gname = ""
        return ti

    with tarfile.open(OUT_TGZ, "w:gz", format=tarfile.USTAR_FORMAT, compresslevel=9) as tf:
        for d in DIRS:
            ti = tarfile.TarInfo(d)
            ti.type = tarfile.DIRTYPE
            ti.mode = 0o755
            tf.addfile(reset_mtime(ti))
        for arc, p in FILES:
            ti = tarfile.TarInfo(arc)
            ti.size = os.path.getsize(p)
            ti.mode = 0o644
            with open(p, "rb") as f:
                tf.addfile(reset_mtime(ti), f)

    meta = {
        "total_bytes": total_bytes,
        "file_count": len(FILES),
        "tgz_size": os.path.getsize(OUT_TGZ),
        "required_mb": round(total_bytes / 1024 / 1024, 1),
    }
    with open(OUT_META, "w", encoding="utf-8") as f:
        json.dump(meta, f, indent=2)
    print(json.dumps(meta, indent=2))


if __name__ == "__main__":
    main()
