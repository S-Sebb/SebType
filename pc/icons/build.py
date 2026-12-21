#!/usr/bin/env python3
"""Writes SebType's tray icons ("Picnic Sticker Keycap", #63 / #863): pc/icons/<size>/<state>.png,
pc/icons/scalable/<state>.svg, and core/include/sebtype/keycap.h.

The 48 px vector drawing (sticker_svg(), written as "scalable") is the design: SebType's cute Set E
Picnic sticker keycap — a cream die-cut vinyl border, warm cocoa outline (#5B331C), tapered 3D pastel
keycap skirt, raised warm-cream face with biscuit lip, rosy kawaii blush cheeks, specular shine, and
warm espresso-cocoa glyph (Noto Sans CJK Black for 中 あ ア, from NotoSansCJK-VF.ttc; Nunito ExtraBold
for EN a A, android/app/src/main/res/font; both OFL).

Each tray size (16 to 66 px, SIZES) is drawn directly at its own pixel size, never scaled from another:
- 16 px and 20 px are 100 % hard-edge whole-pixel Picnic keycaps (zero anti-alias blur): tapered 1 px
  warm cocoa outline, vibrant 3D colored skirt and side walls, softly language-tinted pastel-cream face
  (with rosy blush cheeks and biscuit lip at 20 px; blush omitted at 16 px), hand-crafted pixel-exact
  dark cocoa glyphs, and crisp rounded pixel-exact status badges for -wait/-off.
- 22 px and 24 px are full-bleed grid-fitted Picnic keycaps (no outer sticker border or drop shadow, so
  the keycap and glyph stay spacious and sharp on 100 % Linux and 150 % Windows taskbars) with warm cocoa
  outer/face outlines, tapered 3D skirt, biscuit lip, soft rosy blush cheeks, and crisp glyphs (hand-tuned
  pixel bitmap for tiny あ so its counters never muddy).
- 28 to 66 px draw the full Set E Picnic sticker keycap with cream sticker border, subtle shadow, glossy
  highlight, lower-left skirt glint, kawaii blush (soft cheeks at 28 px, slanted // dashes from 32 px),
  and grid-fitted font outlines (stems, bars and extremes on whole pixels, 中 and A mirror-exact, every
  glyph centred in the face to the pixel).

check() fails the build on any drawing that doesn't match build.py, isn't symmetric, blurs 16/20 px edges,
puts straight key edges off the pixel grid, misaligns glyphs, or strays from the scalable vector drawing.
Needs fontTools, Pillow, pycairo, CairoSVG and numpy. Set SEBTYPE_NOTO_CJK to override the default Fedora
NotoSansCJK-VF.ttc path.
"""

import io
import os
import re
import sys
from functools import cache
from math import pi
from pathlib import Path

import cairo
import cairosvg
import numpy as np
from fontTools.pens.boundsPen import BoundsPen
from fontTools.pens.cairoPen import CairoPen
from fontTools.pens.recordingPen import RecordingPen
from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.transformPen import TransformPen
from fontTools.subset import Options, Subsetter
from fontTools.ttLib import TTCollection, TTFont
from fontTools.varLib.instancer import instantiateVariableFont
from PIL import Image, ImageFilter

HERE = Path(__file__).resolve().parent
NOTO_CJK = os.environ.get(
    "SEBTYPE_NOTO_CJK",
    "/usr/share/fonts/google-noto-sans-cjk-vf-fonts/NotoSansCJK-VF.ttc",
)
NUNITO = HERE.parents[1] / "android/app/src/main/res/font/sebtype_nunito_extrabold.ttf"


def cjk(index, chars):
    f = TTCollection(NOTO_CJK).fonts[index]
    s = Subsetter(Options())
    s.populate(text=chars)
    s.subset(f)
    return instantiateVariableFont(f, {"wght": 900})


FONTS = {
    "sc": cjk(2, "中"),
    "jp": cjk(0, "あア"),
    "lat": TTFont(NUNITO),
}


def draw(font, text, pen):
    gs, cmap = font.getGlyphSet(), font.getBestCmap()
    x = 0
    for ch in text:
        n = cmap[ord(ch)]
        gs[n].draw(TransformPen(pen, (1, 0, 0, -1, x, 0)))
        x += gs[n].width - (60 if len(text) > 1 else 0)  # tighten "EN" a little


def glyph(font, text):
    pen, bp = SVGPathPen(font.getGlyphSet()), BoundsPen(font.getGlyphSet())
    draw(font, text, pen)
    draw(font, text, bp)
    return pen.getCommands(), bp.bounds


def fit(g, box, h):
    """The scale and offset that make a glyph's ink h px tall (or narrower to fit the box), centred in box."""
    _, (xmin, ymin, xmax, ymax) = g
    s = min(h / (ymax - ymin), (box[2] - box[0]) / (xmax - xmin))
    tx = (box[0] + box[2]) / 2 - (xmax + xmin) * s / 2
    ty = (box[1] + box[3]) / 2 - (ymax + ymin) * s / 2
    return s, tx, ty


def place(g, box, h, stroke_px):
    """Glyph ink h px tall (or narrower to fit the box), centred in box, with a round stroke of stroke_px."""
    s, tx, ty = fit(g, box, h)
    if stroke_px > 0:
        return (
            f'<path transform="matrix({s:.5f} 0 0 {s:.5f} {tx:.3f} {ty:.3f})" '
            f'stroke-width="{stroke_px / s:.2f}" d="{g[0]}"/>'
        )
    return f'<path transform="matrix({s:.5f} 0 0 {s:.5f} {tx:.3f} {ty:.3f})" stroke="none" d="{g[0]}"/>'


# Picnic Sticker Keycap ("Set E") palette: warm cocoa outline & ink, creamy keycap face, rosy blush,
# and vibrant pastel Picnic 3D keycap skirt (top, bottom). The skirt's bottom colour also feeds the
# switch popup's pill border (core/include/sebtype/keycap.h).
INK = "#4A2F22"
GREY_INK = "#6E625C"
OUTLINE = "#5B331C"
STICKER = "#FFF8E8"
LIP = "#F2DCC4"
BLUSH = "#F2899E"
FACE_TOP = "#FFFCF5"
FACE_BOT = "#FFF1E2"

# At 16/20 px, softly tint the cream face toward each language's hue so EN / ZH / JA / grey read
# instantly at a glance (including zh-a vs ja-a) while keeping >10:1 contrast with dark cocoa ink.
FACE_SMALL = {
    "en": "#EDE6FF",
    "zh": "#FFE7EE",
    "ja": "#FFEFCC",
    "grey": "#ECE8E4",
}

