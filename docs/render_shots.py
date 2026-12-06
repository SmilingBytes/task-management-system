#!/usr/bin/env python3
"""Renders the cell dumps written by `cargo test --lib shots -- --ignored`
(set BANAI_SHOTS to a directory) into the PNGs under docs/screenshots.

    BANAI_SHOTS=/tmp/shots cargo test --lib shots -- --ignored
    python3 docs/render_shots.py /tmp/shots docs/screenshots

Needs Pillow, fontTools and JetBrains Mono (the Nerd Font build works too);
glyphs the main font lacks come from DejaVu or Noto symbol fonts.
"""
import json
import sys
from pathlib import Path

from fontTools.ttLib import TTFont
from PIL import Image, ImageDraw, ImageFont

def font(*names: str) -> str:
    """First of the usual install locations that has one of the files."""
    dirs = ["/usr/share/fonts/truetype/jetbrains-mono", "/usr/share/fonts/TTF", "/usr/share/fonts/truetype/dejavu",
            "/usr/share/fonts/noto", str(Path.home() / ".local/share/fonts")]
    for d in dirs:
        for n in names:
            if (Path(d) / n).is_file():
                return str(Path(d) / n)
    sys.exit(f"none of {names} found in {dirs}")


FONT = font("JetBrainsMono-Regular.ttf", "JetBrainsMonoNerdFont-Regular.ttf")
# Symbol fonts tried in order for glyphs the main font lacks.
FALLBACKS = [f for f in (font(n) if any((Path(d) / n).is_file() for d in [
    "/usr/share/fonts/truetype/dejavu", "/usr/share/fonts/TTF", "/usr/share/fonts/noto"]) else None
    for n in ["DejaVuSansMono.ttf", "NotoSansSymbols2-Regular.ttf", "NotoSansSymbols-Regular.ttf", "NotoSansMono-Regular.ttf"]) if f]
WIDE = set("☐☑▣⎇✦↗⌕⊘◎◐◑⏸△▲✗‼↩≋◷◈↺▤▥▢▸")
BOLD = font("JetBrainsMono-Bold.ttf", "JetBrainsMonoNerdFont-Bold.ttf")
SIZE, SCALE = 15, 2
BG, TEXT = (26, 27, 38), (192, 202, 245)
CHROME = (22, 22, 30)


def render(src: Path, dst: Path) -> None:
    data = json.loads(src.read_text())
    w, h, cells = data["w"], data["h"], data["cells"]
    main_cmap = TTFont(FONT).getBestCmap()
    fallbacks = [(TTFont(f).getBestCmap(), ImageFont.truetype(f, SIZE * SCALE)) for f in FALLBACKS]

    def fb_for(s: str):
        return next((f for cmap, f in fallbacks if all(ord(c) in cmap for c in s)), None)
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
    d.text((img.width // 2, pad // 2 + bar // 2), "banai — ~/src/plexor", font=title, fill=(86, 95, 137), anchor="mm")
    ox, oy = pad, pad + bar
    for y in range(h):
        for x in range(w):
            c = cells[y * w + x]
            px, py = ox + x * cw, oy + y * ch
            if c["bg"]:
                d.rectangle((px, py, px + cw, py + ch), fill=tuple(c["bg"]))
            if c["s"].strip():
                own = all(ord(ch) in main_cmap for ch in c["s"])
                f = (bold if c["b"] else regular) if own and c["s"] not in WIDE else (fb_for(c["s"]) or regular)
                d.text((px, py + ch // 2), c["s"], font=f, fill=tuple(c["fg"] or TEXT), anchor="lm")
    img.save(dst)


if __name__ == "__main__":
    src, dst = Path(sys.argv[1]), Path(sys.argv[2])
    for f in sorted(src.glob("*.json")):
        render(f, dst / f"{f.stem}.png")
        print("wrote", dst / f"{f.stem}.png")
