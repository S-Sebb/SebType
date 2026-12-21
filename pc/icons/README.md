# Tray icons

SebType's input-method status icons ("Set E" Picnic sticker keycaps, #63 / #863): EN for the US layout, 中, あ, ア,
and **a** in the English mode of Chinese or Japanese, which becomes **A** while Caps Lock is on.

`<size>/<state>.png`, `scalable/<state>.svg`, and `core/include/sebtype/keycap.h` come from `build.py` (needs
Pillow, `fontTools`, pycairo, CairoSVG, numpy and the Noto Sans CJK VF fonts; set `SEBTYPE_NOTO_CJK` to override
the default Fedora font path):

```sh
python3 pc/icons/build.py
```

`scalable/<state>.svg`, the 48 px Picnic sticker keycap drawing, is the design: a warm cream die-cut sticker
border (`#FFF8E8`), warm Picnic cocoa outline (`#5B331C`), tapered 3D pastel keycap skirt (lavender for EN,
sakura pink for Chinese, honey mango for Japanese, warm stone grey when not ready), raised warm-cream face with
a biscuit lip (`#F2DCC4`), rosy blush cheeks (`#F2899E`), glossy highlight, and dark warm-cocoa glyphs.

Each size in `build.py`'s `SIZES` (16 to 66 px: Windows' small icon at 100–400 % and a 22 px Linux tray at
100–300 %) is drawn directly at its own pixel size, never scaled from another (#275, #441):
- **16 px and 20 px** are 100 % hard-edge whole-pixel Picnic keycaps (zero anti-alias blur): tapered 1 px warm
  cocoa outline, vibrant 3D colored skirt and side walls, softly language-tinted pastel-cream face for instant
  color recognition on small taskbars (with rosy 2×1 blush cheeks and biscuit lip at 20 px; blush omitted at
  16 px to avoid crowding), hand-crafted pixel-exact dark cocoa glyphs, and crisp rounded corner status badges
  for `-wait` / `-off`.
- **22 px and 24 px** are full-bleed grid-fitted Picnic keycaps (omitting the outer sticker border and drop
  shadow so the face and glyphs stay spacious and crisp on 100 % Linux and 150 % Windows taskbars), with warm
  cocoa outer/face outlines, tapered 3D skirt, biscuit lip, soft rosy cheek ovals, and crisp glyphs (including
  a hand-tuned crisp pixel bitmap for `あ` so its enclosed counters never muddy).
- **28 to 66 px** draw the full Set E Picnic sticker keycap with cream sticker border, drop shadow (hard at
  28 px, soft from 32 px), glossy top-left shine, lower-left skirt glint (32+ px), blush (soft cheeks at 28 px,
  two slanted `//` dashes a side from 32 px), and grid-fitted font outlines (stems, bars and extremes moved onto
  whole pixels, `中` and `A` mirror-exact, every glyph centred in the face to the pixel).

The build (`--check`) fails if:
- any `<size>/<state>.png`, `scalable/<state>.svg`, or `core/include/sebtype/keycap.h` doesn't match what
  `build.py` draws;
- a PNG isn't left-right symmetric (leaving out shine, glint, blush, badge, asymmetric glyphs, and nudged
  badged glyphs at 16/20 px);
- a 16 px or 20 px PNG has any semi-transparent or anti-aliased pixels on the keycap or glyph;
- a 22+ px PNG has a blended pixel where the key's straight edges meet (the face's side outline meeting the
  cream face, the top center, or the bottom center when unbadged), i.e. an edge off the pixel grid;
- an unbadged glyph has unequal left/right margins inside the face, or `中` or `A` isn't its own mirror image;
- a PNG strays from the scalable 48 px drawing at its size: both blurred by a pixel, their premultiplied pixels
  more than 9 % apart on average at 28+ px (17 % up to 24 px, where the outer sticker border, shadow, and
  16/20 px pastel face tints are tuned for small-tray clarity).

`scalable` is a 48 px vector drawing for any other size. States: `en`, `zh`, `zh-a`, `zh-caps`, `hira`, `kata`,
`ja-a`, `ja-caps`, and while 中文 or 日本語 isn't ready (#275) the key in grey with a badge: `zh-wait` and
`hira-wait` ("…", preparing), `zh-off` and `hira-off` ("!", unavailable).

Linux's RPM installs every size in `/usr/share/sebtype/tray`, which the tray item sends as its pixmaps so the
tray takes the size it draws at (#441), and the menu's icons as `sebtype-<state>` in hicolor
(`linux/CMakeLists.txt`, see `pc/linux/README.md`). Windows packs the PNGs into multi-size `.ico` files via
`windows/make_icons.py` (including the standalone `sebtype-en.dll` EN taskbar icon). The glyphs are outlines
from Noto Sans CJK Black (SIL Open Font License 1.1, Google) and Nunito ExtraBold
([OFL](../../art/fonts/OFL-Nunito.txt)).