BASE = {
    "en": ("#B397EC", "#8C6FD4"),
    "zh": ("#F694AB", "#DF6B88"),
    "ja": ("#FABD3E", "#EC9322"),
    "grey": ("#CFC7C1", "#A99F99"),  # a language that isn't ready (#275)
}
BADGE = {"wait": "#C2506A", "off": "#B03030"}

STATES = {  # state: language, (font, text)
    "en": ("en", ("lat", "EN")),  # US layout
    "zh": ("zh", ("sc", "中")),
    "zh-a": ("zh", ("lat", "a")),  # Chinese, English mode
    "zh-caps": ("zh", ("lat", "A")),  # ... with Caps Lock
    "hira": ("ja", ("jp", "あ")),
    "kata": ("ja", ("jp", "ア")),
    "ja-a": ("ja", ("lat", "a")),  # Japanese, English mode
    "ja-caps": ("ja", ("lat", "A")),  # ... with Caps Lock
    # Not ready (#275): the key in grey with a badge, "…" while preparing, "!" while unavailable.
    "zh-wait": ("grey", ("sc", "中")),
    "zh-off": ("grey", ("sc", "中")),
    "hira-wait": ("grey", ("jp", "あ")),
    "hira-off": ("grey", ("jp", "あ")),
}
SYMMETRIC = {"中", "A"}  # drawn as their own mirror images
GLYPHS = {g: glyph(FONTS[g[0]], g[1]) for _, g in STATES.values()}

# Glyph ink height as a share of the cream face's inner height.
HEIGHT = {"中": 0.78, "あ": 0.76, "ア": 0.76, "EN": 0.62, "A": 0.64, "a": 0.58}

# Windows' small icon at 100 % to 400 % (16 to 64 by 4, 48 and 56) and a 22 px Linux tray at 100 % to 300 %
# (22, 28, 33, 39, 44, 55, 66), so neither scales one (#441).
SIZES = (16, 20, 22, 24, 28, 32, 33, 36, 39, 40, 44, 48, 55, 56, 64, 66)
PIXEL_EXACT_SIZES = (16, 20)


def params(S):
    """Vector keycap proportions: (sticker_border, shadow, outline, base_side, flare, face_inset, lip)."""
    return tuple(S * f for f in (0.044, 0.024, 0.034, 0.185, 0.050, 0.024, 0.034))


def grid(S):
    """Whole-pixel keycap parts for S >= 22 px. At 22/24 px, omit outer sticker border and shadow so the
    keycap fills the tray slot cleanly and leaves plenty of room for sharp glyphs."""
    if S == 22:
        return (0, 0, 1, 5, 1, 1, 1)
    if S == 24:
        return (0, 0, 1, 5, 2, 1, 1)
    return tuple(max(1, round(v)) for v in params(S))


def layout(S):
    """Inner cream face rectangle (x0, x1, y0, y1) inside S px (exclusive bounds, excluding bottom lip)."""
    if S == 16:
        return 2, 14, 1, 11
    if S == 20:
        return 3, 17, 1, 13
    sb, sh, bw, side, t, fi, lip = grid(S)
    k0, ky1 = sb + bw, S - sh - sb - bw
    return k0 + t + fi, S - k0 - t - fi, k0, ky1 - side - lip


def trap(x0, y0, x1, y1, t, r):
    """Rounded trapezoid: top edge inset by t on each side (the key flares toward its base)."""
    h = max(y1 - y0, 1)
    return (
        f"M{x0 + t + r:.2f} {y0:.2f} H{x1 - t - r:.2f} "
        f"Q{x1 - t:.2f} {y0:.2f} {x1 - t + t * r / h:.2f} {y0 + r:.2f} "
        f"L{x1:.2f} {y1 - r:.2f} Q{x1:.2f} {y1:.2f} {x1 - r:.2f} {y1:.2f} "
        f"H{x0 + r:.2f} Q{x0:.2f} {y1:.2f} {x0:.2f} {y1 - r:.2f} "
        f"L{x0 + t - t * r / h:.2f} {y0 + r:.2f} Q{x0 + t:.2f} {y0:.2f} {x0 + t + r:.2f} {y0:.2f} Z"
    )


def badge_svg(S, kind):
    """Round status badge over the key's lower right corner with a cream sticker rim: three dots or '!'."""
    r = max(S * 0.25, 4.5)
    rim = max(1.0, round(S / 24)) if S < 48 else S * 0.042
    cx, cy = S - r - 0.2, S - r - 0.2
    inner = r - rim
    o = [
        f'<circle cx="{cx:.2f}" cy="{cy:.2f}" r="{r:.2f}" fill="{STICKER}"/>',
        f'<circle cx="{cx:.2f}" cy="{cy:.2f}" r="{inner:.2f}" fill="{BADGE[kind]}"/>',
    ]
    if kind == "wait":
        d = inner * 0.50
        dot_r = max(inner * 0.17, 0.55)
        for dx in (-d, 0, d):
            o.append(
                f'<circle cx="{cx + dx:.2f}" cy="{cy:.2f}" r="{dot_r:.2f}" fill="#FFFFFF"/>'
            )
    else:
        w, h = inner * 0.36, inner * 1.40
        o.append(
            f'<rect x="{cx - w / 2:.2f}" y="{cy - h / 2:.2f}" width="{w:.2f}" height="{h * 0.62:.2f}" '
            f'rx="{w / 2:.2f}" fill="#FFFFFF"/>'
        )
        o.append(
            f'<circle cx="{cx:.2f}" cy="{cy + h / 2 - w / 2:.2f}" r="{w / 2:.2f}" fill="#FFFFFF"/>'
        )
    return "".join(o)


