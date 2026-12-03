#!/usr/bin/env python3
"""Renders the cell dumps written by `cargo test --lib shots -- --ignored`
(set TMS_SHOTS to a directory) into the PNGs under docs/screenshots.

    TMS_SHOTS=/tmp/shots cargo test --lib shots -- --ignored
    python3 docs/render_shots.py /tmp/shots docs/screenshots
"""
import json
import sys
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

FONT = "/usr/share/fonts/truetype/jetbrains-mono/JetBrainsMono-Regular.ttf"
FALLBACK = "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf"
WIDE = set("☐☑▣⎇✦↗⌕⊘◎◐◑⏸△▲✗‼↩≋◷◈↺▤▥▢▸")
BOLD = "/usr/share/fonts/truetype/jetbrains-mono/JetBrainsMono-Bold.ttf"
SIZE, SCALE = 15, 2
BG, TEXT = (26, 27, 38), (192, 202, 245)
CHROME = (22, 22, 30)


def render(src: Path, dst: Path) -> None:
    data = json.loads(src.read_text())
    w, h, cells = data["w"], data["h"], data["cells"]
    fb = ImageFont.truetype(FALLBACK, SIZE * SCALE)
    regular, bold = ImageFont.truetype(FONT, SIZE * SCALE), ImageFont.truetype(BOLD, SIZE * SCALE)
    cw = round(regular.getlength("M"))
    ch = round(SIZE * SCALE * 1.45)
    pad, bar = 20 * SCALE, 34 * SCALE
    img = Image.new("RGB", (w * cw + pad * 2, h * ch + pad * 2 + bar), (15, 16, 24))
    d = ImageDraw.Draw(img)
    d.rounded_rectangle((pad // 2, pad // 2, img.width - pad // 2, img.height - pad // 2), 12 * SCALE, fill=BG)
    d.rounded_rectangle((pad // 2, pad // 2, img.width - pad // 2, pad // 2 + bar), 12 * SCALE, fill=CHROME)
    d.rectangle((pad // 2, pad // 2 + bar - 12 * SCALE, img.width - pad // 2, pad // 2 + bar), fill=CHROME)
    for i, c in enumerate([(255, 95, 86), (255, 189, 46), (39, 201, 63)]):
        cx, cy = pad + i * 20 * SCALE, pad // 2 + bar // 2
        d.ellipse((cx - 6 * SCALE, cy - 6 * SCALE, cx + 6 * SCALE, cy + 6 * SCALE), fill=c)
    title = ImageFont.truetype(FONT, 12 * SCALE)
    d.text((img.width // 2, pad // 2 + bar // 2), "tms", font=title, fill=(86, 95, 137), anchor="mm")
    ox, oy = pad, pad + bar
    for y in range(h):
        for x in range(w):
            c = cells[y * w + x]
            px, py = ox + x * cw, oy + y * ch
            if c["bg"]:
                d.rectangle((px, py, px + cw, py + ch), fill=tuple(c["bg"]))
            if c["s"].strip():
                f = fb if c["s"] in WIDE else (bold if c["b"] else regular)
                d.text((px, py + ch // 2), c["s"], font=f, fill=tuple(c["fg"] or TEXT), anchor="lm")
    img.save(dst)


if __name__ == "__main__":
    src, dst = Path(sys.argv[1]), Path(sys.argv[2])
    for f in sorted(src.glob("*.json")):
        render(f, dst / f"{f.stem}.png")
        print("wrote", dst / f"{f.stem}.png")
