#!/usr/bin/env python3
"""Draws the Panidock icon from plain geometry: no fonts, stock images or icon sets.

    uvx --with pillow python assets/icon/generate.py

Writes next to this file: panidock.svg, panidock-1024.png, panidock-512.png, window-128.rgba (raw
128x128 RGBA for the window icon) and, on macOS, panidock.icns.
"""

import math
import os
import shutil
import subprocess
import tempfile
from xml.dom import minidom

from PIL import Image, ImageChops, ImageDraw, ImageFilter

HERE = os.path.dirname(os.path.abspath(__file__))
N = 1024  # canvas
S = 3  # supersampling
W = N * S

# --- geometry, in 1024 canvas units -------------------------------------------------------------
BODY = (100, 100, 924, 924)  # the rounded square, as macOS icons are laid out
BODY_R = 185
INDIGO = (0x5B, 0x3F, 0xD1)
TEAL = (0x0E, 0x9A, 0xA7)
GREEN = (0x34, 0xD1, 0x7A)
WHITE = (255, 255, 255)
CYAN = (0xBD, 0xEF, 0xF4)

DX, DY = -22, -36  # centres the whole mark in the body
STEM = (335 + DX, 262 + DY, 452 + DX, 792 + DY)  # rounded vertical stem
STEM_R = 58
BOWL_C = (556 + DX, 438 + DY)  # centre of the ring that forms the bowl
BOWL_OUT = 182
BOWL_IN = 72  # the counter, which holds the status dot
DOT_R = 52
DOCK = (303 + DX, 818 + DY, 650 + DX, 858 + DY)  # the "dock" under the stem
DOCK_R = 20
P_TOP = BOWL_C[1] - BOWL_OUT
P_BOTTOM = STEM[3]


def sc(v):
    return int(round(v * S))


def sbox(b):
    return tuple(sc(v) for v in b)


def blank():
    return Image.new("RGBA", (W, W), (0, 0, 0, 0))


def rrect_mask(box, r):
    m = Image.new("L", (W, W), 0)
    ImageDraw.Draw(m).rounded_rectangle(sbox(box), radius=sc(r), fill=255)
    return m


def circle_mask(c, r):
    m = Image.new("L", (W, W), 0)
    x, y = c
    ImageDraw.Draw(m).ellipse(sbox((x - r, y - r, x + r, y + r)), fill=255)
    return m


def solid(color, alpha=255):
    return Image.new("RGBA", (W, W), (*color, alpha))


def with_mask(color, mask, opacity=1.0):
    """A full-canvas layer of `color` visible only where `mask` is set."""
    layer = solid(color)
    layer.putalpha(mask.point(lambda v: int(v * opacity)))
    return layer


def shifted(mask, dx, dy):
    return ImageChops.offset(mask, sc(dx), sc(dy))


def blurred(mask, radius):
    return mask.filter(ImageFilter.GaussianBlur(sc(radius)))


def ramp(size, fn):
    """A small 'L' image whose value is fn(u, v) in 0..1, scaled up smoothly by the caller."""
    img = Image.new("L", (size, size))
    px = img.load()
    for y in range(size):
        for x in range(size):
            px[x, y] = max(0, min(255, int(255 * fn(x / (size - 1), y / (size - 1)))))
    return img


def place(small, box):
    """`small` stretched over `box` on a full-canvas 'L' image."""
    x0, y0, x1, y1 = sbox(box)
    out = Image.new("L", (W, W), 0)
    out.paste(small.resize((x1 - x0, y1 - y0), Image.BICUBIC), (x0, y0))
    return out


def two_color(c1, c2, t_mask):
    """c1 where `t_mask` is 0, c2 where it is 255."""
    return Image.composite(solid(c2), solid(c1), t_mask)


