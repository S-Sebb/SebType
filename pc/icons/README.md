# Tray icons

SebType's input-method status icons ("Picnic Keycap", #63 / #863): EN for the US layout, 中, あ, ア,
and **a** in the English mode of Chinese or Japanese, which becomes **A** while Caps Lock is on.

`<size>/<state>.png`, `scalable/<state>.svg`, `core/include/sebtype/keycap.h`, and `crates/sebtype-core/src/keycap.rs` come from `build.py` (needs
Pillow, `fontTools`, pycairo, CairoSVG, numpy and the Noto Sans CJK VF fonts; set `SEBTYPE_NOTO_CJK` to override
the default Fedora font path):

```sh
python3 pc/icons/build.py
```

`scalable/<state>.svg` (the 48 px vector Picnic Keycap) is the single master drawing for every tray size from
16 px to 66 px:
- **100 % identical design across all resolutions**: full-canvas tapered 3D Picnic keycap with warm cocoa outline
  (`#5B331C`), vibrant pastel-candy 3D skirt (lavender for EN, sakura pink for Chinese, honey mango for Japanese,
  warm stone grey when not ready), raised softly language-tinted cream face with a subtle lower bevel lip, soft
  rosy oval blush cheeks (`#F47E98`), glossy upper-left shine, lower-left skirt glint, and deep warm-cocoa glyphs
  (`#43271A`, `#645852` when not ready) from ONE fixed font weight: Noto Sans CJK (`wght=850`, zero bloat stroke
  so `あ`'s counters stay open) for `中`, `あ`, `ア`, and Nunito ExtraBold (with clean `+20` unit E–N spacing)
  for `EN`, `a`, `A`.
- **Crisp single-master rasterisation**: every PNG size `S` in `SIZES` (16 to 66 px: Windows' small icon at
  100–400 % and a 22 px Linux tray at 100–300 %) is rendered directly from the 48 px vector master at 8×
  supersampling (`8S × 8S`) and downsampled to `S × S` with premultiplied-alpha Lanczos (zero edge halo, exact
  0-LSB left-right symmetry on the keycap body and symmetric glyphs `中` / `A`). At `<= 24 px`, a smooth optical
  alpha contrast curve tightens stroke cores and outer edges so 16/20 px Windows tray icons stay razor-sharp
  without altering letterforms or proportions.
- **Crisp small-tray status badges**: `-wait` ("…", preparing) and `-off` ("!", unavailable) use the exact same
  proportional warm-cream-rimmed round badge circle at every size, with crisp pixel-centered white `…` dots or
  `!` inside the circle at `<= 24 px` so the tiny badge symbol stays legible without changing the icon style.

The build (`--check`) fails if:
- any `<size>/<state>.png`, `scalable/<state>.svg`, `core/include/sebtype/keycap.h`, or `crates/sebtype-core/src/keycap.rs` doesn't match what
  `build.py` draws;
- a PNG isn't left-right symmetric (leaving out the asymmetric shine, glint, status badge, and asymmetric glyphs;
  `中` and `A` are mirror-exact);
- a PNG strays from the scalable 48 px drawing at its size: both blurred by a pixel, their premultiplied pixels
  more than 2 % apart on average at 28+ px (5 % up to 24 px).

`scalable` is a 48 px vector drawing for any other size. States: `en`, `zh`, `zh-a`, `zh-caps`, `hira`, `kata`,
`ja-a`, `ja-caps`, and while 中文 or 日本語 isn't ready (#275) the key in grey with a badge: `zh-wait` and
`hira-wait` ("…", preparing), `zh-off` and `hira-off` ("!", unavailable).

Linux's RPM installs every size in `/usr/share/sebtype/tray`, which the tray item sends as its pixmaps so the
tray takes the size it draws at (#441), and the menu's icons as `sebtype-<state>` in hicolor
(`linux/CMakeLists.txt`, see `pc/linux/README.md`). Windows packs the PNGs into multi-size `.ico` files via
`windows/make_icons.py` (including the standalone `sebtype-en.dll` EN taskbar icon). The glyphs are outlines
from Noto Sans CJK VF (SIL Open Font License 1.1, Google) and Nunito ExtraBold
([OFL](../../art/fonts/OFL-Nunito.txt)).
