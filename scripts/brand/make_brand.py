"""Generates the visual identity of SnapCue: Subtitle Studio.

Usage:  python scripts/brand/make_brand.py

Outputs:
  docs/brand/            mark and logotypes (SVG + PNG), banner, installer images
  crates/searsub/assets/ window icon (PNG 256) and executable icon (ICO)

The mark is geometric (100 × 100 grid):
  · four viewfinder corners  = «Snap» (captures the frame)
  · 4-point flash + playhead  = «Cue» and the AI that marks the subtitle input
  · two subtitle bars under the playhead
Colors: Cue Mint #3DDC97 → Snap Blue #4EA1F5 on Ink #0B0E13.
The application animation (`crates/searsub/src/brand.rs`) uses the same geometry.
"""
import math
import os
import sys

from PIL import Image, ImageChops, ImageDraw, ImageFilter, ImageFont

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
BRAND = os.path.join(ROOT, "docs", "brand")
ASSETS = os.path.join(ROOT, "crates", "searsub", "assets")
os.makedirs(BRAND, exist_ok=True)
os.makedirs(os.path.join(BRAND, "installer"), exist_ok=True)
os.makedirs(ASSETS, exist_ok=True)

MINT = (61, 220, 151)
BLUE = (78, 161, 245)
INK = (11, 14, 19)
SLATE = (21, 26, 34)
MIST = (231, 235, 242)
WEAK = (154, 163, 178)
FONT_BOLD = r"C:\Windows\Fonts\segoeuib.ttf"
FONT_SEMI = r"C:\Windows\Fonts\seguisb.ttf"
FONT_REG = r"C:\Windows\Fonts\segoeui.ttf"


def lerp(a, b, t):
    return tuple(int(round(a[i] + (b[i] - a[i]) * t)) for i in range(len(a)))


def gradient(size, c0, c1, diagonal=True):
    """Linear gradient c0 → c1 (diagonal from the upper-left corner, or vertical)."""
    w, h = size
    img = Image.new("RGBA", size)
    px = img.load()
    for y in range(h):
        for x in range(w):
            t = ((x / max(w - 1, 1)) + (y / max(h - 1, 1))) / 2 if diagonal else y / max(h - 1, 1)
            px[x, y] = lerp(c0, c1, t) + (255,)
    return img


def mask_layer(size):
    return Image.new("L", size, 0)


def star_points(cx, cy, outer, inner):
    pts = []
    for i in range(8):
        angle = -math.pi / 2 + i * math.pi / 4
        radius = outer if i % 2 == 0 else inner
        pts.append((cx + radius * math.cos(angle), cy + radius * math.sin(angle)))
    return pts


