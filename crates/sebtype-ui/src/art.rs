//! Uniform Picnic pixel-art icon bank (snapped to exact integer physical pixels via
//! [`display_scale`]), tiled checkered picnic cloth, and SebType's pixel pig mascot.

use std::cell::Cell;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};

use rune::{El, ImageCache, ImageFilter, Pixels, el};

/// Raw PNG bytes of SebType's 192×192 round pig mascot icon (shared with Linux setup launcher).
pub const MASCOT_PNG: &[u8] = include_bytes!("../assets/mascot.png");
/// Pre-filtered 76×76 Lanczos downsample for the 38pt desktop title bar (1:1 at 2×, clean 2:1 at 1×).
const MASCOT_SMALL_PNG: &[u8] = include_bytes!("../assets/mascot-76.png");
/// Raw PNG bytes of SebType's 79×80 pixel pig shown inside the Picnic candidate window preview.
pub const PIG_SAMPLE_PNG: &[u8] = include_bytes!("../assets/pig.png");

static DISPLAY_SCALE: AtomicU32 = AtomicU32::new(1.0f32.to_bits());
thread_local! {
    static THREAD_DISPLAY_SCALE: Cell<Option<f32>> = const { Cell::new(None) };
}

/// Records the active window display scale factor (e.g. `1.0`, `1.25`, `1.5`, `2.0`) so
/// [`Sprite::view`] snaps every pixel-art icon to an exact integer physical pixel multiple.
pub fn set_display_scale(scale: f32) {
    let clamped = if scale.is_finite() && scale >= 1.0 {
        scale
    } else {
        1.0
    };
    THREAD_DISPLAY_SCALE.with(|cell| cell.set(Some(clamped)));
    DISPLAY_SCALE.store(clamped.to_bits(), Ordering::Relaxed);
}

/// Returns the last recorded display scale factor (`>= 1.0`).
#[inline]
pub fn display_scale() -> f32 {
    if let Some(s) = THREAD_DISPLAY_SCALE.with(Cell::get) {
        return s;
    }
    let s = f32::from_bits(DISPLAY_SCALE.load(Ordering::Relaxed));
    if s.is_finite() && s >= 1.0 { s } else { 1.0 }
}

const OUTLINE: u32 = 0x5B331C;
const WHITE: u32 = 0xFFFFFF;
const PLAIN_INK: u32 = 0x1B1B1B;
const PLAIN_MUTED: u32 = 0x5C5C5C;
const GREEN: u32 = 0x4F8F5A;
const PLAIN_GOOD: u32 = 0x0F7B0F;
const BERRY: u32 = 0xC2506A;
const PLAIN_DANGER: u32 = 0xC42B1C;

fn try_palette_color(key: u8) -> Option<u32> {
    match key {
        b'o' => Some(OUTLINE),
        b'p' => Some(0xE8778F),
        b'd' => Some(0xC2506A),
        b'k' => Some(0x92384E),
        b'w' => Some(0xFFF7E8),
        b'W' => Some(WHITE),
        b'y' => Some(0xF0B443),
        b'b' => Some(0xF4B6C2),
        b'g' => Some(0x7CC47F),
        b'G' => Some(GREEN),
        b's' => Some(0xCDB9A6),
        b'S' => Some(0x9C8270),
        b'r' => Some(0xA8322D),
        _ => None,
    }
}

fn palette_color(key: u8) -> u32 {
    debug_assert!(
        try_palette_color(key).is_some(),
        "unknown art palette key {:?}",
        key as char
    );
    try_palette_color(key).unwrap_or(OUTLINE)
}

// --- 12×12 uniform pixel-art sidebar icons (matching SebChat's cozy Picnic aesthetic) ---

const GLOBE: &[&str] = &[
    "...oooooo...",
    "..oppppppo..",
    ".opwoppowpo.",
    "opwwoppowwpo",
    "oooooooooooo",
    "opwwoppowwpo",
    "opwwoppowwpo",
    "oooooooooooo",
    "opwwoppowwpo",
    ".opwoppowpo.",
    "..oppppppo..",
    "...oooooo...",
];

