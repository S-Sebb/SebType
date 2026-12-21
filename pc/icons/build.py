#!/usr/bin/env python3
"""Writes SebType's tray icons ("Picnic Keycap", #63 / #863): pc/icons/<size>/<state>.png,
pc/icons/scalable/<state>.svg, and core/include/sebtype/keycap.h.

ONE unified cute Picnic Keycap design and ONE unified typography pipeline across every size (16 to 66 px
plus scalable/*.svg):
- Full-canvas tapered 3D Picnic keycap with warm cocoa outline (#5B331C), vibrant pastel-candy 3D skirt
  (lavender EN, sakura pink ZH, honey mango JA, warm stone grey), raised softly language-tinted cream face
  with a subtle bevel lip, soft rosy oval blush cheeks, upper-left gloss shine, and dark warm-cocoa glyphs.
- Every character at every size (16 px through 66 px and scalable) is rendered from the exact same real
  font outlines — Noto Sans CJK VF for 中 あ ア (optically weight-graded at small sizes so enclosed loops
  stay open while preserving identical letterforms) and Nunito ExtraBold for EN a A (both OFL) — with
  pixel-grid stem fitting (stems, bars and extremes snapped onto whole pixels, 中 and A mirror-exact,
  every unbadged glyph centred to the pixel) and gentle optical contrast tuning at <= 24 px.
- Straight key edges (top, bottom, face sides) stay cleanly pixel-grid-aligned while rounded corners,
  tapered sides and glyph curves keep smooth controlled antialiasing so 16/20 px match 24/32/48 px in
  both silhouette and character style.

check() fails the build on any PNG, scalable SVG, or keycap.h that doesn't match build.py, isn't left-right
symmetric, puts straight key edges off the pixel grid, misaligns unbadged glyphs, breaks mirror-exactness
on 中/A, or strays from the scalable 48 px drawing. Needs fontTools, Pillow, pycairo, CairoSVG and numpy.
Set SEBTYPE_NOTO_CJK to override the default Fedora NotoSansCJK-VF.ttc path.
"""

import io
import os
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


@cache
def cjk_font(index, chars, wght):
    f = TTCollection(NOTO_CJK).fonts[index]
    s = Subsetter(Options())
    s.populate(text=chars)
    s.subset(f)
    return instantiateVariableFont(f, {"wght": wght})


NUNITO_FONT = TTFont(NUNITO)


def font_for(kind, text, S):
    """Exact same font family at all sizes; Noto Sans CJK VF uses optical weight grading at small sizes so
    tiny counters stay wide open while preserving identical letterforms."""
    if kind == "lat":
        return NUNITO_FONT
    idx = 2 if kind == "sc" else 0
    if text == "あ":
        wght = 680 if S <= 16 else 740 if S <= 20 else 820 if S <= 24 else 900
    elif text == "中":
        wght = 780 if S <= 16 else 840 if S <= 20 else 870 if S <= 24 else 900
    else:  # ア
        wght = 780 if S <= 16 else 840 if S <= 20 else 880 if S <= 24 else 900
    return cjk_font(idx, text, wght)


def draw(font, text, pen):
    gs, cmap = font.getGlyphSet(), font.getBestCmap()
    x = 0
    for ch in text:
        n = cmap[ord(ch)]
        gs[n].draw(TransformPen(pen, (1, 0, 0, -1, x, 0)))
        x += gs[n].width - (60 if len(text) > 1 else 0)  # tighten "EN" a little


@cache
def glyph(kind, text, S):
    font = font_for(kind, text, S)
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


# Unified Picnic Keycap palette across ALL sizes (16 to 66 px and scalable):
# (face_top, face_bot, face_lip, skirt_top, skirt_bot).
# Soft pastel-cream faces give instant language-color recognition at every resolution while keeping
# >10:1 contrast with dark warm cocoa ink. skirt_bot also feeds the switch popup's pill border (keycap.h).
INK = "#4A2F22"
GREY_INK = "#6E625C"
OUTLINE = "#5B331C"
BADGE_RIM = "#FFF8EE"
BLUSH = "#F47E98"

