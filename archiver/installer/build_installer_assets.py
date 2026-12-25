# -*- coding: utf-8 -*-
"""Build modern NSIS installer bitmaps and subsetted HarmonyOS Sans SC fonts.

Run from repo root (or anywhere): python archiver/installer/build_installer_assets.py
Outputs into archiver/installer/assets/.
"""
import io
import os
from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter, ImageFont
from fontTools import subset
from fontTools.ttLib import TTFont

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
OUT = HERE / "assets"
OUT.mkdir(parents=True, exist_ok=True)

NSIS_DIR = REPO / "tools" / "nsis" / "nsis-3.11"
ICON_PNG = REPO / "archiver" / "dist" / "icon.png"
FONT_DIR = REPO / "archiver" / "dist" / "fonts"


def collect_font_chars():
    chars = set(chr(c) for c in range(0x20, 0x7F))
    # General punctuation, CJK symbols & punctuation, fullwidth forms
    for a, b in [(0x2000, 0x206F), (0x3000, 0x303F), (0xFF00, 0xFFEF), (0x2020, 0x2027)]:
        for c in range(a, b + 1):
            chars.add(chr(c))
    # GB2312 level-1 common 3755 Chinese characters (covers every standard UI string)
    for hi in range(0xB0, 0xD8):
        for lo in range(0xA1, 0xFF):
            try:
                chars.add(bytes([hi, lo]).decode("gb2312"))
            except Exception:
                pass
    # Plus every literal character in our NSIS script & NSIS SimpChinese language files
    for p in [HERE / "BunnyZip.nsi", NSIS_DIR / "Contrib" / "Language files" / "SimpChinese.nsh"]:
        s = p.read_bytes().decode("utf-8-sig", errors="ignore")
        chars.update(s)
    nlf_bytes = (NSIS_DIR / "Contrib" / "Language files" / "SimpChinese.nlf").read_bytes()
    for enc in ("utf-16le", "gbk", "utf-8"):
        s = nlf_bytes.decode(enc, errors="ignore")
        for ch in s:
            if "\u4e00" <= ch <= "\u9fff" or ch in "，。！？：；（）【】《》、—…·":
                chars.add(ch)
    chars = sorted(c for c in chars if c != "\x00")
    return "".join(chars)


def make_subset_font(src_name, dst_name, text):
    font = TTFont(str(FONT_DIR / src_name))
    opts = subset.Options()
    opts.name_IDs = ["*"]
    opts.name_legacy = True
    opts.name_languages = ["*"]
    opts.layout_features = ["kern"]
    opts.hinting = True
    opts.desubroutinize = True
    sub = subset.Subsetter(options=opts)
    sub.populate(text=text)
    sub.subset(font)

    # Ensure English GDI family name is uniform: Regular vs Bold under same family.
    is_bold = "Bold" in dst_name and "Semi" not in dst_name
    fam = "HarmonyOS Sans SC"
    sub_name = "Bold" if is_bold else "Regular"
    full = f"{fam} {sub_name}" if is_bold else fam
    ps = f"HarmonyOS_Sans_SC_{sub_name}"
    for rec in font["name"].names:
        if rec.nameID in (1, 16):
            val = fam
        elif rec.nameID in (2, 17):
            val = sub_name
        elif rec.nameID == 4:
            val = full
        elif rec.nameID == 6:
            val = ps
        else:
            continue
        try:
            rec.string = val.encode(rec.getEncoding(), errors="replace")
        except Exception:
            rec.string = val.encode("utf-16-be")

    out_path = OUT / dst_name
    font.save(str(out_path))
    print(f"font {dst_name}: {out_path.stat().st_size / 1024:.0f} KB")


def vertical_gradient(size, top_rgb, bottom_rgb):
    w, h = size
    img = Image.new("RGBA", (w, h))
    px = img.load()
    for y in range(h):
        t = y / max(1, h - 1)
        r = int(top_rgb[0] + (bottom_rgb[0] - top_rgb[0]) * t)
        g = int(top_rgb[1] + (bottom_rgb[1] - top_rgb[1]) * t)
        b = int(top_rgb[2] + (bottom_rgb[2] - top_rgb[2]) * t)
        for x in range(w):
            px[x, y] = (r, g, b, 255)
    return img