const KEYBOARD: &[&str] = &[
    "............",
    ".oooooooooo.",
    "owwwwwwwwwwo",
    "owdowdowdowo",
    "owwwwwwwwwwo",
    "owdowdowdowo",
    "owwwwwwwwwwo",
    "owwddddddwwo",
    "owwwwwwwwwwo",
    ".oooooooooo.",
    "............",
    "............",
];

const PALETTE: &[&str] = &[
    "...oooooo...",
    "..owwwwwwo..",
    ".owppwwyywo.",
    "owpppwwyywwo",
    "owwwwwwggwwo",
    "owddwwwwwwwo",
    "owddwwwwoo..",
    "owwwwwwo....",
    ".owwwwwo....",
    "..owwwo.....",
    "...ooo......",
    "............",
];

const LOCK: &[&str] = &[
    "....oooo....",
    "...owwwwo...",
    "...ow..wo...",
    "...ow..wo...",
    ".oooooooooo.",
    "oppppppppppo",
    "oppppooppppo",
    "oppppooppppo",
    "oppppppppppo",
    "oppppppppppo",
    ".oooooooooo.",
    "............",
];

const SYNC: &[&str] = &[
    "...oooooo...",
    "..owppppwo..",
    ".owpo..opwo.",
    "owpo....opwo",
    "o.o....oooop",
    "........oo..",
    "..oo........",
    "poooo....o.o",
    "owpo....opwo",
    ".owpo..opwo.",
    "..owppppwo..",
    "...oooooo...",
];

const INFO: &[&str] = &[
    "...oooooo...",
    "..oppppppo..",
    ".opppWWpppo.",
    "oppppWWppppo",
    "oppppppppppo",
    "oppppWWppppo",
    "oppppWWppppo",
    "oppppWWppppo",
    "oppppWWppppo",
    ".oppppppppo.",
    "..oppppppo..",
    "...oooooo...",
];

// --- 9×9 window control & navigation pixel glyphs (same proportions as SebChat v0.10.2) ---

const MINIMIZE: &[&str] = &[
    ".........",
    ".........",
    ".........",
    ".........",
    ".........",
    ".........",
    ".ooooooo.",
    ".ooooooo.",
    ".........",
];

const MAXIMIZE: &[&str] = &[
    ".ooooooo.",
    ".ooooooo.",
    ".o.....o.",
    ".o.....o.",
    ".o.....o.",
    ".o.....o.",
    ".o.....o.",
    ".ooooooo.",
    ".........",
];

const RESTORE: &[&str] = &[
    "...oooooo",
    "...o....o",
    ".oooooo.o",
    ".o....o.o",
    ".o....ooo",
    ".o....o..",
    ".o....o..",
    ".oooooo..",
    ".........",
];

const CLOSE: &[&str] = &[
    ".........",
    ".oo...oo.",
    "..oo.oo..",
    "...ooo...",
    "....o....",
    "...ooo...",
    "..oo.oo..",
    ".oo...oo.",
    ".........",
];

const PREVIOUS: &[&str] = &[
    "....oo...",
    "...oo....",
    "..oo.....",
    ".oooooooo",
    ".oooooooo",
    "..oo.....",
    "...oo....",
    "....oo...",
    ".........",
];

const CHEVRON: &[&str] = &[
    "..oo.....",
    "...oo....",
    "....oo...",
    ".....oo..",
    ".....oo..",
    "....oo...",
    "...oo....",
    "..oo.....",
    ".........",
];

const CHEVRON_LEFT: &[&str] = &[
    ".....oo..",
    "....oo...",
    "...oo....",
    "..oo.....",
    "..oo.....",
    "...oo....",
    "....oo...",
    ".....oo..",
    ".........",
];

const MINUS: &[&str] = &[
    ".........",
    ".........",
    ".........",
    ".ooooooo.",
    ".ooooooo.",
    ".........",
    ".........",
    ".........",
    ".........",
];

const PLUS: &[&str] = &[
    ".........",
    "...oo....",
    "...oo....",
    ".ooooooo.",
    ".ooooooo.",
    "...oo....",
    "...oo....",
    ".........",
    ".........",
];

const UP_ARROW: &[&str] = &[
    "....o....",
    "...ooo...",
    "..oo.oo..",
    ".oo...oo.",
    ".........",
];

const DOWN_ARROW: &[&str] = &[
    ".........",
    ".oo...oo.",
    "..oo.oo..",
    "...ooo...",
    "....o....",
];

