#!/usr/bin/env python3
"""Writes SebType's tray icons ("Picnic Keycap", #63 / #863): pc/icons/<size>/<state>.png,
pc/icons/scalable/<state>.svg, and core/include/sebtype/keycap.h.

ONE single vector master (keycap_svg(48, ...), written as pc/icons/scalable/<state>.svg) produces EVERY
tray size (16 to 66 px, SIZES), guaranteeing 100 % identical silhouette, proportions, blush cheeks, skirt,
palette, and character letterforms across every resolution:
- Full-canvas tapered 3D Picnic keycap with warm cocoa outline (#5B331C), vibrant pastel-candy 3D skirt
  (lavender EN, sakura pink ZH, honey mango JA, warm stone grey), raised softly language-tinted cream face
  with a subtle bevel lip, soft rosy oval blush cheeks, glossy upper-left shine, lower-left skirt glint,
  and dark warm-cocoa glyphs from ONE fixed font weight: Noto Sans CJK Black (wght=900) for 中 あ ア and
  Nunito ExtraBold for EN a A (both OFL).
- Every PNG size S is rendered directly from that exact 48 px vector master at 8x supersampling (8S x 8S)
  and downsampled to S x S with premultiplied-alpha Lanczos (zero halo, natural subtle edge crispness,
  exact left-right symmetry on the keycap body and symmetric glyphs 中 / A).
- For -wait and -off states, the round badge circle uses the exact same proportional vector geometry at
  every size, with crisp whole-pixel white ellipsis dots / '!' centered inside the circle at <= 24 px so
  the tiny badge symbol stays legible without changing the icon's style.

check() fails the build on any PNG, scalable SVG, or keycap.h that doesn't match build.py, isn't left-right
symmetric, breaks mirror-exactness on 中/A, or strays from the scalable 48 px vector drawing. Needs
fontTools, Pillow, pycairo, CairoSVG and numpy. Set SEBTYPE_NOTO_CJK to override the default Fedora
NotoSansCJK-VF.ttc path.
"""

import io
import os
import sys
from math import pi
from pathlib import Path

import cairo
import cairosvg
import numpy as np
from fontTools.pens.boundsPen import BoundsPen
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


# Single unified Picnic Keycap palette across ALL sizes (16 to 66 px and scalable):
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
SYMMETRIC = {"中", "A"}  # mirror-exact glyphs
GLYPHS = {g: glyph(FONTS[g[0]], g[1]) for _, g in STATES.values()}

# Glyph ink height as a share of the face's inner height (fixed across all sizes).
HEIGHT = {"中": 0.78, "あ": 0.78, "ア": 0.76, "EN": 0.63, "A": 0.66, "a": 0.62}

# Windows' small icon at 100 % to 400 % (16 to 64 by 4, 48 and 56) and a 22 px Linux tray at 100 % to 300 %
# (22, 28, 33, 39, 44, 55, 66), so neither scales one (#441).
SIZES = (16, 20, 22, 24, 28, 32, 33, 36, 39, 40, 44, 48, 55, 56, 64, 66)
SUPERSAMPLE = 8


def params(S):
    """Single-master vector keycap proportions: (outline_bw, bottom_skirt, side_inset, lip, corner_r, taper_t)."""
    return (
        S * 0.044,
        S * 0.20,
        S * 0.082,
        S * 0.042,
        S * 0.23,
        S * 0.055,
    )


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
    r = S * 0.255
    rim = S * 0.044
    cx, cy = S - r - 0.2 * (S / 48), S - r - 0.2 * (S / 48)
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


def keycap_svg(
    S, lang, g, state="", include_accents=True, include_badge=True, include_glyph=True
):
    """48 px single-master vector Picnic Keycap (written to scalable/<state>.svg and rasterised for every size)."""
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
    ]
    if include_accents:
        o.append(
            f'<ellipse cx="{k0 + S * 0.10:.2f}" cy="{ky1 - side * 0.45:.2f}" '
            f'rx="{S * 0.038:.2f}" ry="{S * 0.058:.2f}" fill="#FFFFFF" opacity="0.38"/>'
        )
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
    if include_glyph:
        margin_x, margin_y = fw * 0.12, fh * 0.06
        box = (fx0 + margin_x, fy0 + margin_y, fx1 - margin_x, fy1_in - margin_y)
        gh = fh * HEIGHT[g[1]]
        ink = GREY_INK if lang == "grey" else INK
        o.append(
            f'<g fill="{ink}" stroke="{ink}" stroke-linejoin="round" stroke-linecap="round">'
            f"{place(GLYPHS[g], box, gh, S * 0.014)}</g>"
        )
    kind = state.rpartition("-")[2]
    if include_badge and kind in BADGE:
        o.append(badge_svg(S, kind))
    o.append("</svg>\n")
    return "".join(o)