def render():
    canvas = blank()
    body = rrect_mask(BODY, BODY_R)

    # Soft shadow under the icon body.
    canvas = Image.alpha_composite(canvas, with_mask((0, 0, 0), blurred(shifted(body, 0, 24), 26), 0.40))

    # Diagonal indigo to teal.
    diag = place(ramp(256, lambda u, v: (u + v) / 2), BODY)
    grad = two_color(INDIGO, TEAL, diag)
    grad.putalpha(body)
    canvas = Image.alpha_composite(canvas, grad)

    # A soft highlight from the top left, and a thin light edge like the rim of glass.
    glow = place(ramp(256, lambda u, v: max(0.0, 1 - math.hypot(u - 0.25, v - 0.15) / 0.85) ** 1.7), BODY)
    glow = ImageChops.multiply(glow, body)
    canvas = Image.alpha_composite(canvas, with_mask(WHITE, glow, 0.34))
    rim = Image.new("L", (W, W), 0)
    ImageDraw.Draw(rim).rounded_rectangle(sbox(BODY), radius=sc(BODY_R), outline=255, width=sc(3))
    canvas = Image.alpha_composite(canvas, with_mask(WHITE, rim, 0.22))

    # The P: a stem and a ring, no font involved.
    stem = rrect_mask(STEM, STEM_R)
    ring = ImageChops.subtract(circle_mask(BOWL_C, BOWL_OUT), circle_mask(BOWL_C, BOWL_IN))
    p_mask = ImageChops.lighter(stem, ring)

    canvas = Image.alpha_composite(canvas, with_mask((10, 8, 50), blurred(shifted(p_mask, 0, 22), 18), 0.40))

    # The status dot sits in the counter, with a faint glow around it.
    canvas = Image.alpha_composite(canvas, with_mask(GREEN, blurred(circle_mask(BOWL_C, DOT_R + 26), 22), 0.80))
    canvas = Image.alpha_composite(canvas, with_mask(GREEN, circle_mask(BOWL_C, DOT_R)))
    gloss = circle_mask((BOWL_C[0] - 16, BOWL_C[1] - 18), 15)
    canvas = Image.alpha_composite(canvas, with_mask(WHITE, blurred(gloss, 6), 0.45))

    # White to pale cyan, with a lighter top half so it reads as glass.
    box = (0, P_TOP, N, P_BOTTOM)
    fade = place(ramp(256, lambda u, v: v), box)
    p_fill = two_color(WHITE, CYAN, fade)
    p_fill.putalpha(p_mask)
    canvas = Image.alpha_composite(canvas, p_fill)
    sheen = place(ramp(256, lambda u, v: max(0.0, 1 - v / 0.55) ** 1.4), box)
    canvas = Image.alpha_composite(canvas, with_mask(WHITE, ImageChops.multiply(sheen, p_mask), 0.55))

    # The dock.
    canvas = Image.alpha_composite(canvas, with_mask(WHITE, rrect_mask(DOCK, DOCK_R), 0.58))
    return canvas


def downscale(img, size):
    # Premultiplied, so transparent pixels cannot bleed dark fringes into the edges.
    return img.convert("RGBa").resize((size, size), Image.LANCZOS).convert("RGBA")