def sticker_svg(S, lang, g, state=""):
    """48 px vector Picnic Sticker Keycap (written to scalable/<state>.svg)."""
    sb, sh, bw, side, t, fi, lip = params(S)
    H = S - sh
    r = S * 0.24
    top, bot = BASE[lang]
    o = [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{S}" height="{S}" viewBox="0 0 {S} {S}"><defs>'
        f'<linearGradient id="s" x1="0" y1="0" x2="0" y2="1">'
        f'<stop offset="0" stop-color="{top}"/><stop offset="1" stop-color="{bot}"/></linearGradient>'
        f'<linearGradient id="f" x1="0" y1="0" x2="0" y2="1">'
        f'<stop offset="0" stop-color="{FACE_TOP}"/><stop offset="1" stop-color="{FACE_BOT}"/></linearGradient>'
        f'<filter id="b" x="-30%" y="-30%" width="160%" height="180%">'
        f'<feGaussianBlur stdDeviation="{max(0.5, S / 42):.2f}"/></filter></defs>'
    ]
    if sh:
        o.append(
            f'<path d="{trap(0.5, sh, S - 0.5, H + sh * 0.6, t, r + sb)}" '
            f'fill="{OUTLINE}" opacity="0.32" filter="url(#b)"/>'
        )
    o.append(f'<path d="{trap(0, 0, S, H, t, r + sb)}" fill="{STICKER}"/>')
    o.append(f'<path d="{trap(sb, sb, S - sb, H - sb, t, r)}" fill="{OUTLINE}"/>')
    k0, k1, ky0, ky1 = sb + bw, S - sb - bw, sb + bw, H - sb - bw
    o.append(f'<path d="{trap(k0, ky0, k1, ky1, t, max(r - bw, 0))}" fill="url(#s)"/>')
    o.append(
        f'<ellipse cx="{k0 + S * 0.10:.2f}" cy="{ky1 - side * 0.45:.2f}" '
        f'rx="{S * 0.035:.2f}" ry="{S * 0.06:.2f}" fill="#FFFFFF" opacity="0.45"/>'
    )
    fx0, fx1, fy0, fy1 = k0 + t + fi, k1 - t - fi, ky0, ky1 - side
    rf = max(r - bw - fi, 0) * 0.9
    o.append(
        f'<rect x="{fx0 - bw:.2f}" y="{fy0:.2f}" width="{fx1 - fx0 + 2 * bw:.2f}" '
        f'height="{fy1 - fy0 + bw:.2f}" rx="{rf + bw:.2f}" fill="{OUTLINE}"/>'
    )
    o.append(
        f'<rect x="{fx0:.2f}" y="{fy0:.2f}" width="{fx1 - fx0:.2f}" '
        f'height="{fy1 - fy0:.2f}" rx="{rf:.2f}" fill="{LIP}"/>'
    )
    o.append(
        f'<rect x="{fx0:.2f}" y="{fy0:.2f}" width="{fx1 - fx0:.2f}" '
        f'height="{fy1 - fy0 - lip:.2f}" rx="{rf:.2f}" fill="url(#f)"/>'
    )
    fy1 -= lip
    fw, fh = fx1 - fx0, fy1 - fy0
    cx, cy = fx0 + fw * 0.13, fy0 + fh * 0.19
    o.append(
        f'<ellipse cx="{cx:.2f}" cy="{cy:.2f}" rx="{S * 0.048:.2f}" ry="{S * 0.028:.2f}" '
        f'fill="#FFFFFF" transform="rotate(-38 {cx:.2f} {cy:.2f})"/>'
    )
    blush = lang != "grey"
    margin = fw * (0.18 if blush and g[1] == "EN" else 0.16 if blush else 0.08)
    if blush:
        sw = S * 0.040
        ln = S * 0.042
        by = fy0 + fh * 0.72
        for side_x in (fx0 + fw * 0.082, fx1 - fw * 0.082):
            for dx in (-S * 0.026, S * 0.026):
                x = side_x + dx
                o.append(
                    f'<line x1="{x - ln * 0.35:.2f}" y1="{by + ln * 0.5:.2f}" '
                    f'x2="{x + ln * 0.35:.2f}" y2="{by - ln * 0.5:.2f}" '
                    f'stroke="{BLUSH}" stroke-width="{sw:.2f}" stroke-linecap="round"/>'
                )
    box = (fx0 + margin, fy0 + fh * 0.04, fx1 - margin, fy1 - fh * 0.05)
    gh = fh * HEIGHT[g[1]]
    ink = GREY_INK if lang == "grey" else INK
    o.append(
        f'<g fill="{ink}" stroke="{ink}" stroke-linejoin="round" stroke-linecap="round">'
        f"{place(GLYPHS[g], box, gh, S * 0.018)}</g>"
    )
    kind = state.rpartition("-")[2]
    if kind in BADGE:
        o.append(badge_svg(S, kind))
    o.append("</svg>\n")
    return "".join(o)


def rgb(c, alpha=1.0):
    return tuple(int(c[i : i + 2], 16) / 255 for i in (1, 3, 5)) + (alpha,)


def rgb255(c):
    return tuple(int(c[i : i + 2], 16) for i in (1, 3, 5))


def key_path(cr, x0, y0, x1, y1, t, r):
    """trap()'s rounded-trapezoid shape as a Cairo path."""
    h = max(y1 - y0, 1)

    def quad(c, e):
        p = cr.get_current_point()
        cr.curve_to(
            p[0] + 2 / 3 * (c[0] - p[0]),
            p[1] + 2 / 3 * (c[1] - p[1]),
            e[0] + 2 / 3 * (c[0] - e[0]),
            e[1] + 2 / 3 * (c[1] - e[1]),
            *e,
        )

    cr.new_path()
    cr.move_to(x0 + t + r, y0)
    cr.line_to(x1 - t - r, y0)
    quad((x1 - t, y0), (x1 - t + t * r / h, y0 + r))
    cr.line_to(x1, y1 - r)
    quad((x1, y1), (x1 - r, y1))
    cr.line_to(x0 + r, y1)
    quad((x0, y1), (x0, y1 - r))
    cr.line_to(x0 + t - t * r / h, y0 + r)
    quad((x0 + t, y0), (x0 + t + r, y0))
    cr.close_path()


def rounded(cr, x0, y0, x1, y1, r):
    """SVG's rect with rx = ry = r."""
    r = min(r, (x1 - x0) / 2, (y1 - y0) / 2)
    cr.new_path()
    for cx, cy, a in (
        (x1 - r, y0 + r, -pi / 2),
        (x1 - r, y1 - r, 0),
        (x0 + r, y1 - r, pi / 2),
        (x0 + r, y0 + r, pi),
    ):
        cr.arc(cx, cy, r, a, a + pi / 2)
    cr.close_path()


def gradient(y0, y1, top, bot):
    g = cairo.LinearGradient(0, y0, 0, y1)
    g.add_color_stop_rgb(0, *rgb(top)[:3])
    g.add_color_stop_rgb(1, *rgb(bot)[:3])
    return g


def fill(cr, source):
    cr.set_source_rgba(*source) if isinstance(source, tuple) else cr.set_source(source)
    cr.fill()


def image(surface):
    b = io.BytesIO()
    surface.write_to_png(b)
    return Image.open(io.BytesIO(b.getvalue())).convert("RGBA")