def make_wizard_bitmap(icon, filename):
    W, H = 492, 942  # 3x of 164x314
    base = vertical_gradient((W, H), (238, 245, 255), (222, 236, 255)).convert("RGBA")

    deco = Image.new("RGBA", (W, H), (0, 0, 0, 0))
    d = ImageDraw.Draw(deco)
    # Soft ambient glows
    d.ellipse((-170, -140, 250, 280), fill=(255, 255, 255, 170))
    d.ellipse((260, 600, 660, 1000), fill=(10, 132, 255, 24))
    d.ellipse((-120, 520, 190, 830), fill=(76, 194, 255, 26))
    # Crisp thin accent rings
    d.ellipse((330, 70, 560, 300), outline=(10, 132, 255, 34), width=4)
    d.ellipse((-60, 430, 120, 610), outline=(10, 132, 255, 30), width=4)
    base = Image.alpha_composite(base, deco)

    # Soft shadow beneath logo
    shadow = Image.new("RGBA", (W, H), (0, 0, 0, 0))
    sd = ImageDraw.Draw(shadow)
    sd.ellipse((96, 590, 396, 652), fill=(30, 90, 180, 55))
    shadow = shadow.filter(ImageFilter.GaussianBlur(22))
    base = Image.alpha_composite(base, shadow)

    ic = icon.resize((276, 276), Image.LANCZOS)
    base.alpha_composite(ic, ((W - 276) // 2, 300))

    draw = ImageDraw.Draw(base)
    f_brand = ImageFont.truetype(str(FONT_DIR / "HarmonyOS_SansSC_Semibold.ttf"), 52)
    f_sub = ImageFont.truetype(str(FONT_DIR / "HarmonyOS_SansSC_Regular.ttf"), 27)
    f_ver = ImageFont.truetype(str(FONT_DIR / "HarmonyOS_SansSC_Regular.ttf"), 23)

    def centered(text, y, font, fill):
        bbox = draw.textbbox((0, 0), text, font=font)
        tw = bbox[2] - bbox[0]
        draw.text(((W - tw) / 2 - bbox[0], y - bbox[1]), text, font=font, fill=fill)

    centered("BunnyZip", 640, f_brand, (23, 55, 102, 255))
    centered("极速压缩 · 轻松解压", 722, f_sub, (77, 112, 156, 255))
    # Small accent pill bar
    draw.rounded_rectangle((W // 2 - 26, 790, W // 2 + 26, 796), radius=3, fill=(10, 132, 255, 210))

    out = OUT / filename
    base.convert("RGB").save(str(out), format="BMP")
    print("saved", out)


def make_header_bitmap(icon):
    W, H = 450, 171  # 3x of 150x57
    base = Image.new("RGBA", (W, H), (255, 255, 255, 255))
    halo = Image.new("RGBA", (W, H), (0, 0, 0, 0))
    hd = ImageDraw.Draw(halo)
    hd.ellipse((W - 148, 18, W - 36, 130), fill=(10, 132, 255, 18))
    halo = halo.filter(ImageFilter.GaussianBlur(8))
    base = Image.alpha_composite(base, halo)

    ic = icon.resize((112, 112), Image.LANCZOS)
    base.alpha_composite(ic, (W - 128, (H - 112) // 2))

    out = OUT / "header_r.bmp"
    base.convert("RGB").save(str(out), format="BMP")
    print("saved", out)


if __name__ == "__main__":
    icon = Image.open(ICON_PNG).convert("RGBA")
    make_wizard_bitmap(icon, "wizard.bmp")
    make_header_bitmap(icon)
    text = collect_font_chars()
    print("unique chars for subset:", len(text))
    make_subset_font("HarmonyOS_SansSC_Regular.ttf", "HarmonyOS_SansSC_Regular.ttf", text)
    make_subset_font("HarmonyOS_SansSC_Bold.ttf", "HarmonyOS_SansSC_Bold.ttf", text)
