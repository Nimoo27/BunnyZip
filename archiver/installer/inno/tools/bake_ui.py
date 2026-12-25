#!/usr/bin/env python
"""Bake BunnyZip Inno install UI bitmaps from the scheme-B design preview.

Outputs (all @2x, 1200x646 client 600x323):
  ui/welcome.png ui/dir.png ui/inst.png ui/finish.png ui/finish_off.png
  ui/stub.png                 transparent hotspot image
  ui/p000.png .. ui/p100.png  progress fill strips (5% steps, transparent bg, 732x12)

Run:  python bake_ui.py           (uses Edge headless to render the HTML preview)
"""
import os
import shutil
import subprocess
import sys
import tempfile
import time

from PIL import Image, ImageDraw

HERE = os.path.dirname(os.path.abspath(__file__))
UI_DIR = os.path.normpath(os.path.join(HERE, "..", "ui"))
PREVIEW = os.path.normpath(
    os.path.join(HERE, "..", "..", "..", "..", "..", "..", "2026-12-24-10-03-56", "installer-ui-preview", "index.html")
)
PREVIEW_URL = "file:///" + PREVIEW.replace("\\", "/")

EDGE_CANDIDATES = [
    r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
    r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
]

SHOT_SIZE = (1200, 646)

SHOTS = [
    ("u_welcome.png", "export=1#welcome"),
    ("u_dir.png", "export=1&clean=1#dir"),
    ("u_inst.png", "export=1&clean=1#inst"),
    ("u_finish.png", "export=1#finish"),
    ("u_finish_off.png", "export=1&unchecked=1#finish"),
]


def find_edge():
    for c in EDGE_CANDIDATES:
        if os.path.isfile(c):
            return c
    raise SystemExit("msedge.exe not found")


def bake_screens(edge):
    for name, hs in SHOTS:
        out = os.path.join(UI_DIR, name)
        ok = os.path.isfile(out) and Image.open(out).size == SHOT_SIZE
        for attempt in range(5):
            if ok:
                break
            if os.path.isfile(out):
                try:
                    os.remove(out)
                except OSError:
                    pass
            prof = tempfile.mkdtemp(prefix="bzshot_")
            cmd = [
                edge, "--headless=new", "--disable-gpu", "--hide-scrollbars", "--no-first-run",
                "--user-data-dir=" + prof, "--force-device-scale-factor=2",
                "--window-size=600,323", "--screenshot=" + out,
                PREVIEW_URL + "?" + hs,
            ]
            try:
                subprocess.run(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=60)
            except Exception:
                pass
            shutil.rmtree(prof, ignore_errors=True)
            if os.path.isfile(out) and Image.open(out).size == SHOT_SIZE:
                ok = True
                break
            time.sleep(2.0)
        if not ok:
            raise SystemExit("screenshot failed or wrong size: " + name)
        print("shot", name, Image.open(out).size)


def bake_stub():
    im = Image.new("RGBA", (8, 8), (0, 0, 0, 0))
    im.save(os.path.join(UI_DIR, "u_stub.png"))


def lerp(a, b, t):
    return int(round(a + (b - a) * t))


def bake_progress():
    total_w = 732  # 366 logical px * 2
    h = 12        # 6 logical px * 2
    c0 = (10, 132, 255)
    c1 = (76, 194, 255)
    for pct in range(0, 101, 5):
        im = Image.new("RGBA", (total_w, h), (0, 0, 0, 0))
        if pct > 0:
            w = max(h, int(round(total_w * pct / 100.0)))
            fill = Image.new("RGBA", (w, h), (0, 0, 0, 0))
            px = fill.load()
            for x in range(w):
                t = x / max(1, w - 1)
                px_col = (lerp(c0[0], c1[0], t), lerp(c0[1], c1[1], t), lerp(c0[2], c1[2], t), 255)
                for y in range(h):
                    px[x, y] = px_col
            mask = Image.new("L", (w, h), 0)
            ImageDraw.Draw(mask).rounded_rectangle([0, 0, w - 1, h - 1], radius=h // 2, fill=255)
            im.paste(fill, (0, 0), mask)
        im.save(os.path.join(UI_DIR, "u_p%03d.png" % pct))
    print("progress strips: 21")


def main():
    os.makedirs(UI_DIR, exist_ok=True)
    if "--no-shots" not in sys.argv:
        bake_screens(find_edge())
    bake_stub()
    bake_progress()


if __name__ == "__main__":
    main()