# --- the same geometry as an SVG -----------------------------------------------------------------
def svg():
    cx, cy = BOWL_C
    x0, y0, x1, y1 = STEM
    d0, d1, d2, d3 = DOCK
    hx = BODY[0] + 0.25 * (BODY[2] - BODY[0])
    hy = BODY[1] + 0.15 * (BODY[3] - BODY[1])

    def hex_(c):
        return "#%02X%02X%02X" % c

    def circle_path(r):
        return f"M{cx - r},{cy}a{r},{r} 0 1,0 {2 * r},0a{r},{r} 0 1,0 {-2 * r},0Z"

    stem = f'<rect x="{x0}" y="{y0}" width="{x1 - x0}" height="{y1 - y0}" rx="{STEM_R}"/>'
    ring = f'd="{circle_path(BOWL_OUT)}{circle_path(BOWL_IN)}"'
    p_shapes = f'{stem}<path fill-rule="evenodd" {ring}/>'
    p_clip = f'{stem}<path clip-rule="evenodd" {ring}/>'  # a clip path takes clip-rule, not fill-rule
    return f"""<svg xmlns="http://www.w3.org/2000/svg" width="{N}" height="{N}" viewBox="0 0 {N} {N}">
  <title>Panidock</title>
  <defs>
    <linearGradient id="body" x1="{BODY[0]}" y1="{BODY[1]}" x2="{BODY[2]}" y2="{BODY[3]}" gradientUnits="userSpaceOnUse">
      <stop offset="0" stop-color="{hex_(INDIGO)}"/>
      <stop offset="1" stop-color="{hex_(TEAL)}"/>
    </linearGradient>
    <radialGradient id="light" cx="{hx:.0f}" cy="{hy:.0f}" r="{0.85 * (BODY[2] - BODY[0]):.0f}" gradientUnits="userSpaceOnUse">
      <stop offset="0" stop-color="#FFFFFF" stop-opacity="0.34"/>
      <stop offset="1" stop-color="#FFFFFF" stop-opacity="0"/>
    </radialGradient>
    <linearGradient id="glass" x1="0" y1="{P_TOP}" x2="0" y2="{P_BOTTOM}" gradientUnits="userSpaceOnUse">
      <stop offset="0" stop-color="#FFFFFF"/>
      <stop offset="1" stop-color="{hex_(CYAN)}"/>
    </linearGradient>
    <linearGradient id="sheen" x1="0" y1="{P_TOP}" x2="0" y2="{P_BOTTOM}" gradientUnits="userSpaceOnUse">
      <stop offset="0" stop-color="#FFFFFF" stop-opacity="0.55"/>
      <stop offset="0.55" stop-color="#FFFFFF" stop-opacity="0"/>
    </linearGradient>
    <filter id="soft-body" x="-20%" y="-20%" width="140%" height="140%"><feGaussianBlur stdDeviation="26"/></filter>
    <filter id="soft-p" x="-30%" y="-30%" width="160%" height="160%"><feGaussianBlur stdDeviation="18"/></filter>
    <filter id="soft-dot" x="-100%" y="-100%" width="300%" height="300%"><feGaussianBlur stdDeviation="22"/></filter>
    <filter id="soft-gloss" x="-100%" y="-100%" width="300%" height="300%"><feGaussianBlur stdDeviation="4"/></filter>
    <clipPath id="p-shape">{p_clip}</clipPath>
  </defs>
  <rect x="{BODY[0]}" y="{BODY[1] + 24}" width="{BODY[2] - BODY[0]}" height="{BODY[3] - BODY[1]}" rx="{BODY_R}" fill="#000" opacity="0.40" filter="url(#soft-body)"/>
  <rect x="{BODY[0]}" y="{BODY[1]}" width="{BODY[2] - BODY[0]}" height="{BODY[3] - BODY[1]}" rx="{BODY_R}" fill="url(#body)"/>
  <rect x="{BODY[0]}" y="{BODY[1]}" width="{BODY[2] - BODY[0]}" height="{BODY[3] - BODY[1]}" rx="{BODY_R}" fill="url(#light)"/>
  <rect x="{BODY[0] + 1.5}" y="{BODY[1] + 1.5}" width="{BODY[2] - BODY[0] - 3}" height="{BODY[3] - BODY[1] - 3}" rx="{BODY_R - 1.5}" fill="none" stroke="#FFFFFF" stroke-opacity="0.22" stroke-width="3"/>
  <g transform="translate(0 22)" fill="#0A0832" opacity="0.40" filter="url(#soft-p)">{p_shapes}</g>
  <circle cx="{cx}" cy="{cy}" r="{DOT_R + 26}" fill="{hex_(GREEN)}" opacity="0.80" filter="url(#soft-dot)"/>
  <circle cx="{cx}" cy="{cy}" r="{DOT_R}" fill="{hex_(GREEN)}"/>
  <circle cx="{cx - 16}" cy="{cy - 18}" r="15" fill="#FFFFFF" opacity="0.45" filter="url(#soft-gloss)"/>
  <g fill="url(#glass)">{p_shapes}</g>
  <rect x="{x0}" y="{P_TOP}" width="{N}" height="{P_BOTTOM - P_TOP}" fill="url(#sheen)" clip-path="url(#p-shape)"/>
  <rect x="{d0}" y="{d1}" width="{d2 - d0}" height="{d3 - d1}" rx="{DOCK_R}" fill="#FFFFFF" opacity="0.58"/>
</svg>
"""


def main():
    big = render()
    out = lambda name: os.path.join(HERE, name)

    full = downscale(big, N)
    full.save(out("panidock-1024.png"))
    downscale(big, 512).save(out("panidock-512.png"))
    with open(out("window-128.rgba"), "wb") as f:
        f.write(downscale(big, 128).tobytes())

    text = svg()
    minidom.parseString(text)  # must be well-formed
    with open(out("panidock.svg"), "w") as f:
        f.write(text)

    if shutil.which("iconutil"):
        with tempfile.TemporaryDirectory() as tmp:
            iconset = os.path.join(tmp, "panidock.iconset")
            os.mkdir(iconset)
            for base in (16, 32, 128, 256, 512):
                downscale(big, base).save(os.path.join(iconset, f"icon_{base}x{base}.png"))
                downscale(big, base * 2).save(os.path.join(iconset, f"icon_{base}x{base}@2x.png"))
            subprocess.run(["iconutil", "-c", "icns", iconset, "-o", out("panidock.icns")], check=True)
    for name in ("panidock.svg", "panidock-1024.png", "panidock-512.png", "window-128.rgba", "panidock.icns"):
        if os.path.exists(out(name)):
            print(f"{name}: {os.path.getsize(out(name))} bytes")


if __name__ == "__main__":
    main()
