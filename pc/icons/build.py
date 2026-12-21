#!/usr/bin/env python3
"""Writes SebType's tray icons ("Plump Candy Keycap"): pc/icons/<size>/<state>.png,
pc/icons/scalable/<state>.svg, and core/include/sebtype/keycap.h.

The 48 px vector drawing (keycap_svg(), written as "scalable") is the design: a full-bleed plump rounded-square
candy keycap with a subtle top highlight, deeper bottom bevel, and pure white glyph (Noto Sans CJK Black for
中 あ ア, from NotoSansCJK-VF.ttc; Nunito ExtraBold for EN a A, android/app/src/main/res/font; both OFL).

Each tray size (16 to 66 px, SIZES) is drawn directly at its own pixel size, never scaled from another:
- 16 px and 20 px are 100 % hard-edge whole-pixel drawings (zero anti-alias blur): crisp rounded corner cutouts,
  solid candy face and deeper bottom bevel, hand-crafted pixel-exact white glyphs, and crisp pixel-exact status
  badges for -wait and -off.
- 22 to 66 px draw the same plump candy keycap with grid-fitted whole-pixel edges and bevel, left-right
  symmetric tile, and grid-fitted font outlines (stems, bars and extremes moved onto whole pixels, 中 and A
  mirror-exact, every glyph centred in the face to the pixel).

check() fails the build on any drawing that doesn't match build.py, isn't symmetric, blurs 16/20 px edges,
misaligns glyphs, or strays from the scalable vector drawing. Needs fontTools, Pillow, pycairo, CairoSVG
and numpy. Set SEBTYPE_NOTO_CJK to override the default Fedora NotoSansCJK-VF.ttc path.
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


# Plump Candy Keycap palette: (face_top, face_mid, flat_face, bottom_bevel).
# flat_face is used for zero-blur 16/20 px tiles and for the switch popup pill border (keycap.h).
PALETTE = {
    "en": ("#967DE0", "#8469CE", "#8A70D6", "#684EB6"),
    "zh": ("#E87A98", "#D96283", "#DF6C8B", "#BA4A69"),
    "ja": ("#F3A236", "#E68B1E", "#EC9426", "#C67010"),
    "grey": ("#ABA39E", "#968E89", "#9E9691", "#7B736E"),
}
INK = "#FFFFFF"
OUTLINE = "#5B331C"  # Picnic outline fallback for keycap.h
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

# Glyph ink height as a share of the top face's height.
HEIGHT = {"中": 0.72, "あ": 0.70, "ア": 0.70, "EN": 0.58, "A": 0.64, "a": 0.56}

# Windows' small icon at 100 % to 400 % (16 to 64 by 4, 48 and 56) and a 22 px Linux tray at 100 % to 300 %
# (22, 28, 33, 39, 44, 55, 66), so neither scales one (#441).
SIZES = (16, 20, 22, 24, 28, 32, 33, 36, 39, 40, 44, 48, 55, 56, 64, 66)
PIXEL_EXACT_SIZES = (16, 20)


def params(S):
    """High-res keycap geometry: (corner_radius, side_top_rim, bottom_bevel)."""
    return S * 0.22, S * 0.035, S * 0.11


def grid(S):
    """Whole-pixel keycap geometry for S >= 22 px: (corner_radius, side_top_rim, bottom_bevel)."""
    r, rim, bevel = params(S)
    return (
        max(3, round(r)),
        0 if S < 28 else max(1, round(rim)),
        max(2, round(bevel)),
    )


def layout(S):
    """Top face rectangle (x0, x1, y0, y1) inside S px."""
    if S == 16:
        return 0, 16, 0, 14
    if S == 20:
        return 0, 20, 0, 17
    _, rim, bevel = grid(S)
    return rim, S - rim, rim, S - bevel


def badge_svg(S, kind):
    """Round status badge over the key's lower right corner with a crisp white rim: three dots or '!'."""
    r = max(S * 0.24, 5.0)
    rim = max(1.0, round(S / 22)) if S < 48 else S * 0.045
    cx, cy = S - r - 0.2, S - r - 0.2
    inner = r - rim
    o = [
        f'<circle cx="{cx:.2f}" cy="{cy:.2f}" r="{r:.2f}" fill="#FFFFFF"/>',
        f'<circle cx="{cx:.2f}" cy="{cy:.2f}" r="{inner:.2f}" fill="{BADGE[kind]}"/>',
    ]
    if kind == "wait":
        d = inner * 0.50
        dot_r = max(inner * 0.17, 0.65)
        for dx in (-d, 0, d):
            o.append(
                f'<circle cx="{cx + dx:.2f}" cy="{cy:.2f}" r="{dot_r:.2f}" fill="#FFFFFF"/>'
            )
    else:
        w, h = inner * 0.36, inner * 1.38
        o.append(
            f'<rect x="{cx - w / 2:.2f}" y="{cy - h / 2:.2f}" width="{w:.2f}" height="{h * 0.60:.2f}" '
            f'rx="{w / 2:.2f}" fill="#FFFFFF"/>'
        )
        o.append(
            f'<circle cx="{cx:.2f}" cy="{cy + h / 2 - w / 2:.2f}" r="{w / 2:.2f}" fill="#FFFFFF"/>'
        )
    return "".join(o)