def ellipse(cr, cx, cy, rx, ry, angle=0):
    cr.save()
    cr.translate(cx, cy)
    cr.rotate(angle)
    cr.scale(rx, ry)
    cr.arc(0, 0, 1, 0, 2 * pi)
    cr.restore()


def outline(key):
    """The glyph's outline in font units, y down, as pen calls."""
    pen = RecordingPen()
    draw(FONTS[key[0]], key[1], pen)
    return pen.value


def replay(rec, cr, f=lambda p: p):
    """rec's outline as cairo's path, each point through f."""
    pen = CairoPen(None, cr)
    for op, pts in rec:
        getattr(pen, op)(*[f(p) for p in pts])


@cache
def edges(key):
    """The glyph's edges across each axis, as (position, ink side) in font units."""
    rec = outline(key)
    cr = cairo.Context(cairo.ImageSurface(cairo.FORMAT_A8, 1, 1))
    replay(rec, cr)
    found = ([], [])
    contour, prev = [], None
    for op, pts in rec + [("moveTo", [None])]:
        if op == "closePath" and contour:
            op, pts = "lineTo", [contour[0]]
            for a in (0, 1):
                end = pts[-1]
                if abs(end[a] - prev[a]) < 1 and abs(end[1 - a] - prev[1 - a]) > 20:
                    found[a].extend(
                        (end[a], end[1 - a] + (prev[1 - a] - end[1 - a]) * f)
                        for f in (0.2, 0.5, 0.8)
                    )
            op, pts = "closePath", ()
        if op in ("moveTo", "closePath", "endPath") and contour:
            for a in (0, 1):
                ends = (
                    min(contour, key=lambda p: p[a]),
                    max(contour, key=lambda p: p[a]),
                )
                found[a].extend((p[a], p[1 - a]) for p in ends)
            contour = []
        if op in ("lineTo", "qCurveTo", "curveTo") and prev:
            end = pts[-1]
            for a in (0, 1):
                if (
                    op == "lineTo"
                    and abs(end[a] - prev[a]) < 1
                    and abs(end[1 - a] - prev[1 - a]) > 20
                ):
                    found[a].extend(
                        (end[a], end[1 - a] + (prev[1 - a] - end[1 - a]) * f)
                        for f in (0.2, 0.5, 0.8)
                    )
        if pts and pts[-1] is not None:
            prev = pts[-1]
            contour.append(prev)
    out = []
    for a in (0, 1):
        sided = set()
        for pos, at in found[a]:
            point = lambda d: (pos + d, at) if a == 0 else (at, pos + d)
            if cr.in_fill(*point(-3)) and not cr.in_fill(*point(3)):
                sided.add((pos, 1))
            elif cr.in_fill(*point(3)) and not cr.in_fill(*point(-3)):
                sided.add((pos, -1))
        out.append(sorted(sided))
    return out


def fit_axis(edges_list, scale, offset, half, centre, mirror):
    """Piecewise-linear map from font to device position snapping stems and extremes to whole pixels."""
    marks = [(p * scale + offset, side) for p, side in edges_list]
    own = sorted(marks)
    if mirror:
        marks = [m for m in marks if m[0] < centre - 0.01]
        marks += [(2 * centre - d, -side) for d, side in marks]
    marks.sort()
    left = [m for m in marks if m[0] + m[1] * half <= centre] if mirror else marks
    knots, last = [], None
    for d, side in left:
        b = d + side * half
        if last and side == 1 and last[2] == -1:
            t = last[1] + max(1, round(b - last[0]))
        else:
            t = round(b)
        if last is not None and t <= last[1]:
            if b - last[0] < 0.5:
                continue
            t = last[1] + 1
        knots.append((d, t, side))
        last = (b, t, side)
    if mirror:
        if left and left[-1][1] == -1:
            i = own.index(left[-1])
            wd = (
                own[i + 1][0] + half - last[0]
                if i + 1 < len(own)
                else 2 * (centre - last[0])
            )
            w = max(1, round(wd))
            if (w - 2 * centre) % 2:
                w = w - 1 if w > 1 and wd - (w - 1) <= w + 1 - wd else w + 1
            knots[-1] = (knots[-1][0], centre - w / 2, -1)
            for i in range(len(knots) - 2, -1, -1):
                knots[i] = (
                    knots[i][0],
                    min(knots[i][1], knots[i + 1][1] - 1),
                    knots[i][2],
                )
        knots += [(2 * centre - d, 2 * centre - t, -side) for d, t, side in knots]
    elif knots:
        knots[-1] = (knots[-1][0], 2 * centre - knots[0][1], knots[-1][2])
    knots = sorted((d, t - side * half) for d, t, side in knots)
    ds, ts = [], []
    for d, t in knots:
        if not ds or (d > ds[-1] + 1e-6 and t > ts[-1] + 1e-6):
            ds.append(d)
            ts.append(t)
    return ds, ts


def warp(ds, ts, v):
    if v <= ds[0]:
        return v + ts[0] - ds[0]
    if v >= ds[-1]:
        return v + ts[-1] - ds[-1]
    return float(np.interp(v, ds, ts))


# 100 % hard-edge whole-pixel tapered Picnic keycap silhouettes for 16 px and 20 px:
# '.' = transparent, 'O' = warm cocoa outline, 'C' = pastel-cream face, 'L' = biscuit lip,
# 'S' = skirt top/side, 'B' = skirt bottom, 'K' = rosy blush cheek (20 px only; omitted at 16 px).
PIXEL_TEMPLATES = {
    16: (
        "..OOOOOOOOOOOO..",
        ".OCCCCCCCCCCCCO.",
        "OSCCCCCCCCCCCCSO",
        "OSCCCCCCCCCCCCSO",
        "OSCCCCCCCCCCCCSO",
        "OSCCCCCCCCCCCCSO",
        "OSCCCCCCCCCCCCSO",
        "OSCCCCCCCCCCCCSO",
        "OSCCCCCCCCCCCCSO",
        "OSCCCCCCCCCCCCSO",
        "OSCCCCCCCCCCCCSO",
        "OSSSSSSSSSSSSSSO",
        "OBBBBBBBBBBBBBBO",
        "OBBBBBBBBBBBBBBO",
        "OBBBBBBBBBBBBBBO",
        ".OOOOOOOOOOOOOO.",
    ),
    20: (
        "...OOOOOOOOOOOOOO...",
        "..OCCCCCCCCCCCCCCO..",
        ".OSCCCCCCCCCCCCCCSO.",
        ".OSCCCCCCCCCCCCCCSO.",
        "OSSCCCCCCCCCCCCCCSSO",
        "OSSCCCCCCCCCCCCCCSSO",
        "OSSCCCCCCCCCCCCCCSSO",
        "OSSCCCCCCCCCCCCCCSSO",
        "OSSCCCCCCCCCCCCCCSSO",
        "OSSCCCCCCCCCCCCCCSSO",
        "OSSCCCCCCCCCCCCCCSSO",
        "OSSCCCCCCCCCCCCCCSSO",
        "OSSKKCCCCCCCCCCKKSSO",
        "OSSLLLLLLLLLLLLLLSSO",
        "OSSSSSSSSSSSSSSSSSSO",
        "OBBBBBBBBBBBBBBBBBBO",
        "OBBBBBBBBBBBBBBBBBBO",
        "OBBBBBBBBBBBBBBBBBBO",
        "OBBBBBBBBBBBBBBBBBBO",
        ".OOOOOOOOOOOOOOOOOO.",
    ),
}