def draw_mark(size=1024, tile=True, bold=1.0, glow=True):
    """Full mark. `tile=False` keeps only the glyph (for dark backgrounds that already exist)."""
    ss = 4
    n = size * ss
    s = n / 100.0
    canvas = Image.new("RGBA", (n, n), (0, 0, 0, 0))

    if tile:
        body = gradient((n, n), (18, 28, 38), (9, 13, 19), diagonal=False)
        m = mask_layer((n, n))
        ImageDraw.Draw(m).rounded_rectangle((4 * s, 4 * s, 96 * s, 96 * s), radius=24 * s, fill=255)
        canvas.paste(body, (0, 0), m)
        # Thin border with the mark's gradient.
        ring = mask_layer((n, n))
        d = ImageDraw.Draw(ring)
        d.rounded_rectangle((4 * s, 4 * s, 96 * s, 96 * s), radius=24 * s, outline=255, width=int(1.6 * s))
        ring_grad = gradient((n, n), MINT, BLUE)
        ring = ring.point(lambda v: int(v * 0.55))
        canvas.paste(ring_grad, (0, 0), ring)

    if glow:
        halo = Image.new("RGBA", (n, n), (0, 0, 0, 0))
        hd = ImageDraw.Draw(halo)
        hd.ellipse((50 * s - 22 * s, 38 * s - 22 * s, 50 * s + 22 * s, 38 * s + 22 * s), fill=MINT + (110,))
        halo = halo.filter(ImageFilter.GaussianBlur(9 * s))
        canvas = Image.alpha_composite(canvas, halo)

    w = 6.0 * bold
    # Viewfinder corners («Snap»).
    brackets = mask_layer((n, n))
    bd = ImageDraw.Draw(brackets)
    arm = 15.0
    lo, hi = 24.0, 76.0
    for (cx, cy, dx, dy) in ((lo, lo, 1, 1), (hi, lo, -1, 1), (lo, hi, 1, -1), (hi, hi, -1, -1)):
        pts = [((cx + dx * arm) * s, cy * s), (cx * s, cy * s), (cx * s, (cy + dy * arm) * s)]
        bd.line(pts, fill=255, width=int(w * s), joint="curve")
        for (px_, py_) in (pts[0], pts[2]):
            r = w * s / 2
            bd.ellipse((px_ - r, py_ - r, px_ + r, py_ + r), fill=255)
    canvas.paste(gradient((n, n), MINT, BLUE), (0, 0), brackets)

    # Playhead and subtitle bars («Cue»).
    body = mask_layer((n, n))
    bd = ImageDraw.Draw(body)
    lw = 3.6 * bold
    bd.line([(50 * s, 44 * s), (50 * s, 58 * s)], fill=255, width=int(lw * s))
    r = lw * s / 2
    bd.ellipse((50 * s - r, 44 * s - r, 50 * s + r, 44 * s + r), fill=255)
    bd.rounded_rectangle((31 * s, 59.5 * s, 69 * s, (59.5 + 5.2 * bold) * s), radius=2.6 * s, fill=255)
    canvas.paste(Image.new("RGBA", (n, n), MIST + (255,)), (0, 0), body)
    bar2 = mask_layer((n, n))
    ImageDraw.Draw(bar2).rounded_rectangle((40 * s, 69 * s, 60 * s, (69 + 5.2 * bold) * s), radius=2.6 * s, fill=255)
    canvas.paste(gradient((n, n), MINT, (130, 240, 190)), (0, 0), bar2)

    # AI flash.
    spark = mask_layer((n, n))
    ImageDraw.Draw(spark).polygon(star_points(50 * s, 35.5 * s, 11.5 * s * bold ** 0.5, 3.2 * s), fill=255)
    canvas.paste(gradient((n, n), (170, 255, 215), (255, 255, 255), diagonal=False), (0, 0), spark)

    return canvas.resize((size, size), Image.LANCZOS)


def font(path, px):
    return ImageFont.truetype(path, px)


def lockup(height=320, dark=True, tagline=True):
    """Horizontal logo: mark + «SnapCue» + «SUBTITLE STUDIO» (same baseline)."""
    mark = draw_mark(height, tile=True)
    text_px = int(height * 0.42)
    f = font(FONT_BOLD, text_px)
    snap_color = MIST if dark else INK
    gap = int(height * 0.16)
    w_snap = int(f.getlength("Snap"))
    w_cue = int(f.getlength("Cue"))
    total_w = height + gap + w_snap + w_cue + int(height * 0.06)
    img = Image.new("RGBA", (total_w, height), (0, 0, 0, 0))
    img.paste(mark, (0, 0), mark)
    base = int(height * (0.55 if tagline else 0.64))
    x0 = height + gap
    d = ImageDraw.Draw(img)
    d.text((x0, base), "Snap", font=f, fill=snap_color + (255,), anchor="ls")
    mask = Image.new("L", img.size, 0)
    ImageDraw.Draw(mask).text((x0 + w_snap, base), "Cue", font=f, fill=255, anchor="ls")
    grad = Image.new("RGBA", img.size)
    gp = grad.load()
    for x in range(img.size[0]):
        c = lerp(MINT, BLUE, min(max((x - x0 - w_snap) / max(w_cue, 1), 0), 1)) + (255,)
        for y in range(img.size[1]):
            gp[x, y] = c
    img.paste(grad, (0, 0), mask)
    if tagline:
        small = font(FONT_SEMI, int(height * 0.105))
        x = x0 + 4
        y = int(height * 0.76)
        for ch in "SUBTITLE STUDIO":
            d.text((x, y), ch, font=small, fill=WEAK + (255,), anchor="ls")
            x += small.getlength(ch) + height * 0.03
    return img


