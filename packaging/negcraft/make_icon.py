#!/usr/bin/env python3
"""Draw the NegCraft app icon (original work): a strip of colour-negative film, orange base,
with sprocket holes and one frame whose inverted sun reads as a positive. Writes
assets/app-icon/negcraft-512.png and negcraft-1024.png. Needs Pillow."""
import sys
from pathlib import Path
from PIL import Image, ImageDraw, ImageFilter

def icon(size: int) -> Image.Image:
    s = size / 1024
    img = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    # macOS-style rounded square with margin
    m, r = int(100 * s), int(185 * s)
    d.rounded_rectangle([m, m, size - m, size - m], r, fill=(24, 22, 26, 255))
    # the film strip, tilted
    strip = Image.new("RGBA", (int(1100 * s), int(560 * s)), (0, 0, 0, 0))
    sd = ImageDraw.Draw(strip)
    w, h = strip.size
    sd.rectangle([0, 0, w, h], fill=(214, 120, 52, 255))  # orange mask base
    hole_w, hole_h = int(46 * s), int(62 * s)
    for i in range(14):
        x = int((30 + i * 78) * s)
        for y in (int(28 * s), h - int(28 * s) - hole_h):
            sd.rounded_rectangle([x, y, x + hole_w, y + hole_h], int(10 * s), fill=(24, 22, 26, 255))
    # two frames: a negative (dark sky, light sun) and its positive
    fy0, fy1 = int(120 * s), h - int(120 * s)
    frames = [(int(70 * s), int(520 * s), "neg"), (int(560 * s), int(1010 * s), "pos")]
    for x0, x1, kind in frames:
        if kind == "neg":
            sd.rectangle([x0, fy0, x1, fy1], fill=(120, 70, 40, 255))
            cx, cy, rr = (x0 + x1) // 2, (fy0 + fy1) // 2 - int(20 * s), int(70 * s)
            sd.ellipse([cx - rr, cy - rr, cx + rr, cy + rr], fill=(40, 60, 120, 255))
            sd.rectangle([x0, fy1 - int(80 * s), x1, fy1], fill=(170, 120, 150, 255))
        else:
            sd.rectangle([x0, fy0, x1, fy1], fill=(70, 150, 215, 255))
            cx, cy, rr = (x0 + x1) // 2, (fy0 + fy1) // 2 - int(20 * s), int(70 * s)
            sd.ellipse([cx - rr, cy - rr, cx + rr, cy + rr], fill=(255, 214, 110, 255))
            sd.rectangle([x0, fy1 - int(80 * s), x1, fy1], fill=(60, 120, 70, 255))
    strip = strip.rotate(-18, resample=Image.BICUBIC, expand=True)
    # clip the strip to the rounded square
    mask = Image.new("L", (size, size), 0)
    ImageDraw.Draw(mask).rounded_rectangle([m, m, size - m, size - m], r, fill=255)
    layer = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    layer.paste(strip, ((size - strip.size[0]) // 2, (size - strip.size[1]) // 2), strip)
    layer.putalpha(Image.composite(layer.getchannel("A"), Image.new("L", (size, size), 0), mask))
    shadow = layer.getchannel("A").filter(ImageFilter.GaussianBlur(int(14 * s)))
    sh = Image.new("RGBA", (size, size), (0, 0, 0, 120))
    sh.putalpha(Image.composite(shadow.point(lambda v: v // 2), Image.new("L", (size, size), 0), mask))
    img = Image.alpha_composite(img, sh)
    img = Image.alpha_composite(img, layer)
    return img

if __name__ == "__main__":
    out = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).resolve().parents[2] / "assets" / "app-icon"
    for px in (512, 1024):
        icon(px).save(out / f"negcraft-{px}.png", optimize=True)
        print(out / f"negcraft-{px}.png")