# Hand-crafted 100 % hard-edge pixel-exact cocoa glyphs for 16 px (inside 12x10 face)
# and 20 px (inside 14x12 face): (top_row, left_col, rows).
PIXEL_GLYPHS = {
    (16, "EN"): (
        2,
        4,
        (
            "###.#..#",
            "#...##.#",
            "#...##.#",
            "##..####",
            "#...#.##",
            "#...#.##",
            "###.#..#",
        ),
    ),
    (16, "中"): (
        2,
        3,
        (
            "....##....",
            "##########",
            "#...##...#",
            "#...##...#",
            "#...##...#",
            "##########",
            "....##....",
            "....##....",
            "....##....",
        ),
    ),
    (16, "あ"): (
        2,
        3,
        (
            "...##.....",
            ".########.",
            ".########.",
            "...##.....",
            "..#######.",
            ".##.#.#.##",
            "##..##..##",
            "##.##...##",
            ".##...###.",
        ),
    ),
    (16, "ア"): (
        2,
        3,
        (
            "##########",
            "##########",
            "....##.##.",
            "....####..",
            "....##....",
            "....##....",
            "...##.....",
            "..##......",
            ".##.......",
        ),
    ),
    (16, "a"): (
        2,
        4,
        (
            ".#####..",
            "##...##.",
            ".....##.",
            ".######.",
            "##...##.",
            "##...##.",
            "##..###.",
            ".####.##",
        ),
    ),
    (16, "A"): (
        2,
        3,
        (
            "....##....",
            "...####...",
            "..##..##..",
            "..##..##..",
            ".##....##.",
            ".########.",
            ".##....##.",
            "##......##",
        ),
    ),
    (20, "EN"): (
        3,
        4,
        (
            "#####.##..##",
            "#####.###.##",
            "##....###.##",
            "####..######",
            "##....##.###",
            "##....##.###",
            "#####.##..##",
            "#####.##..##",
        ),
    ),
    (20, "中"): (
        2,
        4,
        (
            ".....##.....",
            ".....##.....",
            "############",
            "############",
            "##...##...##",
            "##...##...##",
            "##...##...##",
            "############",
            "############",
            ".....##.....",
            ".....##.....",
        ),
    ),
    (20, "あ"): (
        2,
        4,
        (
            "....##......",
            ".##########.",
            ".##########.",
            "....##......",
            "..########..",
            ".##.##.###..",
            "##..##.#.##.",
            "##.###....##",
            "##.##.....##",
            ".####....##.",
            "..###..###..",
        ),
    ),
    (20, "ア"): (
        2,
        5,
        (
            "##########",
            "##########",
            "....##..##",
            "....##.##.",
            "....####..",
            "....##....",
            "....##....",
            "...##.....",
            "...##.....",
            "..##......",
            ".##.......",
        ),
    ),
    (20, "a"): (
        2,
        5,
        (
            "..######..",
            ".########.",
            "........##",
            "..########",
            ".##.....##",
            "##......##",
            "##......##",
            "##.....###",
            ".#########",
            "..#####.##",
        ),
    ),
    (20, "A"): (
        2,
        4,
        (
            ".....##.....",
            "....####....",
            "...######...",
            "...##..##...",
            "..##....##..",
            ".##########.",
            ".##########.",
            ".##......##.",
            "##........##",
            "##........##",
        ),
    ),
}

# Crisp hand-tuned pixel bitmaps for tiny あ at 22 px and 24 px so its loops stay bold and wide open.
CRISP_BITMAPS = {
    (22, "あ"): (
        "....##......",
        ".##########.",
        ".##########.",
        "....##......",
        "..########..",
        ".##.##.###..",
        "##..##.#.##.",
        "##.###....##",
        "##.##.....##",
        ".####....##.",
        "..###..###..",
    ),
    (24, "あ"): (
        ".....##.......",
        ".###########..",
        ".###########..",
        ".....##.......",
        "...########...",
        ".##..##..###..",
        "##..##..#..##.",
        "##..##.#....##",
        "##..###.....##",
        "##..##......##",
        ".##..##....##.",
        "..###....###..",
    ),
}

# Crisp whole-pixel corner status badges for 16 px and 20 px: (top_row, left_col, rows).
# 'R' = cream sticker rim, 'W' = pure white symbol, 'B' = badge colour, '_' = erase to transparent, '.' = keep underneath.
PIXEL_BADGES = {
    (16, "wait"): (
        9,
        7,
        (
            "..RRRRR..",
            ".RBBBBBR.",
            "RBBBBBBBR",
            "RBWBWBWBR",
            "RBBBBBBBR",
            ".RBBBBBR_",
            "..RRRRR__",
        ),
    ),
    (16, "off"): (
        8,
        9,
        (
            "..RRR..",
            ".RBBBR.",
            "RBBWBBR",
            "RBBWBBR",
            "RBBBBBR",
            "RBBWBBR",
            ".RBBBR_",
            "..RRR__",
        ),
    ),
    (20, "wait"): (
        11,
        11,
        (
            "..RRRRR..",
            ".RBBBBBR.",
            "RBBBBBBBR",
            "RBBBBBBBR",
            "RBWBWBWBR",
            "RBBBBBBBR",
            "RBBBBBBBR",
            ".RBBBBBR_",
            "..RRRRR__",
        ),
    ),
    (20, "off"): (
        11,
        10,
        (
            "..RRRRRR..",
            ".RBBBBBBR.",
            "RBBBWWBBBR",
            "RBBBWWBBBR",
            "RBBBWWBBBR",
            "RBBBBBBBBR",
            "RBBBWWBBBR",
            ".RBBBBBBR_",
            "..RRRRRR__",
        ),
    ),
}