def keycap_svg(S, lang, g, state=""):
    """48 px vector Plump Candy Keycap (written to scalable/<state>.svg)."""
    r, rim, bevel = params(S)
    top, mid, _, bot = PALETTE[lang]
    fx0, fy0, fw, fh = rim, rim, S - 2 * rim, S - rim - bevel
    rf = max(r - rim, 1.0)
    hl_in = S * 0.045
    hl_sw = S * 0.036
    hl_r = max(rf - hl_in, 1.0)
    hx0, hx1, hy0 = fx0 + hl_in, fx0 + fw - hl_in, fy0 + hl_in
    # Glossy top highlight arc following the upper curve of the face (left-right symmetric).
    hl_path = (
        f"M{hx0:.2f} {hy0 + hl_r:.2f} "
        f"A{hl_r:.2f} {hl_r:.2f} 0 0 1 {hx0 + hl_r:.2f} {hy0:.2f} "
        f"H{hx1 - hl_r:.2f} "
        f"A{hl_r:.2f} {hl_r:.2f} 0 0 1 {hx1:.2f} {hy0 + hl_r:.2f}"
    )
    margin = fw * 0.12
    box = (fx0 + margin, fy0 + fh * 0.06, fx0 + fw - margin, fy0 + fh * 0.94)
    gh = fh * HEIGHT[g[1]]
    stroke_px = S * 0.012
    o = [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{S}" height="{S}" viewBox="0 0 {S} {S}"><defs>'
        f'<linearGradient id="b" x1="0" y1="0" x2="0" y2="1">'
        f'<stop offset="0" stop-color="{mid}"/><stop offset="0.72" stop-color="{bot}"/>'
        f'<stop offset="1" stop-color="{bot}"/></linearGradient>'
        f'<linearGradient id="f" x1="0" y1="0" x2="0" y2="1">'
        f'<stop offset="0" stop-color="{top}"/><stop offset="1" stop-color="{mid}"/></linearGradient>'
        f"</defs>"
        f'<rect x="0" y="0" width="{S}" height="{S}" rx="{r:.2f}" fill="url(#b)"/>'
        f'<rect x="{fx0:.2f}" y="{fy0:.2f}" width="{fw:.2f}" height="{fh:.2f}" rx="{rf:.2f}" fill="url(#f)"/>'
        f'<path d="{hl_path}" fill="none" stroke="#FFFFFF" stroke-width="{hl_sw:.2f}" '
        f'stroke-linecap="round" opacity="0.36"/>'
        f'<g fill="{INK}" stroke="{INK}" stroke-linejoin="round" stroke-linecap="round">'
        f"{place(GLYPHS[g], box, gh, stroke_px)}</g>"
    ]
    kind = state.rpartition("-")[2]
    if kind in BADGE:
        o.append(badge_svg(S, kind))
    o.append("</svg>\n")
    return "".join(o)