const GRIP: &[&str] = &[
    ".........",
    ".ooooooo.",
    ".........",
    ".ooooooo.",
    ".........",
    ".ooooooo.",
    ".........",
];

const TICK: &[&str] = &[
    ".........",
    ".......oo",
    "......oo.",
    ".....oo..",
    "oo..oo...",
    ".oooo....",
    "..oo.....",
    ".........",
    ".........",
];

// --- 11×9 password visibility toggle glyphs (shown at 2× -> 22×18 pt) ---

const EYE: &[&str] = &[
    "...........",
    "...ooooo...",
    ".oo.....oo.",
    "o...ooo...o",
    "o...ooo...o",
    "o...ooo...o",
    ".oo.....oo.",
    "...ooooo...",
    "...........",
];

const EYE_OFF: &[&str] = &[
    ".o.........",
    "..o.oooo...",
    ".ooo....oo.",
    "o...o.....o",
    "o...ooo...o",
    "o...o.oo..o",
    ".oo....oo..",
    "...oooo.o..",
    ".........o.",
];

// --- 9×9 pixel radio buttons for Theme selection cards ---

const RADIO_ON: &[&str] = &[
    "..ooooo..",
    ".oppppp..",
    "opWWddppo",
    "opWddddpo",
    "opdddddpo",
    "opdddddpo",
    "opddkkkpo",
    ".okkkkko.",
    "..ooooo..",
];

const RADIO_OFF: &[&str] = &[
    "..ooooo..",
    ".owwwwwo.",
    "owwwwwwwo",
    "owwwwwwwo",
    "owwwwwwwo",
    "owwwwwwwo",
    "owwwwwwwo",
    ".owwwwwo.",
    "..ooooo..",
];

// --- Crisp 1px-stroke 12×12 native-style window control icons for System-style (`plain`) mode ---

const PLAIN_MINIMIZE: &[&str] = &[
    "............",
    "............",
    "............",
    "............",
    "............",
    "............",
    ".oooooooooo.",
    "............",
    "............",
    "............",
    "............",
    "............",
];

const PLAIN_MAXIMIZE: &[&str] = &[
    "............",
    ".oooooooooo.",
    ".o........o.",
    ".o........o.",
    ".o........o.",
    ".o........o.",
    ".o........o.",
    ".o........o.",
    ".o........o.",
    ".o........o.",
    ".oooooooooo.",
    "............",
];

const PLAIN_RESTORE: &[&str] = &[
    "............",
    "...oooooooo.",
    "...o......o.",
    ".oooooooo.o.",
    ".o......o.o.",
    ".o......o.o.",
    ".o......o.o.",
    ".o......ooo.",
    ".o......o...",
    ".o......o...",
    ".oooooooo...",
    "............",
];

const PLAIN_CLOSE: &[&str] = &[
    "............",
    ".o........o.",
    "..o......o..",
    "...o....o...",
    "....o..o....",
    ".....oo.....",
    ".....oo.....",
    "....o..o....",
    "...o....o...",
    "..o......o..",
    ".o........o.",
    "............",
];

/// A pre-rasterized pixel-art sprite backed by `rune::Pixels`, carrying its logical art grid size.
#[derive(Clone)]
pub struct Sprite {
    pub pixels: Pixels,
    pub width: u32,
    pub height: u32,
}

impl Sprite {
    /// Computes the DPI-snapped logical `(width, height)` for rendering this sprite at `scale`
    /// so every art pixel maps to an exact integer number of physical pixels at fractional DPI
    /// scales (such as `1.25×`).
    pub fn logical_size(&self, scale: f32) -> (f32, f32) {
        let dpi = display_scale();
        let phys_per_texel = (scale * dpi - 0.01).round().max(1.0);
        let logical_scale = phys_per_texel / dpi;
        (
            self.width as f32 * logical_scale,
            self.height as f32 * logical_scale,
        )
    }

    /// Draws this pixel-art sprite at an exact integer physical pixel multiple using
    /// `ImageFilter::Nearest`.
    pub fn view(&self, scale: f32) -> El {
        let (w, h) = self.logical_size(scale);
        el().size(w, h)
            .pixels(&self.pixels)
            .image_filter(ImageFilter::Nearest)
    }
}