def pixel_exact_layers(S, state):
    """100 % hard-edge whole-pixel Picnic Keycap for 16 px and 20 px."""
    lang, (_, text) = STATES[state]
    btop, bbot = BASE[lang]
    face_c = FACE_SMALL[lang]
    cmap = {
        ".": (0, 0, 0, 0),
        "O": (*rgb255(OUTLINE), 255),
        "C": (*rgb255(face_c), 255),
        "L": (*rgb255(LIP), 255),
        "S": (*rgb255(btop), 255),
        "B": (*rgb255(bbot), 255),
        "K": (*rgb255(BLUSH if lang != "grey" else face_c), 255),
    }
    px = np.zeros((S, S, 4), dtype=np.uint8)
    for y, row in enumerate(PIXEL_TEMPLATES[S]):
        for x, ch in enumerate(row):
            px[y, x] = cmap[ch]

    kind = state.rpartition("-")[2]
    top_y, left_x, rows = PIXEL_GLYPHS[(S, text)]
    if kind in BADGE:
        # Keep top_y >= 2 so there is always a 1 px clear face row below the top outline; nudge left only.
        left_x = max(2 if S == 16 else 3, left_x - 1)
    ink_rgba = (*rgb255(GREY_INK if lang == "grey" else INK), 255)
    glyph_cov = np.zeros((S, S), dtype=int)
    for dy, row in enumerate(rows):
        for dx, ch in enumerate(row):
            if ch == "#":
                glyph_cov[top_y + dy, left_x + dx] = 255
                px[top_y + dy, left_x + dx] = ink_rgba

    badge_px = np.zeros((S, S), dtype=bool)
    if kind in BADGE:
        by, bx, brows = PIXEL_BADGES[(S, kind)]
        b_rgba = (*rgb255(BADGE[kind]), 255)
        r_rgba = (*rgb255(STICKER), 255)
        w_rgba = (255, 255, 255, 255)
        for dy, row in enumerate(brows):
            for dx, ch in enumerate(row):
                if ch == "R":
                    px[by + dy, bx + dx] = r_rgba
                    badge_px[by + dy, bx + dx] = True
                elif ch == "W":
                    px[by + dy, bx + dx] = w_rgba
                    badge_px[by + dy, bx + dx] = True
                elif ch == "B":
                    px[by + dy, bx + dx] = b_rgba
                    badge_px[by + dy, bx + dx] = True
                elif ch == "_":
                    px[by + dy, bx + dx] = (0, 0, 0, 0)
                    badge_px[by + dy, bx + dx] = True

    skip = badge_px | ((glyph_cov > 0) & ((text not in SYMMETRIC) or (kind in BADGE)))
    return Image.fromarray(px, "RGBA"), skip, glyph_cov, badge_px


def glyph_alpha(S, state):
    """Grid-fitted glyph coverage for S >= 22 px: stems/extremes on whole pixels, centred, 中/A mirror-exact."""
    lang, g = STATES[state]
    x0, x1, y0, y1 = layout(S)
    fw, fh = x1 - x0, y1 - y0
    if rows := CRISP_BITMAPS.get((S, g[1])):
        a = np.zeros((S, S), dtype=int)
        left = (x0 + x1 - len(rows[0])) // 2
        top_y = y0 + (fh - len(rows)) // 2
        a[top_y : top_y + len(rows), left : left + len(rows[0])] = [
            [255 * (c == "#") for c in r] for r in rows
        ]
        return a

    margin = fw * (
        0.18
        if S >= 32 and lang != "grey" and g[1] == "EN"
        else 0.16
        if S >= 32 and lang != "grey"
        else 0.10
    )
    if S <= 24:
        margin = max(1.5, fw * 0.09)
    box = (x0 + margin, y0 + fh * 0.04, x1 - margin, y1 - fh * 0.05)
    s, tx, ty = fit(GLYPHS[g], box, fh * HEIGHT[g[1]])
    sw = S * 0.018 if S >= 28 else 0.0
    ex, ey = edges(g)
    mirror = g[1] in SYMMETRIC
    mx = fit_axis(ex, s, tx, sw / 2, (x0 + x1) / 2, mirror)
    my = fit_axis(ey, s, ty, sw / 2, (box[1] + box[3]) / 2, False)

    n = 8
    surface = cairo.ImageSurface(cairo.FORMAT_A8, S * n, S * n)
    cr = cairo.Context(surface)
    cr.set_antialias(cairo.ANTIALIAS_NONE)
    cr.scale(n, n)
    replay(
        outline(g), cr, lambda p: (warp(*mx, p[0] * s + tx), warp(*my, p[1] * s + ty))
    )
    if sw > 0:
        cr.set_line_width(sw)
        cr.set_line_join(cairo.LINE_JOIN_ROUND)
        cr.fill_preserve()
        cr.stroke()
    else:
        cr.fill()
    surface.flush()
    a = np.frombuffer(surface.get_data(), np.uint8).reshape(
        S * n, surface.get_stride()
    )[:, : S * n]
    a = np.round(a.reshape(S, n, S, n).mean(axis=(1, 3))).astype(int)
    if mirror:
        c2 = x0 + x1
        m = a.copy()
        m[:, max(0, c2 - S) : min(S, c2)] = a[
            :, min(S, c2) - 1 : max(0, c2 - S) - 1 if c2 > S else None : -1
        ]
        a = np.maximum(a, m)
    return a