PALETTE = {
    "en": ("#F7F3FF", "#E9E0FF", "#D8C9F8", "#B396EE", "#8769D4"),
    "zh": ("#FFF5F8", "#FFE2EB", "#F9C7D6", "#F791AA", "#DC6482"),
    "ja": ("#FFF9EE", "#FFEBC6", "#FBD390", "#FBBD3C", "#EA8F1E"),
    "grey": ("#F5F3F0", "#E7E2DD", "#D6CFC9", "#CCC4BE", "#A49A94"),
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

# Glyph ink height as a share of the face's inner height (consistent across all sizes).
HEIGHT = {"中": 0.78, "あ": 0.78, "ア": 0.76, "EN": 0.63, "A": 0.66, "a": 0.62}

# Windows' small icon at 100 % to 400 % (16 to 64 by 4, 48 and 56) and a 22 px Linux tray at 100 % to 300 %
# (22, 28, 33, 39, 44, 55, 66), so neither scales one (#441).
SIZES = (16, 20, 22, 24, 28, 32, 33, 36, 39, 40, 44, 48, 55, 56, 64, 66)


def params(S):
    """Continuous vector keycap proportions: (outline_bw, bottom_skirt, side_inset, lip, corner_r, taper_t)."""
    return (
        S * 0.044,
        S * 0.20,
        S * 0.082,
        S * 0.042,
        S * 0.23,
        S * 0.055,
    )


def grid(S):
    """Whole-pixel keycap parts snapped smoothly from params(S) for every size 16..66 px."""
    bw, side, inset_x, lip, r, t = params(S)
    return (
        max(1, round(bw)),
        max(3, round(side)),
        max(1, round(inset_x)),
        0 if S < 20 else max(1, round(lip)),
        max(3, round(r)),
        max(1, round(t)),
    )


def layout(S):
    """Inner pastel-cream face rectangle (x0, x1, y0, y1) inside S px (exclusive bounds, excluding lip)."""
    bw, side, inset_x, lip, _, _ = grid(S)
    return bw + inset_x, S - bw - inset_x, bw, S - bw - side - lip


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
    """Round status badge over the key's lower right corner with a warm cream rim: three dots or '!'."""
    r = max(S * 0.255, 4.4)
    rim = S * 0.044
    cx, cy = S - r - 0.2, S - r - 0.2
    inner = r - rim
    o = [
        f'<circle cx="{cx:.2f}" cy="{cy:.2f}" r="{r:.2f}" fill="{BADGE_RIM}"/>',
        f'<circle cx="{cx:.2f}" cy="{cy:.2f}" r="{inner:.2f}" fill="{BADGE[kind]}"/>',
    ]
    if kind == "wait":
        d = inner * 0.48
        dot_r = max(inner * 0.16, 0.55)
        for dx in (-d, 0, d):
            o.append(
                f'<circle cx="{cx + dx:.2f}" cy="{cy:.2f}" r="{dot_r:.2f}" fill="#FFFFFF"/>'
            )
    else:
        w, h = inner * 0.34, inner * 1.38
        o.append(
            f'<rect x="{cx - w / 2:.2f}" y="{cy - h / 2:.2f}" width="{w:.2f}" height="{h * 0.60:.2f}" '
            f'rx="{w / 2:.2f}" fill="#FFFFFF"/>'
        )
        o.append(
            f'<circle cx="{cx:.2f}" cy="{cy + h / 2 - w / 2:.2f}" r="{w / 2:.2f}" fill="#FFFFFF"/>'
        )
    return "".join(o)


def keycap_svg(S, lang, g, state=""):
    """48 px vector Picnic Keycap (written to scalable/<state>.svg)."""
    bw, side, inset_x, lip, r, t = params(S)
    ftop, fbot, lip_c, stop, sbot = PALETTE[lang]
    k0, k1, ky0, ky1 = bw, S - bw, bw, S - bw
    fx0, fx1, fy0, fy1 = k0 + inset_x, k1 - inset_x, ky0, ky1 - side
    rf = max(r - bw - 1.0, 2.0)
    seam_h = S * 0.028
    fy1_in = fy1 - lip
    fw, fh = fx1 - fx0, fy1_in - fy0

    o = [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{S}" height="{S}" viewBox="0 0 {S} {S}"><defs>'
        f'<linearGradient id="s" x1="0" y1="0" x2="0" y2="1">'
        f'<stop offset="0" stop-color="{stop}"/><stop offset="1" stop-color="{sbot}"/></linearGradient>'
        f'<linearGradient id="f" x1="0" y1="0" x2="0" y2="1">'
        f'<stop offset="0" stop-color="{ftop}"/><stop offset="1" stop-color="{fbot}"/></linearGradient>'
        f"</defs>"
        f'<path d="{trap(0, 0, S, S, t, r)}" fill="{OUTLINE}"/>'
        f'<path d="{trap(k0, ky0, k1, ky1, t, max(r - bw, 1.0))}" fill="url(#s)"/>'
        f'<rect x="{fx0:.2f}" y="{fy0 + seam_h:.2f}" width="{fw:.2f}" height="{fy1 - fy0:.2f}" '
        f'rx="{rf:.2f}" fill="{OUTLINE}" opacity="0.35"/>'
        f'<rect x="{fx0:.2f}" y="{fy0:.2f}" width="{fw:.2f}" height="{fy1 - fy0:.2f}" '
        f'rx="{rf:.2f}" fill="{lip_c}"/>'
        f'<rect x="{fx0:.2f}" y="{fy0:.2f}" width="{fw:.2f}" height="{fh:.2f}" '
        f'rx="{rf:.2f}" fill="url(#f)"/>'
        f'<ellipse cx="{k0 + S * 0.10:.2f}" cy="{ky1 - side * 0.45:.2f}" '
        f'rx="{S * 0.038:.2f}" ry="{S * 0.058:.2f}" fill="#FFFFFF" opacity="0.38"/>'
    ]
    scx, scy = fx0 + fw * 0.14, fy0 + fh * 0.16
    o.append(
        f'<ellipse cx="{scx:.2f}" cy="{scy:.2f}" rx="{S * 0.052:.2f}" ry="{S * 0.028:.2f}" '
        f'fill="#FFFFFF" opacity="0.72" transform="rotate(-32 {scx:.2f} {scy:.2f})"/>'
    )
    if lang != "grey":
        brx, bry = fw * 0.105, fh * 0.068
        by = fy1_in - fh * 0.13
        for cx in (fx0 + fw * 0.145, fx1 - fw * 0.145):
            o.append(
                f'<ellipse cx="{cx:.2f}" cy="{by:.2f}" rx="{brx:.2f}" ry="{bry:.2f}" '
                f'fill="{BLUSH}" opacity="0.84"/>'
            )
    margin_x, margin_y = fw * 0.12, fh * 0.06
    box = (fx0 + margin_x, fy0 + margin_y, fx1 - margin_x, fy1_in - margin_y)
    gh = fh * HEIGHT[g[1]]
    ink = GREY_INK if lang == "grey" else INK
    o.append(
        f'<g fill="{ink}" stroke="{ink}" stroke-linejoin="round" stroke-linecap="round">'
        f"{place(glyph(g[0], g[1], S), box, gh, S * 0.014)}</g>"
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


@cache
def outline(kind, text, S):
    """The glyph's outline in font units, y down, as pen calls."""
    pen = RecordingPen()
    draw(font_for(kind, text, S), text, pen)
    return pen.value


def replay(rec, cr, f=lambda p: p):
    """rec's outline as cairo's path, each point through f."""
    pen = CairoPen(None, cr)
    for op, pts in rec:
        getattr(pen, op)(*[f(p) for p in pts])


@cache
def edges(kind, text, S):
    """The glyph's edges across each axis, as (position, ink side) in font units."""
    rec = outline(kind, text, S)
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


def glyph_alpha(S, state):
    """Unified real-font glyph coverage for ALL sizes 16..66 px: stem-fitted, centred, 中/A mirror-exact,
    with gentle optical contrast sharpening at <= 24 px while preserving smooth curved antialiasing."""
    _, (kind, text) = STATES[state]
    x0, x1, y0, y1 = layout(S)
    fw, fh = x1 - x0, y1 - y0
    margin_x = max(1.0, fw * (0.09 if S <= 20 else 0.12))
    margin_y = max(0.8, fh * 0.06)
    kind_badge = state.rpartition("-")[2]

    # For badged states at small sizes (<= 24 px), nudge glyph gently left (never into top outline).
    nudge_x = -max(0.7, S * 0.04) if (kind_badge in BADGE and S <= 24) else 0.0
    box = (
        x0 + margin_x + nudge_x,
        y0 + margin_y,
        x1 - margin_x + nudge_x,
        y1 - margin_y,
    )
    gdata = glyph(kind, text, S)
    s, tx, ty = fit(gdata, box, fh * HEIGHT[text])
    sw = S * 0.014 if S >= 28 else 0.0
    ex, ey = edges(kind, text, S)
    mirror = (text in SYMMETRIC) and (nudge_x == 0.0)
    cx_box = (box[0] + box[2]) / 2
    cy_box = (box[1] + box[3]) / 2
    mx = fit_axis(ex, s, tx, sw / 2, cx_box, mirror)
    my = fit_axis(ey, s, ty, sw / 2, cy_box, False)

    n = 8
    surface = cairo.ImageSurface(cairo.FORMAT_A8, S * n, S * n)
    cr = cairo.Context(surface)
    cr.set_antialias(cairo.ANTIALIAS_NONE)
    cr.scale(n, n)
    replay(
        outline(kind, text, S),
        cr,
        lambda p: (warp(*mx, p[0] * s + tx), warp(*my, p[1] * s + ty)),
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
    a_f = a.reshape(S, n, S, n).mean(axis=(1, 3)) / 255.0

    # Gentle optical contrast boost for crisp small glyphs (<= 24 px) without binarizing smooth curves.
    if S <= 24:
        gamma = 0.68 if S <= 16 else 0.78 if S <= 20 else 0.88
        a_f = np.clip((a_f**gamma) * 1.12 - 0.06, 0.0, 1.0)
    a_i = np.round(a_f * 255).astype(int)

    if mirror:
        c2 = x0 + x1
        m = a_i.copy()
        m[:, max(0, c2 - S) : min(S, c2)] = a_i[
            :, min(S, c2) - 1 : max(0, c2 - S) - 1 if c2 > S else None : -1
        ]
        a_i = np.maximum(a_i, m)
    return a_i


def layers(S, state):
    """Draws the unified Picnic Keycap at S px (16..66 px).
    Returns (image, symmetry_skip_mask, glyph_cov, badge_mask)."""
    lang, (_, text) = STATES[state]
    ftop, fbot, lip_c, stop, sbot = PALETTE[lang]
    bw, side, inset_x, lip, r, t = grid(S)

    k0, k1, ky0, ky1 = bw, S - bw, bw, S - bw
    fx0, fx1 = k0 + inset_x, k1 - inset_x
    fy0, fy1 = ky0, ky1 - side
    rf = max(2, r - bw - 1)
    seam_h = max(0.75, S * 0.028)

    surface = cairo.ImageSurface(cairo.FORMAT_ARGB32, S, S)
    cr = cairo.Context(surface)

    # 1. Outer warm cocoa outline (full-canvas tapered 3D keycap).
    key_path(cr, 0, 0, S, S, t, r)
    fill(cr, rgb(OUTLINE))

    # 2. Vibrant pastel-candy 3D tapered skirt.
    key_path(cr, k0, ky0, k1, ky1, t, max(r - bw, 1))
    fill(cr, gradient(ky0, ky1, stop, sbot))

    # 3. Subtle warm drop-seam directly under the raised cap lip.
    rounded(cr, fx0, fy0 + seam_h, fx1, fy1 + seam_h, rf)
    fill(cr, rgb(OUTLINE, 0.35))

    # 4. Raised pastel-cream top face with subtle lower bevel lip.
    if lip > 0:
        rounded(cr, fx0, fy0, fx1, fy1, rf)
        fill(cr, rgb(lip_c))
    rounded(cr, fx0, fy0, fx1, fy1 - lip, rf)
    fill(cr, gradient(fy0, fy1 - lip, ftop, fbot))

    im = image(surface)
    # Guarantee exact left-right symmetry on the keycap body.
    px = np.asarray(im).copy()
    px[:, S - S // 2 :] = px[:, : S // 2][:, ::-1]
    im = Image.fromarray(px, "RGBA")

    # 5. Unified cute Picnic accents (gloss shine, skirt glint, soft rosy oval blush cheeks).
    fy1_in = fy1 - lip
    fw, fh = fx1 - fx0, fy1_in - fy0
    extra = cairo.ImageSurface(cairo.FORMAT_ARGB32, S, S)
    ecr = cairo.Context(extra)

    if S >= 22:
        ellipse(
            ecr,
            fx0 + fw * 0.14,
            fy0 + fh * 0.16,
            S * 0.052,
            S * 0.028,
            -32 * pi / 180,
        )
        fill(ecr, rgb("#FFFFFF", 0.72 if S >= 28 else 0.55))

    if S >= 28:
        ellipse(ecr, k0 + S * 0.10, ky1 - side * 0.45, S * 0.038, S * 0.058)
        fill(ecr, rgb("#FFFFFF", 0.38))

    if lang != "grey":
        if S >= 20:
            brx = max(1.0, fw * 0.105)
            bry = max(0.65, fh * 0.068)
            by = fy1_in - max(1.1, fh * 0.13)
            for cx in (fx0 + max(1.3, fw * 0.145), fx1 - max(1.3, fw * 0.145)):
                ellipse(ecr, cx, by, brx, bry)
                fill(ecr, rgb(BLUSH, 0.84))
        else:
            # 16 px: ultra-soft rosy blush glow in lower cheek corners (matches 20–66 px smoothly).
            for cx in (fx0 + 1.5, fx1 - 1.5):
                ellipse(ecr, cx, fy1_in - 1.2, 0.95, 0.65)
                fill(ecr, rgb(BLUSH, 0.60))

    over = image(extra)

    # 6. Unified real-font glyph.
    glyph_cov = glyph_alpha(S, state)
    ink = Image.new("RGBA", (S, S), GREY_INK if lang == "grey" else INK)
    ink.putalpha(Image.fromarray(glyph_cov.astype(np.uint8)))

    # 7. Unified proportional status badge across ALL sizes (16..66 px).
    badge = Image.new("RGBA", (S, S))
    kind_badge = state.rpartition("-")[2]
    if kind_badge in BADGE:
        bsurf = cairo.ImageSurface(cairo.FORMAT_ARGB32, S, S)
        bcr = cairo.Context(bsurf)
        br = max(S * 0.255, 4.5)
        brim = 0.85 if S == 16 else (1.0 if S < 48 else round(S * 0.044))
        inner = br - brim
        if kind_badge == "wait":
            if S <= 24:
                dot = 1
                pitch = 2
                c = round(S - br - 0.5) + 0.5
            else:
                dot = max(1, round(inner * 0.32))
                pitch = max(dot + 1, round(inner * 0.48))
                c = S - br - 0.2
            bcr.arc(c, c, br, 0, 2 * pi)
            fill(bcr, rgb(BADGE_RIM))
            bcr.arc(c, c, inner, 0, 2 * pi)
            fill(bcr, rgb(BADGE[kind_badge]))
            x = y = round(c - dot / 2)
            for dx in (-pitch, 0, pitch):
                bcr.rectangle(x + dx, y, dot, dot)
        else:
            c = round(S - br - 0.5) + 0.5 if S <= 24 else S - br - 0.2
            bcr.arc(c, c, br, 0, 2 * pi)
            fill(bcr, rgb(BADGE_RIM))
            bcr.arc(c, c, inner, 0, 2 * pi)
            fill(bcr, rgb(BADGE[kind_badge]))
            w = 1 if S <= 20 else max(1, round(inner * 0.34))
            h = inner * 1.38
            x = round(c - w / 2)
            top_y = round(c - h / 2)
            bar = max(2, round(h * 0.58))
            dot_y = max(round(c + h / 2 - w), top_y + bar + 1)
            bcr.rectangle(x, top_y, w, bar)
            bcr.rectangle(x, dot_y, w, w)
        fill(bcr, rgb("#FFFFFF"))
        badge = image(bsurf)

    for layer in (over, ink, badge):
        im.alpha_composite(layer)

    badge_px = np.asarray(badge)[..., 3] > 0
    nudged = badge_px.any() and S <= 24
    skip = (
        (np.asarray(over)[..., 3] > 0)
        | badge_px
        | ((glyph_cov > 0) & ((text not in SYMMETRIC) or nudged))
    )
    return im, skip, glyph_cov, badge_px


def pixels(S, state):
    return layers(S, state)[0]


def vector(S, state):
    """The scalable 48 px SVG drawing rendered straight at S px."""
    lang, g = STATES[state]
    png = cairosvg.svg2png(
        bytestring=keycap_svg(48, lang, g, state).encode(),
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
# tight across ALL sizes because every resolution uses the exact same unified design!
DESIGN = {True: 0.10, False: 0.06}


def check(S, state, im):
    """Checks that im matches build.py, is left-right symmetric, puts straight key edges on whole pixels,
    centres unbadged glyphs, keeps 中/A mirror-exact, and stays tightly faithful to scalable/*.svg."""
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

    # Straight outer top & bottom center outline edges must fall cleanly on whole pixels.
    bw = grid(S)[0]
    if (px[:bw, S // 2, :3] != rgb255(OUTLINE)).any() or (
        px[:bw, S // 2, 3] != 255
    ).any():
        problems.append("top outline off the pixel grid")
    if not badge_px[S - bw :, S // 2].any():
        if (px[S - bw :, S // 2, :3] != rgb255(OUTLINE)).any() or (
            px[S - bw :, S // 2, 3] != 255
        ).any():
            problems.append("bottom outline off the pixel grid")

    x0, x1, y0, y1 = layout(S)
    g = glyph_cov * ~badge_px
    cols = np.nonzero(g.any(axis=0))[0]
    if not badge_px.any():
        lm, rm = int(cols[0] - x0), int(x1 - 1 - cols[-1])
        if lm != rm:
            problems.append(f"glyph margins {lm} left, {rm} right")
    if text in SYMMETRIC and not (badge_px.any() and S <= 24):
        if (glyph_cov != np.roll(glyph_cov[:, ::-1], x0 + x1 - S, axis=1)).any():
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
        f'  if (icon == "{state}") return {hex_(PALETTE[lang][4])};\n'
        for state, (lang, _) in STATES.items()
    )
    return f"""// SebType's tray key (Picnic Keycap, #63 / #863): its base skirt colours, for the switch popup's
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


# --check: only checks the PNGs, scalable SVGs and keycap.h (exit 1 on a problem); otherwise draws them all
# and writes keycap.h, then checks them.
if __name__ == "__main__":
    if "--check" not in sys.argv:
        KEYCAP_H.write_text(keycap_header())
        (HERE / "scalable").mkdir(exist_ok=True)
        for state, (lang, g) in STATES.items():
            (HERE / "scalable" / f"{state}.svg").write_text(
                keycap_svg(48, lang, g, state)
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
        if not svg_path.exists() or svg_path.read_text() != keycap_svg(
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