def save_ico(path, base):
    sizes = [16, 24, 32, 48, 64, 128, 256]
    frames = []
    for sz in sizes:
        bold = 1.45 if sz <= 24 else 1.28 if sz <= 48 else 1.0
        frames.append(draw_mark(sz, tile=True, bold=bold, glow=sz > 40))
    frames[-1].save(path, format="ICO", sizes=[(s, s) for s in sizes], append_images=frames[:-1])


def banner_image(w, h, scale=1):
    img = gradient((w, h), (14, 22, 31), (9, 13, 19)).convert("RGB")
    d = ImageDraw.Draw(img)
    # Faint «frames» grid.
    for x in range(0, w, 24 * scale):
        d.line([(x, 0), (x, h)], fill=(20, 29, 40), width=1)
    return img


def make_installer_images():
    # WiX banner (493 × 58): title on the left, mark on the right.
    w, h = 493, 58
    img = banner_image(w, h)
    mark = draw_mark(46, tile=True, bold=1.2, glow=False)
    img.paste(mark, (w - 54, 6), mark)
    d = ImageDraw.Draw(img)
    d.rectangle((0, h - 2, w, h), fill=MINT)
    img.save(os.path.join(BRAND, "installer", "banner.bmp"))
    # Welcome panel (493 × 312): 164 px brand column, the rest white.
    w, h = 493, 312
    img = Image.new("RGB", (w, h), (255, 255, 255))
    panel = banner_image(164, h)
    img.paste(panel, (0, 0))
    mark = draw_mark(112, tile=True)
    img.paste(mark, (26, 52), mark)
    d = ImageDraw.Draw(img)
    f = font(FONT_BOLD, 25)
    d.text((82 - f.getlength("SnapCue") / 2, 176), "SnapCue", font=f, fill=MIST)
    f2 = font(FONT_SEMI, 11)
    label = "SUBTITLE STUDIO"
    x = 82 - (sum(f2.getlength(c) + 1.6 for c in label) - 1.6) / 2
    for ch in label:
        d.text((x, 212), ch, font=f2, fill=WEAK)
        x += f2.getlength(ch) + 1.6
    d.rectangle((163, 0, 164, h), fill=MINT)
    img.save(os.path.join(BRAND, "installer", "dialog.bmp"))


SVG_MARK_BODY = """  <defs>
    <linearGradient id="sc-bg" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#121c26"/><stop offset="1" stop-color="#090d13"/></linearGradient>
    <linearGradient id="sc-edge" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#3ddc97"/><stop offset="1" stop-color="#4ea1f5"/></linearGradient>
    <linearGradient id="sc-spark" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#aaffd7"/><stop offset="1" stop-color="#ffffff"/></linearGradient>
    <radialGradient id="sc-glow" cx="50%" cy="50%" r="50%"><stop offset="0" stop-color="#3ddc97" stop-opacity=".55"/><stop offset="1" stop-color="#3ddc97" stop-opacity="0"/></radialGradient>
  </defs>
  <rect x="4" y="4" width="92" height="92" rx="24" fill="url(#sc-bg)"/>
  <rect x="4.8" y="4.8" width="90.4" height="90.4" rx="23.2" fill="none" stroke="url(#sc-edge)" stroke-opacity=".55" stroke-width="1.6"/>
  <circle cx="50" cy="38" r="24" fill="url(#sc-glow)"/>
  <g fill="none" stroke="url(#sc-edge)" stroke-width="6" stroke-linecap="round" stroke-linejoin="round">
    <path d="M39 24H24V39"/><path d="M61 24H76V39"/><path d="M39 76H24V61"/><path d="M61 76H76V61"/>
  </g>
  <path d="M50 44V58" stroke="#e7ebf2" stroke-width="3.6" stroke-linecap="round"/>
  <rect x="31" y="59.5" width="38" height="5.2" rx="2.6" fill="#e7ebf2"/>
  <rect x="40" y="69" width="20" height="5.2" rx="2.6" fill="#3ddc97"/>
  <path d="M50 24 L52.26 33.24 L61.5 35.5 L52.26 37.76 L50 47 L47.74 37.76 L38.5 35.5 L47.74 33.24 Z" fill="url(#sc-spark)"/>
"""


