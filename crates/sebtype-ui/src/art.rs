//! Uniform Picnic pixel-art icon bank (snapped to exact integer physical pixels via
//! [`display_scale`]), tiled checkered picnic cloth, and SebType's pixel pig mascot.

use std::cell::Cell;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};

use rune::{El, ImageCache, ImageFilter, Pixels, el};

/// Raw PNG bytes of SebType's 192×192 round pig mascot icon (shared with Linux setup launcher).
pub const MASCOT_PNG: &[u8] = include_bytes!("../assets/mascot.png");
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
const GREEN: u32 = 0x4F8F5A;
const PLAIN_GOOD: u32 = 0x0F7B0F;
const BERRY: u32 = 0xC2506A;
const PLAIN_DANGER: u32 = 0xC42B1C;

fn palette_color(key: u8) -> u32 {
    match key {
        b'o' => OUTLINE,
        b'p' => 0xE8778F,
        b'd' => 0xC2506A,
        b'k' => 0x92384E,
        b'w' => 0xFFF7E8,
        b'W' => WHITE,
        b'y' => 0xF0B443,
        b'b' => 0xF4B6C2,
        b'g' => 0x7CC47F,
        b'G' => GREEN,
        b's' => 0xCDB9A6,
        b'S' => 0x9C8270,
        b'r' => 0xA8322D,
        _ => panic!("unknown art palette key {:?}", key as char),
    }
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
    for (x, y, petals, middle) in [
        (10i32, 12i32, 0xF4B6C2u32, 0xF0B443u32),
        (44, 50, 0xC9B6EF, 0xF0B443),
        (50, 16, 0xF4B6C2, 0xFFFFFF),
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
    pub previous: Sprite,
    pub chevron: Sprite,
    pub chevron_left: Sprite,
    pub up: Sprite,
    pub down: Sprite,
    pub grip: Sprite,
    pub tick_picnic: Sprite,
    pub tick_plain: Sprite,
    pub cross_picnic: Sprite,
    pub cross_plain: Sprite,
}

impl ArtBank {
    fn new() -> Self {
        Self {
            cloth: build_cloth(),
            mascot: load_png_pixels(MASCOT_PNG),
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
            minimize_plain: build_sprite(MINIMIZE, Some(PLAIN_INK)),
            maximize_plain: build_sprite(MAXIMIZE, Some(PLAIN_INK)),
            restore_plain: build_sprite(RESTORE, Some(PLAIN_INK)),
            close_plain: build_sprite(CLOSE, Some(PLAIN_INK)),
            previous: build_sprite(PREVIOUS, Some(OUTLINE)),
            chevron: build_sprite(CHEVRON, Some(OUTLINE)),
            chevron_left: build_sprite(CHEVRON_LEFT, Some(OUTLINE)),
            up: build_sprite(UP_ARROW, Some(OUTLINE)),
            down: build_sprite(DOWN_ARROW, Some(OUTLINE)),
            grip: build_sprite(GRIP, Some(0x73533F)),
            tick_picnic: build_sprite(TICK, Some(GREEN)),
            tick_plain: build_sprite(TICK, Some(PLAIN_GOOD)),
            cross_picnic: build_sprite(CLOSE, Some(BERRY)),
            cross_plain: build_sprite(CLOSE, Some(PLAIN_DANGER)),
        }
    }

    /// Renders SebType's round pig mascot icon at `size × size` logical points.
    pub fn mascot_view(&self, size: f32) -> El {
        el().size(size, size).pixels(&self.mascot)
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
