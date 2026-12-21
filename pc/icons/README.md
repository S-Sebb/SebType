# Tray icons

SebType's input-method status icons ("Picnic Keycap", #63 / #863): EN for the US layout, 中, あ, ア,
and **a** in the English mode of Chinese or Japanese, which becomes **A** while Caps Lock is on.

`<size>/<state>.png`, `scalable/<state>.svg`, and `core/include/sebtype/keycap.h` come from `build.py` (needs
Pillow, `fontTools`, pycairo, CairoSVG, numpy and the Noto Sans CJK VF fonts; set `SEBTYPE_NOTO_CJK` to override
the default Fedora font path):

```sh
python3 pc/icons/build.py
```

`scalable/<state>.svg`, the 48 px Picnic Keycap vector drawing, is the single unified design used across every
resolution from 16 px to 66 px:
- **Consistent Picnic keycap silhouette & palette at all sizes**: full-canvas tapered 3D keycap with warm Picnic
  cocoa outline (`#5B331C`), vibrant pastel-candy 3D skirt (lavender for EN, sakura pink for Chinese, honey mango
  for Japanese, warm stone grey when not ready), raised softly language-tinted cream face with a subtle lower
  bevel lip, rosy oval blush cheeks (`#F47E98`), upper-left gloss shine, and dark warm-cocoa glyphs (`#4A2F22`,
  `#6E625C` when not ready).
- **Consistent real-font typography at all sizes**: every glyph at every resolution (16 px through 66 px and
  `scalable`) is drawn directly from the same real font outlines — Noto Sans CJK VF for `中`, `あ`, `ア`
  (optically weight-graded at 16–24 px so enclosed loops stay wide open while preserving identical letterforms)
  and Nunito ExtraBold for `EN`, `a`, `A`. Straight stems, bars, and extremes are snapped onto whole pixels
  (`fit_axis`), `中` and `A` are mirror-exact, curves retain smooth controlled antialiasing, and sizes up to
  24 px apply gentle optical contrast tuning so small taskbar icons stay crisp without diverging in style from
  HiDPI icons.
- **Consistent proportional status badges**: `-wait` ("…", preparing) and `-off` ("!", unavailable) use the same
  warm-cream-rimmed round corner badge at every size, with pixel-centered ellipsis dots so solid badge fill
  cleanly surrounds the dots even at 16–24 px.

Each size in `build.py`'s `SIZES` (16 to 66 px: Windows' small icon at 100–400 % and a 22 px Linux tray at
100–300 %) is drawn directly at its own pixel size, never scaled from another (#275, #441).

The build (`--check`) fails if:
- any `<size>/<state>.png`, `scalable/<state>.svg`, or `core/include/sebtype/keycap.h` doesn't match what
  `build.py` draws;
- a PNG isn't left-right symmetric (leaving out shine, glint, blush, badge, asymmetric glyphs, and nudged
  badged glyphs at `<= 24 px`);
- the outer top or bottom center cocoa outline doesn't sit cleanly on whole opaque pixels;
- an unbadged glyph has unequal left/right margins inside the face, or `中` or `A` isn't its own mirror image
  (when not nudged for a badge at `<= 24 px`);
- a PNG strays from the scalable 48 px drawing at its size: both blurred by a pixel, their premultiplied pixels
  more than 6 % apart on average at 28+ px (10 % up to 24 px).

`scalable` is a 48 px vector drawing for any other size. States: `en`, `zh`, `zh-a`, `zh-caps`, `hira`, `kata`,
`ja-a`, `ja-caps`, and while 中文 or 日本語 isn't ready (#275) the key in grey with a badge: `zh-wait` and
`hira-wait` ("…", preparing), `zh-off` and `hira-off` ("!", unavailable).

Linux's RPM installs every size in `/usr/share/sebtype/tray`, which the tray item sends as its pixmaps so the
tray takes the size it draws at (#441), and the menu's icons as `sebtype-<state>` in hicolor
(`linux/CMakeLists.txt`, see `pc/linux/README.md`). Windows packs the PNGs into multi-size `.ico` files via
`windows/make_icons.py` (including the standalone `sebtype-en.dll` EN taskbar icon). The glyphs are outlines
from Noto Sans CJK VF (SIL Open Font License 1.1, Google) and Nunito ExtraBold
([OFL](../../art/fonts/OFL-Nunito.txt)).