def write_svgs():
    with open(os.path.join(BRAND, "snapcue-mark.svg"), "w", encoding="utf-8") as fh:
        fh.write('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100" width="512" height="512" role="img" aria-label="SnapCue">\n')
        fh.write(SVG_MARK_BODY)
        fh.write("</svg>\n")
    for name, snap_fill, tag_fill in (("snapcue-logo-dark.svg", "#e7ebf2", "#9aa3b2"), ("snapcue-logo-light.svg", "#0b0e13", "#5b6472")):
        with open(os.path.join(BRAND, name), "w", encoding="utf-8") as fh:
            fh.write('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 520 120" width="1040" height="240" role="img" aria-label="SnapCue: Subtitle Studio">\n')
            fh.write('  <g transform="scale(1.2)">\n')
            fh.write(SVG_MARK_BODY)
            fh.write("  </g>\n")
            fh.write('  <defs><linearGradient id="sc-word" x1="0" y1="0" x2="1" y2="0"><stop offset="0" stop-color="#3ddc97"/><stop offset="1" stop-color="#4ea1f5"/></linearGradient></defs>\n')
            fh.write(
                '  <text x="146" y="70" font-family="Inter, \'Segoe UI\', Helvetica, Arial, sans-serif" font-size="58" font-weight="700" fill="%s">Snap<tspan fill="url(#sc-word)">Cue</tspan></text>\n' % snap_fill
            )
            fh.write(
                '  <text x="149" y="97" font-family="Inter, \'Segoe UI\', Helvetica, Arial, sans-serif" font-size="14" font-weight="600" letter-spacing="4.2" fill="%s">SUBTITLE STUDIO</text>\n' % tag_fill
            )
            fh.write("</svg>\n")


def main():
    mark = draw_mark(1024)
    mark.save(os.path.join(BRAND, "snapcue-mark-1024.png"))
    for sz in (512, 256, 128, 64, 32):
        draw_mark(sz, bold=1.0 if sz > 48 else 1.3, glow=sz > 40).save(os.path.join(BRAND, f"snapcue-mark-{sz}.png"))
    glyph = draw_mark(512, tile=False)
    glyph.save(os.path.join(BRAND, "snapcue-glyph-512.png"))
    lockup(320, dark=True).save(os.path.join(BRAND, "snapcue-logo-dark.png"))
    lockup(320, dark=False).save(os.path.join(BRAND, "snapcue-logo-light.png"))
    draw_mark(256).save(os.path.join(ASSETS, "icon-256.png"))
    draw_mark(64, bold=1.3, glow=False).save(os.path.join(ASSETS, "icon-64.png"))
    save_ico(os.path.join(ASSETS, "snapcue.ico"), mark)
    save_ico(os.path.join(BRAND, "snapcue.ico"), mark)
    make_installer_images()
    write_svgs()
    # Presentation banner (README / social).
    w, h = 1280, 640
    img = banner_image(w, h, scale=2).convert("RGBA")
    big = lockup(260, dark=True)
    img.paste(big, ((w - big.width) // 2, (h - big.height) // 2 - 20), big)
    d = ImageDraw.Draw(img)
    f = font(FONT_REG, 28)
    msg = "Edit, sync and style subtitles with frame-accurate precision."
    d.text(((w - f.getlength(msg)) / 2, h - 150), msg, font=f, fill=WEAK)
    img.convert("RGB").save(os.path.join(BRAND, "snapcue-banner.png"))
    print("ok")


if __name__ == "__main__":
    sys.exit(main())