def accents_svg(S):
    """Upper-left face shine and lower-left skirt glint alone (used for symmetry masking)."""
    bw, side, inset_x, lip, _, _ = params(S)
    k0, k1, ky0, ky1 = bw, S - bw, bw, S - bw
    fx0, fx1, fy0, fy1 = k0 + inset_x, k1 - inset_x, ky0, ky1 - side
    fw, fh = fx1 - fx0, fy1 - lip - fy0
    scx, scy = fx0 + fw * 0.14, fy0 + fh * 0.16
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{S}" height="{S}" viewBox="0 0 {S} {S}">'
        f'<ellipse cx="{k0 + S * 0.10:.2f}" cy="{ky1 - side * 0.45:.2f}" '
        f'rx="{S * 0.038:.2f}" ry="{S * 0.058:.2f}" fill="#FFFFFF" opacity="0.38"/>'
        f'<ellipse cx="{scx:.2f}" cy="{scy:.2f}" rx="{S * 0.052:.2f}" ry="{S * 0.028:.2f}" '
        f'fill="#FFFFFF" opacity="0.72" transform="rotate(-32 {scx:.2f} {scy:.2f})"/>'
        f"</svg>\n"
    )


def glyph_only_svg(S, lang, g):
    """Glyph alone (used for symmetry masking)."""
    bw, side, inset_x, lip, _, _ = params(S)
    k0, k1, ky0, ky1 = bw, S - bw, bw, S - bw
    fx0, fx1, fy0, fy1 = k0 + inset_x, k1 - inset_x, ky0, ky1 - side
    fw, fh = fx1 - fx0, fy1 - lip - fy0
    margin_x, margin_y = fw * 0.12, fh * 0.06
    box = (fx0 + margin_x, fy0 + margin_y, fx1 - margin_x, fy1 - lip - margin_y)
    gh = fh * HEIGHT[g[1]]
    ink = GREY_INK if lang == "grey" else INK
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{S}" height="{S}" viewBox="0 0 {S} {S}">'
        f'<g fill="{ink}" stroke="{ink}" stroke-linejoin="round" stroke-linecap="round">'
        f"{place(GLYPHS[g], box, gh, S * 0.014)}</g></svg>\n"
    )


def rgb(c, alpha=1.0):
    return tuple(int(c[i : i + 2], 16) / 255 for i in (1, 3, 5)) + (alpha,)


def fill(cr, source):
    cr.set_source_rgba(*source) if isinstance(source, tuple) else cr.set_source(source)
    cr.fill()


def rounded(cr, x0, y0, x1, y1, r):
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


def image(surface):
    b = io.BytesIO()
    surface.write_to_png(b)
    return Image.open(io.BytesIO(b.getvalue())).convert("RGBA")


def premul_resize(im, S, resample):
    """Premultiplied-alpha resize with clamping to [0, alpha] so Lanczos never introduces edge halos."""
    a = np.asarray(im.convert("RGBA"), dtype=np.float32)
    alpha = a[..., 3:4] / 255.0
    pm = np.concatenate([a[..., :3] * alpha, a[..., 3:4]], axis=-1)
    chs = [
        np.asarray(
            Image.fromarray(pm[..., i], mode="F").resize((S, S), resample),
            dtype=np.float32,
        )
        for i in range(4)
    ]
    out_a = np.clip(chs[3], 0.0, 255.0)
    out = np.zeros((S, S, 4), dtype=np.uint8)
    mask = out_a > 0.5
    for i in range(3):
        c = np.where(
            mask, np.clip(chs[i], 0.0, out_a) * 255.0 / np.maximum(out_a, 1e-6), 0.0
        )
        out[..., i] = np.round(np.clip(c, 0.0, 255.0)).astype(np.uint8)
    out[..., 3] = np.round(out_a).astype(np.uint8)
    return Image.fromarray(out, "RGBA")


def render_svg_ss(svg_str, S, resample=Image.Resampling.LANCZOS):
    """Render an SVG string at SUPERSAMPLE * S and premultiplied-alpha downsample to S x S."""
    png = cairosvg.svg2png(
        bytestring=svg_str.encode(),
        output_width=S * SUPERSAMPLE,
        output_height=S * SUPERSAMPLE,
    )
    return premul_resize(Image.open(io.BytesIO(png)), S, resample)