def layers(S, state):
    """Draws the Picnic Sticker Keycap at S px. Returns (image, symmetry_skip_mask, glyph_cov, badge_mask)."""
    if S in PIXEL_EXACT_SIZES:
        return pixel_exact_layers(S, state)

    lang, (_, text) = STATES[state]
    sb, sh, bw, side, t, fi, lip = grid(S)
    H, r = S - sh, round(S * 0.24)
    top, bot = BASE[lang]
    surface = cairo.ImageSurface(cairo.FORMAT_ARGB32, S, S)
    cr = cairo.Context(surface)
    k0, k1, ky0, ky1 = sb + bw, S - sb - bw, sb + bw, H - sb - bw
    fx0, fx1, fy0, fy1 = k0 + t + fi, k1 - t - fi, ky0, ky1 - side
    rf = round(max(r - bw - fi, 2) * 0.9)

    im = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    if sh > 0:
        shadow = cairo.ImageSurface(cairo.FORMAT_ARGB32, S, S)
        sc = cairo.Context(shadow)
        if S < 32:
            key_path(sc, 0, sh, S, S, t, r + sb)
        else:
            key_path(sc, 0.5, sh, S - 0.5, H + sh * 0.6, t, r + sb)
        fill(sc, rgb(OUTLINE, 0.32))
        shade = image(shadow)
        if S >= 32:
            shade = shade.filter(ImageFilter.GaussianBlur(S / 42))
        im = shade

    if sb > 0:
        key_path(cr, 0, 0, S, H, t, r + sb)
        fill(cr, rgb(STICKER))
    key_path(cr, sb, sb, S - sb, H - sb, t, r)
    fill(cr, rgb(OUTLINE))
    key_path(cr, k0, ky0, k1, ky1, t, max(r - bw, 0))
    fill(cr, gradient(ky0, ky1, top, bot))

    def under_face(c):
        rounded(c, fx0 - bw, fy0, fx1 + bw, fy1 + bw, rf + bw)

    under_face(cr)
    fill(cr, rgb(OUTLINE))
    rounded(cr, fx0, fy0, fx1, fy1, rf)
    fill(cr, rgb(LIP))
    rounded(cr, fx0, fy0, fx1, fy1 - lip, rf)
    fill(cr, gradient(fy0, fy1 - lip, FACE_TOP, FACE_BOT))
    im.alpha_composite(image(surface))

    # Guarantee exact left-right symmetry on the keycap body.
    px = np.asarray(im).copy()
    px[:, S - S // 2 :] = px[:, : S // 2][:, ::-1]
    im = Image.fromarray(px, "RGBA")

    extra = cairo.ImageSurface(cairo.FORMAT_ARGB32, S, S)
    cr = cairo.Context(extra)
    fy1_inner = fy1 - lip
    fw, fh = fx1 - fx0, fy1_inner - fy0
    if S >= 32:  # specular glint on lower-left skirt
        ellipse(cr, k0 + S * 0.10, ky1 - side * 0.45, S * 0.035, S * 0.06)
        fill(cr, rgb("#FFFFFF", 0.45))
        cr.set_operator(cairo.OPERATOR_DEST_OUT)
        under_face(cr)
        fill(cr, rgb("#FFFFFF"))
        cr.set_operator(cairo.OPERATOR_OVER)
    if S >= 28:  # glossy oval shine on upper-left of face
        ellipse(
            cr,
            fx0 + fw * 0.13,
            fy0 + fh * 0.19,
            S * 0.048,
            S * 0.028,
            -38 * pi / 180,
        )
        fill(cr, rgb("#FFFFFF"))
    if S >= 32 and lang != "grey":  # two kawaii slanted blush dashes each side
        ln = S * 0.042
        cr.set_line_width(S * 0.040)
        cr.set_line_cap(cairo.LINE_CAP_ROUND)
        cr.set_source_rgba(*rgb(BLUSH))
        for side_x in (fx0 + fw * 0.082, fx1 - fw * 0.082):
            for dx in (-S * 0.026, S * 0.026):
                x, y = side_x + dx, fy0 + fh * 0.72
                cr.move_to(x - ln * 0.35, y + ln * 0.5)
                cr.line_to(x + ln * 0.35, y - ln * 0.5)
                cr.stroke()
    elif lang != "grey":  # 22-28 px: soft rosy blush cheek in each lower corner
        rx = 1.35 if S >= 24 else 1.15
        ry = 0.90 if S >= 24 else 0.80
        for cx in (fx0 + rx + 0.5, fx1 - rx - 0.5):
            ellipse(cr, cx, fy1_inner - ry - 0.5, rx, ry)
            fill(cr, rgb(BLUSH, 0.85))
    over = image(extra)

    badge = Image.new("RGBA", (S, S))
    kind_badge = state.rpartition("-")[2]
    if kind_badge in BADGE:
        bsurf = cairo.ImageSurface(cairo.FORMAT_ARGB32, S, S)
        bcr = cairo.Context(bsurf)
        br = max(S * 0.25, 4.5)
        brim = max(1, round(S / 24)) if S < 48 else round(S * 0.042)
        inner = br - brim
        if kind_badge == "wait":
            if S <= 24:
                # Keep generous solid pink fill around all three dots at 22/24 px and align circle
                # center to the dots' pixel center so left/right pink margins match symmetrically.
                dot = 1
                pitch = 2
                c = round(S - br - 0.5) + 0.5
            else:
                dot = max(1, round(inner * 0.32))
                pitch = max(dot + 1, round(inner * 0.48))
                c = S - br - 0.2
            bcr.arc(c, c, br, 0, 2 * pi)
            fill(bcr, rgb(STICKER))
            bcr.arc(c, c, inner, 0, 2 * pi)
            fill(bcr, rgb(BADGE[kind_badge]))
            x = y = round(c - dot / 2)
            for dx in (-pitch, 0, pitch):
                bcr.rectangle(x + dx, y, dot, dot)
        else:
            c = S - br - 0.2
            bcr.arc(c, c, br, 0, 2 * pi)
            fill(bcr, rgb(STICKER))
            bcr.arc(c, c, inner, 0, 2 * pi)
            fill(bcr, rgb(BADGE[kind_badge]))
            w, h = max(1, round(inner * 0.36)), inner * 1.40
            x, top_y = round(c - w / 2), round(c - h / 2)
            bar = round(h * 0.62)
            bcr.rectangle(x, top_y, w, bar)
            bcr.rectangle(x, max(round(c + h / 2 - w), top_y + bar + 1), w, w)
        fill(bcr, rgb("#FFFFFF"))
        badge = image(bsurf)

    glyph_cov = glyph_alpha(S, state)
    ink = Image.new("RGBA", (S, S), GREY_INK if lang == "grey" else INK)
    ink.putalpha(Image.fromarray(glyph_cov.astype(np.uint8)))
    for layer in (over, ink, badge):
        im.alpha_composite(layer)

    badge_px = np.asarray(badge)[..., 3] > 0
    skip = (
        (np.asarray(over)[..., 3] > 0)
        | badge_px
        | ((glyph_cov > 0) & (text not in SYMMETRIC))
    )
    return im, skip, glyph_cov, badge_px


def pixels(S, state):
    return layers(S, state)[0]


def runs(px):
    """A row or column of pixels as runs of kinds: c cream, o outline, l lip, b base, _ transparent."""

    def kind(p):
        if p[3] < 128:
            return "_"
        if min(p[:3]) >= 0xE0:
            return "c"
        for k, c in (("o", OUTLINE), ("l", LIP)):
            if np.abs(p[:3] - np.array(rgb255(c))).sum() < 60:
                return k
        return "b"

    out = []
    for i, k in enumerate(kind(p) for p in px):
        if out and out[-1][0] == k:
            out[-1][2] += 1
        else:
            out.append([k, i, 1])
    return out


def vector(S, state):
    """The scalable 48 px SVG drawing rendered straight at S px."""
    lang, g = STATES[state]
    png = cairosvg.svg2png(
        bytestring=sticker_svg(48, lang, g, state).encode(),
        output_width=S,
        output_height=S,
    )
    return Image.open(io.BytesIO(png)).convert("RGBA")


def premultiplied(im, blur):
    a = np.asarray(im.filter(ImageFilter.GaussianBlur(blur)) if blur else im).astype(
        float
    )
    return a[..., :3] * a[..., 3:] / 255


# Maximum allowed blurred-pixel difference from the 48 px vector drawing:
# 9 % at 28+ px; 17 % at <= 24 px where outer sticker border, drop shadow, and 16/20 px pastel face tints
# are intentionally tuned for small-tray clarity.
DESIGN = {True: 0.17, False: 0.09}


def check(S, state, im):
    """Checks that im matches build.py, is symmetric, grid-aligned, zero-blur at 16/20 px, centred,
    and faithful to the scalable 48 px Picnic Sticker Keycap."""
    _, (_, text) = STATES[state]
    drawn, skip, glyph_cov, badge_px = layers(S, state)
    px = np.asarray(im.convert("RGBA")).astype(int)
    problems = []
    if (px != np.asarray(drawn)).any():
        problems.append("not what build.py draws: run it")

    both = ~skip & ~skip[:, ::-1]
    bad = sorted(
        {int(y) for y in np.nonzero((px != px[:, ::-1]).any(axis=2) & both)[0]}
    )
    if bad:
        problems.append(f"not symmetric in rows {bad}")

    x0, x1, y0, y1 = layout(S)
    if S in PIXEL_EXACT_SIZES:
        alpha = px[..., 3]
        if ((alpha > 0) & (alpha < 255)).any():
            problems.append("has semi-transparent pixels at pixel-exact size")
        if ((glyph_cov > 0) & (glyph_cov < 255)).any():
            problems.append("glyph has anti-aliased pixels at pixel-exact size")
    else:
        sb, _, bw = grid(S)[:3]
        ring = "c" if sb else ""
        row = px[(y0 + y1) // 2, x0 - bw : x0 + 1]
        if (row[:-1, :3] != rgb255(OUTLINE)).any() or row[-1, :3].min() < 0xE0:
            problems.append("the face's side off the grid")
        kinds = "".join(k for k, _, _ in runs(px[: y0 + 1, S // 2]))
        if not re.fullmatch(f"_*{ring}o+c", kinds):
            problems.append(f"top {kinds}: a straight edge off the grid")
        kinds = "".join(k for k, _, _ in runs(px[::-1, S // 2][: S - y1]))
        if not re.fullmatch(f"[_b]*{ring}o+b+[lo]*", kinds) and not badge_px.any():
            problems.append(f"bottom {kinds}: a straight edge off the grid")

    g = glyph_cov * ~badge_px
    cols = np.nonzero(g.any(axis=0))[0]
    if not badge_px.any():
        lm, rm = int(cols[0] - x0), int(x1 - 1 - cols[-1])
        if lm != rm:
            problems.append(f"glyph margins {lm} left, {rm} right")
    if text in SYMMETRIC:
        if badge_px.any() and S in PIXEL_EXACT_SIZES:
            gcols = np.nonzero(glyph_cov.any(axis=0))[0]
            crop = glyph_cov[:, gcols[0] : gcols[-1] + 1]
            if (crop != crop[:, ::-1]).any():
                problems.append("glyph not its mirror image")
        elif (glyph_cov != np.roll(glyph_cov[:, ::-1], x0 + x1 - S, axis=1)).any():
            problems.append("glyph not its mirror image")

    diff = (
        np.abs(
            premultiplied(im.convert("RGBA"), 1) - premultiplied(vector(S, state), 1)
        ).mean()
        / 255
    )
    limit = DESIGN[S <= 24]
    if diff > limit:
        problems.append(
            f"{diff:.1%} from the scalable drawing (blurred), over {limit:.0%}"
        )
    return problems


KEYCAP_H = HERE.parents[1] / "core/include/sebtype/keycap.h"


def keycap_header():
    """The key's skirt colours for C++: the switch popup's pill takes them (#476)."""
    hex_ = lambda c: "0x" + c[1:].lower()
    cases = "".join(
        f'  if (icon == "{state}") return {hex_(BASE[lang][1])};\n'
        for state, (lang, _) in STATES.items()
    )
    return f"""// SebType's tray key (Picnic Sticker Keycap, #63 / #863): its base skirt colours, for the switch popup's
// pill border (#476). Written by pc/icons/build.py from its own: change them there.
#pragma once

#include <cstdint>
#include <string_view>

namespace sebtype::keycap {{

// The base skirt colour of the tray key pc/icons/<size>/<icon>.png: its language's, grey while not ready;
// else the Picnic cocoa outline.
constexpr uint32_t base(std::string_view icon) {{
{cases}  return {hex_(OUTLINE)};
}}

}}  // namespace sebtype::keycap
"""


# --check: only checks the PNGs there are and keycap.h (exit 1 on a problem); otherwise draws them all and
# writes keycap.h, then checks them.
if __name__ == "__main__":
    if "--check" not in sys.argv:
        KEYCAP_H.write_text(keycap_header())
        (HERE / "scalable").mkdir(exist_ok=True)
        for state, (lang, g) in STATES.items():
            (HERE / "scalable" / f"{state}.svg").write_text(
                sticker_svg(48, lang, g, state)
            )
            for S in SIZES:
                (HERE / str(S)).mkdir(exist_ok=True)
                pixels(S, state).save(HERE / str(S) / f"{state}.png", optimize=True)
    bad = [
        f"{S}/{state}.png: {p}"
        for state in STATES
        for S in SIZES
        for p in check(S, state, Image.open(HERE / str(S) / f"{state}.png"))
    ]
    for state, (lang, g) in STATES.items():
        svg_path = HERE / "scalable" / f"{state}.svg"
        if not svg_path.exists() or svg_path.read_text() != sticker_svg(
            48, lang, g, state
        ):
            bad.append(f"scalable/{state}.svg: not what build.py draws: run it")
    if KEYCAP_H.read_text() != keycap_header():
        bad.append(f"{KEYCAP_H.name}: not written from these colours")
    print(
        "\n".join(bad)
        or f"{len(STATES) * len(SIZES)} drawings grid-fitted, symmetric and like the scalable drawing"
    )
    sys.exit(1 if bad else 0)