fn build_sprite(rows: &[&str], tint: Option<u32>) -> Sprite {
    let width = rows[0].len() as u32;
    let height = rows.len() as u32;
    let mut rgba = vec![0u8; (width * height * 4) as usize];
    for (y, row) in rows.iter().enumerate() {
        for (x, key) in row.bytes().enumerate() {
            if key != b'.' {
                let rgb = tint.unwrap_or_else(|| palette_color(key));
                let [_, r, g, b] = rgb.to_be_bytes();
                let idx = (y * width as usize + x) * 4;
                rgba[idx] = r;
                rgba[idx + 1] = g;
                rgba[idx + 2] = b;
                rgba[idx + 3] = 255;
            }
        }
    }
    let pixels = Pixels::new();
    pixels.set(width, height, rgba);
    Sprite {
        pixels,
        width,
        height,
    }
}

fn load_png_pixels(bytes: &[u8]) -> Pixels {
    let cache = ImageCache::new(Arc::new(|| {}));
    let img = cache.load(bytes);
    let _ = img.wait();
    img.pixels().clone()
}

/// Builds the checkered 64×64 Picnic cloth tile (matching SebChat `v0.10.2` `#FBE9D6`/`#F8E2CC`
/// with delicate pixel blossom motifs, tiled at `192 × 192` logical pt with `ImageFilter::Nearest`).
fn build_cloth() -> Pixels {
    let mut tile = [[0xFBE9D6u32; 64]; 64];
    for (y, row) in tile.iter_mut().enumerate() {
        for (x, cell) in row.iter_mut().enumerate() {
            if (x < 32) == (y < 32) {
                *cell = 0xF8E2CC;
            }
        }
    }
    // Place the tiny pixel blossoms in the lower third of the 192pt tile (`y >= 46`, i.e. 138–174pt)
    // so mobile headers & subtitle bands (`40–125pt`) stay crisp and unobstructed while the body
    // retains the cozy scattered Picnic pattern.
    for (x, y, petals, middle) in [
        (14i32, 48i32, 0xF4B6C2u32, 0xF0B443u32),
        (46, 56, 0xC9B6EF, 0xF0B443),
    ] {
        for (dx, dy) in [(0, -1), (-1, 0), (1, 0), (0, 1)] {
            tile[(y + dy) as usize][(x + dx) as usize] = petals;
        }
        tile[y as usize][x as usize] = middle;
    }

    let mut rgba = Vec::with_capacity(64 * 64 * 4);
    for row in &tile {
        for &rgb in row {
            let [_, r, g, b] = rgb.to_be_bytes();
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
    }
    let pixels = Pixels::new();
    pixels.set(64, 64, rgba);
    pixels
}

/// Pre-built catalog of every SebType pixel-art icon, the picnic cloth tile, and the pig mascot.
pub struct ArtBank {
    pub cloth: Pixels,
    pub mascot: Pixels,
    pub mascot_small: Pixels,
    pub pig_sample: Pixels,
    pub globe: Sprite,
    pub keyboard: Sprite,
    pub palette: Sprite,
    pub lock: Sprite,
    pub sync: Sprite,
    pub info: Sprite,
    pub minimize: Sprite,
    pub maximize: Sprite,
    pub restore: Sprite,
    pub close: Sprite,
    pub close_white: Sprite,
    pub minimize_plain: Sprite,
    pub maximize_plain: Sprite,
    pub restore_plain: Sprite,
    pub close_plain: Sprite,
    pub close_plain_white: Sprite,
    pub previous: Sprite,
    pub chevron: Sprite,
    pub chevron_left: Sprite,
    pub up: Sprite,
    pub down: Sprite,
    pub minus: Sprite,
    pub plus: Sprite,
    pub grip: Sprite,
    pub tick_picnic: Sprite,
    pub tick_plain: Sprite,
    pub cross_picnic: Sprite,
    pub cross_plain: Sprite,
    pub eye_picnic: Sprite,
    pub eye_off_picnic: Sprite,
    pub eye_plain: Sprite,
    pub eye_off_plain: Sprite,
    pub eye_plain_muted: Sprite,
    pub eye_off_plain_muted: Sprite,
    pub radio_on: Sprite,
    pub radio_off: Sprite,
}

impl ArtBank {
    fn new() -> Self {
        Self {
            cloth: build_cloth(),
            mascot: load_png_pixels(MASCOT_PNG),
            mascot_small: load_png_pixels(MASCOT_SMALL_PNG),
            pig_sample: load_png_pixels(PIG_SAMPLE_PNG),
            globe: build_sprite(GLOBE, None),
            keyboard: build_sprite(KEYBOARD, None),
            palette: build_sprite(PALETTE, None),
            lock: build_sprite(LOCK, None),
            sync: build_sprite(SYNC, None),
            info: build_sprite(INFO, None),
            minimize: build_sprite(MINIMIZE, Some(OUTLINE)),
            maximize: build_sprite(MAXIMIZE, Some(OUTLINE)),
            restore: build_sprite(RESTORE, Some(OUTLINE)),
            close: build_sprite(CLOSE, Some(OUTLINE)),
            close_white: build_sprite(CLOSE, Some(WHITE)),
            minimize_plain: build_sprite(PLAIN_MINIMIZE, Some(PLAIN_INK)),
            maximize_plain: build_sprite(PLAIN_MAXIMIZE, Some(PLAIN_INK)),
            restore_plain: build_sprite(PLAIN_RESTORE, Some(PLAIN_INK)),
            close_plain: build_sprite(PLAIN_CLOSE, Some(PLAIN_INK)),
            close_plain_white: build_sprite(PLAIN_CLOSE, Some(WHITE)),
            previous: build_sprite(PREVIOUS, Some(OUTLINE)),
            chevron: build_sprite(CHEVRON, Some(OUTLINE)),
            chevron_left: build_sprite(CHEVRON_LEFT, Some(OUTLINE)),
            up: build_sprite(UP_ARROW, Some(OUTLINE)),
            down: build_sprite(DOWN_ARROW, Some(OUTLINE)),
            minus: build_sprite(MINUS, Some(OUTLINE)),
            plus: build_sprite(PLUS, Some(OUTLINE)),
            grip: build_sprite(GRIP, Some(0x73533F)),
            tick_picnic: build_sprite(TICK, Some(GREEN)),
            tick_plain: build_sprite(TICK, Some(PLAIN_GOOD)),
            cross_picnic: build_sprite(CLOSE, Some(BERRY)),
            cross_plain: build_sprite(CLOSE, Some(PLAIN_DANGER)),
            eye_picnic: build_sprite(EYE, Some(OUTLINE)),
            eye_off_picnic: build_sprite(EYE_OFF, Some(OUTLINE)),
            eye_plain: build_sprite(EYE, Some(PLAIN_INK)),
            eye_off_plain: build_sprite(EYE_OFF, Some(PLAIN_INK)),
            eye_plain_muted: build_sprite(EYE, Some(PLAIN_MUTED)),
            eye_off_plain_muted: build_sprite(EYE_OFF, Some(PLAIN_MUTED)),
            radio_on: build_sprite(RADIO_ON, None),
            radio_off: build_sprite(RADIO_OFF, None),
        }
    }

    /// Renders SebType's round pig mascot icon at `size × size` logical points, automatically
    /// selecting the pre-filtered 76×76 mip when `size <= 44.0` so the 38pt title bar stays crisp.
    pub fn mascot_view(&self, size: f32) -> El {
        let px = if size <= 44.0 {
            &self.mascot_small
        } else {
            &self.mascot
        };
        el().size(size, size).pixels(px)
    }

    /// Renders SebType's candidate-box pixel pig at `w × h` logical points.
    pub fn pig_sample_view(&self, w: f32, h: f32) -> El {
        el().size(w, h).pixels(&self.pig_sample)
    }
}

static ART_BANK: OnceLock<ArtBank> = OnceLock::new();

/// Returns the process-wide pre-rasterized pixel-art bank.
pub fn icons() -> &'static ArtBank {
    ART_BANK.get_or_init(ArtBank::new)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_art_sprites_use_known_palette_keys() {
        let colored = [
            GLOBE, KEYBOARD, PALETTE, LOCK, SYNC, INFO, RADIO_ON, RADIO_OFF,
        ];
        for sprite in colored {
            for row in sprite {
                for &b in row.as_bytes() {
                    if b != b'.' {
                        assert!(
                            try_palette_color(b).is_some(),
                            "unknown art palette key {:?}",
                            b as char
                        );
                    }
                }
            }
        }
    }
}
