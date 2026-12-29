# -*- coding: utf-8 -*-
"""从 icon.ico 生成 MSIX 稀疏包所需的标准图标资产。

背景（实测结论，2026-12-29）：
- Windows 11 新式右键菜单的「分组标题」图标取自稀疏包 AppList 的 Square44x44Logo 资产；
  它不走 IExplorerCommand::GetIcon（二级子命令图标才走 GetIcon，所以没有这个问题）。
- 实测 Explorer 直接加载 `Assets/Square44x44Logo.png`（44px 基底）再缩放渲染，而且只要
  图标里有非不透明（alpha < 255）像素，边缘就会出现 1px 的绿/黄/红异常色边（纯色不透明
  方块则完全干净）。
- 因此 Square44x44Logo 全系（含 targetsize / scale / unplated 变体）统一生成**完全不透明**
  的图标：把透明/半透明处的颜色向内取最近的不透明颜色外扩填充（color bleed），再把
  alpha 全部置 255。这样图标本身就是一枚实心蓝色方块，不依赖菜单底色，深色/浅色主题下
  观感一致，也不会出现底板。

用法： python archiver/shell/make_assets.py
（母版：archiver/src-tauri/icons/icon.ico；改图标后重跑即可）
"""
import os
import shutil

import numpy as np
from PIL import Image

HERE = os.path.dirname(os.path.abspath(__file__))
ICO = os.path.abspath(os.path.join(HERE, "..", "src-tauri", "icons", "icon.ico"))
OUT = os.path.join(HERE, "Assets")
MIRROR = os.path.abspath(os.path.join(HERE, "..", "..", "BunnyZip", "shell", "Assets"))

SOLID_ALPHA = 245


def load_ico_frames():
    """{边长: RGBA 图}：icon.ico 里已有的各尺寸帧"""
    frames = {}
    ico = Image.open(ICO)
    for sz in sorted(ico.info.get("sizes", [])):
        im = Image.open(ICO)
        im.size = sz
        frames[sz[0]] = im.convert("RGBA")
    return frames


def bleed_flatten(rgba: np.ndarray, iters: int = 64) -> np.ndarray:
    """把不透明像素的 RGB 向外扩，填满透明/半透明区域，再把 alpha 全部置 255。

    结果：整张图完全不透明，四角与边缘是图标自身边缘的颜色（蓝色），没有任何底板。
    """
    rgb = rgba[..., :3].astype(np.float32)
    alpha = rgba[..., 3]
    known = alpha >= SOLID_ALPHA
    out = rgb.copy()
    out[~known] = 0.0
    filled = known.copy()
    for _ in range(iters):
        if filled.all():
            break
        f = filled.astype(np.float32)
        acc = np.zeros_like(out)
        cnt = np.zeros(filled.shape, np.float32)
        for dy in (-1, 0, 1):
            for dx in (-1, 0, 1):
                if dx == 0 and dy == 0:
                    continue
                sh_f = np.roll(np.roll(f, dy, axis=0), dx, axis=1)
                sh_c = np.roll(np.roll(out, dy, axis=0), dx, axis=1)
                acc += sh_c * sh_f[..., None]
                cnt += sh_f
        new = (~filled) & (cnt > 0)
        out[new] = acc[new] / cnt[new][:, None]
        filled = filled | new
    if not filled.all():
        avg = rgb[known].mean(axis=0) if known.any() else np.array([70, 150, 240], np.float32)
        out[~filled] = avg
    res = np.empty_like(rgba)
    res[..., :3] = np.clip(np.where(known[..., None], rgb, out), 0, 255).astype(np.uint8)
    res[..., 3] = 255
    return res


def make_master(size: int = 512) -> Image.Image:
    """完全不透明母图：取 icon.ico 最大帧 → 外扩填充 → alpha 全 255 → 放大到 size。"""
    frames = load_ico_frames()
    big = frames[max(frames)]
    flat = bleed_flatten(np.array(big))
    img = Image.fromarray(flat, "RGBA").resize((size, size), Image.LANCZOS)
    a = np.array(img)
    a[..., 3] = 255
    return Image.fromarray(a, "RGBA")


def resize_rgba(master: Image.Image, size: int) -> Image.Image:
    """缩放母图并保证输出 alpha 恒为 255。"""
    out = master.resize((size, size), Image.LANCZOS).convert("RGBA")
    a = np.array(out)
    a[..., 3] = 255
    return Image.fromarray(a, "RGBA")


def main():
    master = make_master(512)
    os.makedirs(OUT, exist_ok=True)
    # 清掉旧的生成物，避免改规格后残留旧尺寸
    for f in os.listdir(OUT):
        if f.lower().endswith(".png"):
            os.remove(os.path.join(OUT, f))

    def save(name: str, size: int):
        resize_rgba(master, size).save(os.path.join(OUT, name), optimize=True)

    # Package Logo（设置/应用列表）
    save("StoreLogo.png", 50)
    # Square44x44Logo：基础 + targetsize + scale + unplated 变体（全部不透明，消除右键菜单色边）
    save("Square44x44Logo.png", 44)
    sizes = (16, 20, 24, 28, 30, 32, 36, 40, 44, 48, 60, 64, 72, 80, 96, 128, 256)
    for n in sizes:
        save(f"Square44x44Logo.targetsize-{n}.png", n)
        save(f"Square44x44Logo.targetsize-{n}_altform-unplated.png", n)
        save(f"Square44x44Logo.targetsize-{n}_altform-lightunplated.png", n)
    for sc in (100, 125, 150, 200):
        sz = round(44 * sc / 100)
        save(f"Square44x44Logo.scale-{sc}.png", sz)
        save(f"Square44x44Logo.scale-{sc}_altform-unplated.png", sz)
        save(f"Square44x44Logo.scale-{sc}_altform-lightunplated.png", sz)
    # Square150x150Logo：基础 + scale
    save("Square150x150Logo.png", 150)
    for sc in (100, 150, 200):
        save(f"Square150x150Logo.scale-{sc}.png", round(150 * sc / 100))

    if os.path.isdir(os.path.dirname(MIRROR)):
        if os.path.isdir(MIRROR):
            shutil.rmtree(MIRROR)
        shutil.copytree(OUT, MIRROR)

    print("assets:", len(os.listdir(OUT)), "->", OUT)
    print("mirrored ->", MIRROR)


if __name__ == "__main__":
    main()