def badge_layer(S, kind):
    """Exact proportional badge circle matching 48 px SVG, with crisp whole-pixel white dots / '!'
    at <= 24 px so the tiny badge symbol stays sharp without changing the icon's style."""
    r = S * 0.255
    rim = S * 0.044
    cx = cy = S - r - 0.2 * (S / 48)
    if S <= 24:
        # Align badge center to pixel center so solid badge fill wraps the 1 px symbol symmetrically.
        cx = cy = round(cx - 0.5) + 0.5
        rim = max(0.85, rim)
    inner = r - rim

    n = SUPERSAMPLE
    surf = cairo.ImageSurface(cairo.FORMAT_ARGB32, S * n, S * n)
    cr = cairo.Context(surf)
    cr.scale(n, n)
    cr.arc(cx, cy, r, 0, 2 * pi)
    fill(cr, rgb(BADGE_RIM))
    cr.arc(cx, cy, inner, 0, 2 * pi)
    fill(cr, rgb(BADGE[kind]))
    if S > 24:
        if kind == "wait":
            d = inner * 0.48
            dr = max(inner * 0.16, 0.55)
            for dx in (-d, 0, d):
                cr.arc(cx + dx, cy, dr, 0, 2 * pi)
                fill(cr, rgb("#FFFFFF"))
        else:
            w, h = inner * 0.34, inner * 1.38
            rounded(
                cr, cx - w / 2, cy - h / 2, cx + w / 2, cy - h / 2 + h * 0.60, w / 2
            )
            fill(cr, rgb("#FFFFFF"))
            cr.arc(cx, cy + h / 2 - w / 2, w / 2, 0, 2 * pi)
            fill(cr, rgb("#FFFFFF"))
    im = premul_resize(image(surf), S, Image.Resampling.BOX)

    if S <= 24:
        px = np.asarray(im).copy()
        ic = int(round(cx - 0.5))
        if kind == "wait":
            for dx in (-2, 0, 2):
                px[ic, ic + dx] = (255, 255, 255, 255)
        else:
            bar = 2 if S <= 16 else 3
            top_y = ic - (bar + 2) // 2
            for dy in range(bar):
                px[top_y + dy, ic] = (255, 255, 255, 255)
            px[top_y + bar + 1, ic] = (255, 255, 255, 255)
        im = Image.fromarray(px, "RGBA")
    return im


def layers(S, state):
    """Renders the single 48 px vector master at S px via 8x supersampled premultiplied Lanczos.
    Returns (image, symmetry_skip_mask, glyph_mask, badge_mask)."""
    lang, g = STATES[state]
    _, text = g
    # Render symmetric base (keycap + blush + glyph) from the exact 48 px master with 8x Lanczos.
    base_svg = keycap_svg(
        48, lang, g, state, include_accents=False, include_badge=False
    )
    im = render_svg_ss(base_svg, S, Image.Resampling.LANCZOS)

    # Identify glyph footprint and asymmetric accent footprint so we can guarantee exact 0-LSB symmetry
    # on the keycap body (and on symmetric glyphs 中 / A) without altering asymmetric glyphs.
    glyph_im = render_svg_ss(glyph_only_svg(48, lang, g), S, Image.Resampling.BOX)
    glyph_px = np.asarray(glyph_im)[..., 3] > 0

    px = np.asarray(im).copy()
    if text in SYMMETRIC:
        # Mirror left half to right half for exact 0-LSB symmetry on both keycap body and 中 / A.
        px[:, S - S // 2 :] = px[:, : S // 2][:, ::-1]
    else:
        # Mirror only pixels outside the asymmetric glyph footprint (and its mirror) so Lanczos's
        # crisp glyph-on-face edge contrast is preserved untouched while the keycap body is exact.
        body_only = ~glyph_px & ~glyph_px[:, ::-1]
        mirrored = px[:, ::-1]
        half = np.zeros((S, S), dtype=bool)
        half[:, S - S // 2 :] = True
        px[body_only & half] = mirrored[body_only & half]
    im = Image.fromarray(px, "RGBA")

    accents = render_svg_ss(accents_svg(48), S, Image.Resampling.BOX)
    im.alpha_composite(accents)
    accent_px = np.asarray(accents)[..., 3] > 0

    badge = Image.new("RGBA", (S, S))
    kind_badge = state.rpartition("-")[2]
    if kind_badge in BADGE:
        badge = badge_layer(S, kind_badge)
        im.alpha_composite(badge)
    badge_px = np.asarray(badge)[..., 3] > 0

    skip = accent_px | badge_px | (glyph_px & (text not in SYMMETRIC))
    return im, skip, glyph_px, badge_px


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
# ultra-tight across ALL sizes because every PNG comes straight from the exact same 48 px vector master!
DESIGN = {True: 0.04, False: 0.02}


def check(S, state, im):
    """Checks that im matches build.py, is left-right symmetric (body + 中/A), and matches scalable/*.svg."""
    drawn, skip, _, _ = layers(S, state)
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
        or f"{len(STATES) * len(SIZES)} drawings rendered from the single scalable master and verified"
    )
    sys.exit(1 if bad else 0)