def rgb(c, alpha=1.0):
    return tuple(int(c[i : i + 2], 16) / 255 for i in (1, 3, 5)) + (alpha,)


def rgb255(c):
    return tuple(int(c[i : i + 2], 16) for i in (1, 3, 5))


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


def gradient(y0, y1, stops):
    g = cairo.LinearGradient(0, y0, 0, y1)
    for pos, col in stops:
        g.add_color_stop_rgb(pos, *rgb(col)[:3])
    return g


def fill(cr, source):
    cr.set_source_rgba(*source) if isinstance(source, tuple) else cr.set_source(source)
    cr.fill()


def image(surface):
    b = io.BytesIO()
    surface.write_to_png(b)
    return Image.open(io.BytesIO(b.getvalue())).convert("RGBA")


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


def fit_axis(edges, scale, offset, half, centre, mirror):
    """Piecewise-linear map from font to device position snapping stems and extremes to whole pixels."""
    marks = [(p * scale + offset, side) for p, side in edges]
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


# Hand-crafted 100 % hard-edge pixel-exact white glyphs for 16 px and 20 px: (top_row, left_col, rows).
# 16 px EN, 中, あ match the user-approved crisp prototypes verbatim; all others match their weight and clarity.
PIXEL_GLYPHS = {
    (16, "EN"): (
        4,
        2,
        (
            "#####..#...#",
            "#......##..#",
            "#......##..#",
            "####...#.#.#",
            "#......#..##",
            "#......#..##",
            "#####..#...#",
        ),
    ),
    (16, "中"): (
        2,
        3,
        (
            "....##....",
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
        2,
        (
            "....#.......",
            ".########...",
            "....#.......",
            "....#.......",
            "..########..",
            ".#..#..#..#.",
            "#...#.#....#",
            "#...##.....#",
            "#..#.#....#.",
            ".##....###..",
        ),
    ),
    (16, "ア"): (
        2,
        3,
        (
            "##########",
            "##########",
            "....##..##",
            "....##.##.",
            "....##....",
            "....##....",
            "...##.....",
            "...##.....",
            "..##......",
            ".##.......",
        ),
    ),
    (16, "a"): (
        3,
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
        3,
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
            "##......##",
        ),
    ),
    (20, "EN"): (
        4,
        2,
        (
            "#######..##...##",
            "#######..###..##",
            "##.......###..##",
            "##.......####.##",
            "######...##.####",
            "##.......##..###",
            "##.......##..###",
            "#######..##...##",
            "#######..##...##",
        ),
    ),
    (20, "中"): (
        2,
        3,
        (
            "......##......",
            "......##......",
            "##############",
            "##############",
            "##....##....##",
            "##....##....##",
            "##....##....##",
            "##############",
            "##############",
            "......##......",
            "......##......",
            "......##......",
            "......##......",
        ),
    ),
    (20, "あ"): (
        2,
        3,
        (
            ".....##.......",
            ".###########..",
            ".###########..",
            ".....##.......",
            "...########...",
            ".##..##..###..",
            "##...##.#..##.",
            "##..##.#....##",
            "##..###.....##",
            "##..##......##",
            ".##.###....##.",
            "..###....###..",
        ),
    ),
    (20, "ア"): (
        2,
        4,
        (
            "############",
            "############",
            ".....##...##",
            ".....##..##.",
            ".....##.##..",
            ".....##.....",
            ".....##.....",
            ".....##.....",
            "....##......",
            "....##......",
            "...##.......",
            "..##........",
            ".##.........",
        ),
    ),
    (20, "a"): (
        3,
        5,
        (
            "..######..",
            ".########.",
            "........##",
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
        3,
        4,
        (
            ".....##.....",
            "....####....",
            "...######...",
            "...##..##...",
            "..##....##..",
            "..##....##..",
            ".##########.",
            ".##########.",
            ".##......##.",
            "##........##",
            "##........##",
        ),
    ),
}

# Crisp whole-pixel corner status badges for 16 px and 20 px: (top_row, left_col, rows).
# 'W' = white rim / symbol, 'B' = badge colour, '_' = erase to transparent, '.' = keep tile/glyph underneath.
PIXEL_BADGES = {
    (16, "wait"): (
        9,
        7,
        (
            "..WWWWW..",
            ".WBBBBBW.",
            "WBBBBBBBW",
            "WBWBWBWBW",
            "WBBBBBBBW",
            ".WBBBBBW_",
            "..WWWWW__",
        ),
    ),
    (16, "off"): (
        7,
        9,
        (
            ".WWWWW.",
            "WBBBBBW",
            "WBBWBBW",
            "WBBWBBW",
            "WBBWBBW",
            "WBBBBBW",
            "WBBWBBW",
            "WBBBBBW",
            ".WWWWW.",
        ),
    ),
    (20, "wait"): (
        11,
        11,
        (
            "..WWWWW..",
            ".WBBBBBW.",
            "WBBBBBBBW",
            "WBBBBBBBW",
            "WBWBWBWBW",
            "WBBBBBBBW",
            "WBBBBBBBW",
            ".WBBBBBW.",
            "..WWWWW..",
        ),
    ),
    (20, "off"): (
        10,
        10,
        (
            "..WWWWWW..",
            ".WBBBBBBW.",
            "WBBBWWBBBW",
            "WBBBWWBBBW",
            "WBBBWWBBBW",
            "WBBBBBBBBW",
            "WBBBWWBBBW",
            "WBBBWWBBBW",
            ".WBBBBBBW.",
            "..WWWWWW..",
        ),
    ),
}


def pixel_exact_layers(S, state):
    """100 % hard-edge whole-pixel Plump Candy Keycap for 16 px and 20 px."""
    lang, (_, text) = STATES[state]
    _, _, flat, bot = PALETTE[lang]
    face_rgba = (*rgb255(flat), 255)
    bevel_rgba = (*rgb255(bot), 255)
    white_rgba = (255, 255, 255, 255)

    _, _, _, fy1 = layout(S)
    px = np.zeros((S, S, 4), dtype=np.uint8)
    px[:fy1, :] = face_rgba
    px[fy1:, :] = bevel_rgba

    # Crisp symmetric rounded corner cutouts (no partial alpha).
    if S == 16:
        cutouts = ((0, 0), (0, 15), (15, 0), (15, 15))
    else:  # 20 px: 2-1 crisp corner cutouts
        cutouts = (
            (0, 0),
            (0, 1),
            (1, 0),
            (0, 18),
            (0, 19),
            (1, 19),
            (18, 0),
            (19, 0),
            (19, 1),
            (18, 19),
            (19, 18),
            (19, 19),
        )
    for y, x in cutouts:
        px[y, x] = (0, 0, 0, 0)

    # Pixel-exact pure white glyph (nudged 1 px up-left on badged 16 px states so it stays legible beside the badge).
    kind = state.rpartition("-")[2]
    top_y, left_x, rows = PIXEL_GLYPHS[(S, text)]
    if S == 16 and kind in BADGE:
        top_y -= 1
        left_x -= 1
    glyph_cov = np.zeros((S, S), dtype=int)
    for dy, r in enumerate(rows):
        for dx, ch in enumerate(r):
            if ch == "#":
                glyph_cov[top_y + dy, left_x + dx] = 255
                px[top_y + dy, left_x + dx] = white_rgba

    # Crisp corner status badge for -wait / -off.
    badge_px = np.zeros((S, S), dtype=bool)
    if kind in BADGE:
        by, bx, brows = PIXEL_BADGES[(S, kind)]
        b_rgba = (*rgb255(BADGE[kind]), 255)
        for dy, r in enumerate(brows):
            for dx, ch in enumerate(r):
                if ch == "W":
                    px[by + dy, bx + dx] = white_rgba
                    badge_px[by + dy, bx + dx] = True
                elif ch == "B":
                    px[by + dy, bx + dx] = b_rgba
                    badge_px[by + dy, bx + dx] = True
                elif ch == "_":
                    px[by + dy, bx + dx] = (0, 0, 0, 0)
                    badge_px[by + dy, bx + dx] = True

    # Leave out nudged badged glyphs from the tile-center symmetry mask.
    skip = badge_px | (
        (glyph_cov > 0) & ((text not in SYMMETRIC) or (S == 16 and kind in BADGE))
    )
    return Image.fromarray(px, "RGBA"), skip, glyph_cov, badge_px


def glyph_alpha(S, state):
    """Grid-fitted glyph coverage for S >= 22 px: stems/extremes on whole pixels, centred, 中/A mirror-exact."""
    _, g = STATES[state]
    x0, x1, y0, y1 = layout(S)
    fw, fh = x1 - x0, y1 - y0
    margin = max(2, round(fw * 0.12))
    box = (x0 + margin, y0 + fh * 0.06, x1 - margin, y1 - fh * 0.06)
    s, tx, ty = fit(GLYPHS[g], box, fh * HEIGHT[g[1]])
    sw = S * 0.012 if S >= 28 else 0.0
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
    """Draws the Plump Candy Keycap at S px. Returns (image, symmetry_skip_mask, glyph_cov, badge_mask)."""
    if S in PIXEL_EXACT_SIZES:
        return pixel_exact_layers(S, state)

    lang, (_, text) = STATES[state]
    top, mid, _, bot = PALETTE[lang]
    r, rim, bevel = grid(S)
    x0, x1, y0, y1 = layout(S)
    rf = max(2, r - rim)

    surface = cairo.ImageSurface(cairo.FORMAT_ARGB32, S, S)
    cr = cairo.Context(surface)
    # Outer plump candy body + deeper bottom bevel.
    rounded(cr, 0, 0, S, S, r)
    if rim > 0:
        fill(cr, gradient(0, S, ((0.0, mid), (0.72, bot), (1.0, bot))))
    else:
        fill(cr, rgb(bot))

    # Top candy face with subtle vertical gradient.
    rounded(cr, x0, y0, x1, y1, rf)
    fill(cr, gradient(y0, y1, ((0.0, top), (1.0, mid))))

    # Subtle glossy top highlight arc for 28+ px (symmetric).
    if S >= 28:
        hl_in = max(1.5, S * 0.045)
        hl_sw = max(1.0, S * 0.036)
        hl_r = max(rf - hl_in, 1.0)
        hx0, hx1, hy0 = x0 + hl_in, x1 - hl_in, y0 + hl_in
        cr.new_path()
        cr.arc(hx0 + hl_r, hy0 + hl_r, hl_r, pi, 1.5 * pi)
        cr.line_to(hx1 - hl_r, hy0)
        cr.arc(hx1 - hl_r, hy0 + hl_r, hl_r, 1.5 * pi, 2 * pi)
        cr.set_source_rgba(1, 1, 1, 0.36)
        cr.set_line_width(hl_sw)
        cr.set_line_cap(cairo.LINE_CAP_ROUND)
        cr.stroke()

    im = image(surface)
    # Guarantee exact left-right symmetry on the tile (Cairo's corner AA can differ by 1 LSB).
    px = np.asarray(im).copy()
    px[:, S - S // 2 :] = px[:, : S // 2][:, ::-1]
    im = Image.fromarray(px, "RGBA")

    glyph_cov = glyph_alpha(S, state)
    ink = Image.new("RGBA", (S, S), INK)
    ink.putalpha(Image.fromarray(glyph_cov.astype(np.uint8)))
    im.alpha_composite(ink)

    badge = Image.new("RGBA", (S, S))
    kind_badge = state.rpartition("-")[2]
    if kind_badge in BADGE:
        bsurf = cairo.ImageSurface(cairo.FORMAT_ARGB32, S, S)
        bcr = cairo.Context(bsurf)
        br = max(S * 0.24, 5.0)
        brim = max(1, round(S / 22)) if S < 48 else round(S * 0.045)
        c = S - br - 0.2
        bcr.arc(c, c, br, 0, 2 * pi)
        fill(bcr, rgb("#FFFFFF"))
        bcr.arc(c, c, br - brim, 0, 2 * pi)
        fill(bcr, rgb(BADGE[kind_badge]))
        inner = br - brim
        if kind_badge == "wait":
            dot = max(1, round(inner * 0.34))
            pitch = max(dot + 1, round(inner * 0.50))
            x = y = round(c - dot / 2)
            for dx in (-pitch, 0, pitch):
                bcr.rectangle(x + dx, y, dot, dot)
        else:
            w, h = max(1, round(inner * 0.36)), inner * 1.38
            x, top_y = round(c - w / 2), round(c - h / 2)
            bar = round(h * 0.60)
            bcr.rectangle(x, top_y, w, bar)
            bcr.rectangle(x, max(round(c + h / 2 - w), top_y + bar + 1), w, w)
        fill(bcr, rgb("#FFFFFF"))
        badge = image(bsurf)
        im.alpha_composite(badge)

    badge_px = np.asarray(badge)[..., 3] > 0
    skip = badge_px | ((glyph_cov > 0) & (text not in SYMMETRIC))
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
# (S >= 28, S in 22..24, S in 16..20 where pixel-snapping intentionally drops corner/glyph AA).
DESIGN = {True: 0.14, False: 0.09}


def check(S, state, im):
    """Checks that im matches build.py, is symmetric, zero-blur at 16/20 px, centred, and faithful to scalable."""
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

    if S in PIXEL_EXACT_SIZES:
        alpha = px[..., 3]
        if ((alpha > 0) & (alpha < 255)).any():
            problems.append("has semi-transparent pixels at pixel-exact size")
        if ((glyph_cov > 0) & (glyph_cov < 255)).any():
            problems.append("glyph has anti-aliased pixels at pixel-exact size")

    x0, x1, y0, y1 = layout(S)
    g = glyph_cov * ~badge_px
    cols = np.nonzero(g.any(axis=0))[0]
    if not badge_px.any():
        lm, rm = int(cols[0] - x0), int(x1 - 1 - cols[-1])
        # Allow 1 px parity difference only for odd-width glyphs on even-width faces (e.g. 16 px あ).
        allowed = 1 if (S in PIXEL_EXACT_SIZES and text not in SYMMETRIC) else 0
        if abs(lm - rm) > allowed:
            problems.append(f"glyph margins {lm} left, {rm} right")
    if text in SYMMETRIC:
        if badge_px.any() and S == 16:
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
    """The key's colours for C++: the switch popup's pill takes them (#476)."""
    hex_ = lambda c: "0x" + c[1:].lower()
    cases = "".join(
        f'  if (icon == "{state}") return {hex_(PALETTE[lang][2])};\n'
        for state, (lang, _) in STATES.items()
    )
    return f"""// SebType's tray key (Plump Candy Keycap, #855): its face colours, for the switch popup's pill's border (#476). Written by
// pc/icons/build.py from its own: change them there.
#pragma once

#include <cstdint>
#include <string_view>

namespace sebtype::keycap {{

// The face colour of the tray key pc/icons/<size>/<icon>.png: its language's, grey while not ready;
// else the Picnic outline.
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
    if KEYCAP_H.read_text() != keycap_header():
        bad.append(f"{KEYCAP_H.name}: not written from these colours")
    print(
        "\n".join(bad)
        or f"{len(STATES) * len(SIZES)} drawings grid-fitted, symmetric and like the scalable drawing"
    )
    sys.exit(1 if bad else 0)
