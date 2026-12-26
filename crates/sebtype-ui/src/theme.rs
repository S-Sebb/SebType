//! SebType's Picnic design system aligned with SebChat `v0.10.2`, plus the Setup Wizard's
//! System-style (`plain`) preview palette (#471), shared across Linux, Windows, and Android.

use rune::Color;
use rune::tok::{Family, TextStyle};

use crate::i18n::Locale;

/// Bundled font files from `crates/sebtype-ui/assets/fonts/`, registered via `AppSpec::fonts`.
pub const FONT_RUBIK_MEDIUM: &[u8] = include_bytes!("../assets/fonts/Rubik-Medium.ttf");
pub const FONT_RUBIK_BOLD: &[u8] = include_bytes!("../assets/fonts/Rubik-Bold.ttf");
pub const FONT_PIXELIFY_SEMIBOLD: &[u8] =
    include_bytes!("../assets/fonts/PixelifySans-SemiBold.ttf");
pub const FONT_JERSEY10_REGULAR: &[u8] = include_bytes!("../assets/fonts/Jersey10-Regular.ttf");

/// All bundled fonts passed to `AppSpec::fonts`.
pub const BUNDLED_FONTS: &[&[u8]] = &[
    FONT_RUBIK_MEDIUM,
    FONT_RUBIK_BOLD,
    FONT_PIXELIFY_SEMIBOLD,
    FONT_JERSEY10_REGULAR,
];

/// Default sans/mono family mapping for `AppSpec::families`.
///
/// Intentionally does NOT hardcode a specific CJK family (such as `"Noto Sans CJK SC"` or
/// `"Microsoft YaHei"`) ahead of OS locale fallback: `root_view` calls
/// `rune::text::set_language(Some(locale.bcp47()))` so Fontconfig / DirectWrite / Android
/// select accurate regional Han/Kana glyphs for `en`, `zh-Hans`, `zh-Hant`, and `ja`.
pub const FONT_FAMILIES: (&str, &str) = ("Rubik", "ui-monospace");

/// Primary sans family (resolves through `FONT_FAMILIES` for Rubik + OS locale CJK fallback).
pub const FAMILY_RUBIK: Family = Family::Sans;
pub const FAMILY_PIXELIFY: Family = Family::Named("Pixelify Sans");
pub const FAMILY_JERSEY10: Family = Family::Named("Jersey 10");

/// Exact IEC 61966-2-1 sRGB byte (`0..=255`) to linear light (`0.0..=1.0`) lookup table,
/// matching `rune::Color::srgb_u8` to full `f32` precision at compile time.
#[allow(clippy::excessive_precision)]
const SRGB_TO_LINEAR: [f32; 256] = [
    0.00000000, 0.00030353, 0.00060705, 0.00091058, 0.00121411, 0.00151763, 0.00182116, 0.00212469,
    0.00242822, 0.00273174, 0.00303527, 0.00334654, 0.00367651, 0.00402472, 0.00439144, 0.00477695,
    0.00518152, 0.00560539, 0.00604883, 0.00651209, 0.00699541, 0.00749903, 0.00802319, 0.00856813,
    0.00913406, 0.00972122, 0.01032982, 0.01096009, 0.01161225, 0.01228649, 0.01298303, 0.01370208,
    0.01444384, 0.01520851, 0.01599629, 0.01680738, 0.01764195, 0.01850022, 0.01938236, 0.02028856,
    0.02121901, 0.02217388, 0.02315337, 0.02415763, 0.02518686, 0.02624122, 0.02732089, 0.02842604,
    0.02955683, 0.03071344, 0.03189603, 0.03310477, 0.03433981, 0.03560131, 0.03688945, 0.03820437,
    0.03954624, 0.04091520, 0.04231141, 0.04373503, 0.04518620, 0.04666509, 0.04817182, 0.04970657,
    0.05126946, 0.05286065, 0.05448028, 0.05612849, 0.05780543, 0.05951124, 0.06124605, 0.06301002,
    0.06480327, 0.06662594, 0.06847817, 0.07036010, 0.07227185, 0.07421357, 0.07618538, 0.07818742,
    0.08021982, 0.08228271, 0.08437621, 0.08650046, 0.08865559, 0.09084171, 0.09305896, 0.09530747,
    0.09758735, 0.09989873, 0.10224173, 0.10461648, 0.10702310, 0.10946171, 0.11193243, 0.11443537,
    0.11697067, 0.11953843, 0.12213877, 0.12477182, 0.12743768, 0.13013648, 0.13286832, 0.13563333,
    0.13843162, 0.14126329, 0.14412847, 0.14702727, 0.14995979, 0.15292615, 0.15592646, 0.15896084,
    0.16202938, 0.16513219, 0.16826940, 0.17144110, 0.17464740, 0.17788842, 0.18116424, 0.18447499,
    0.18782077, 0.19120168, 0.19461783, 0.19806932, 0.20155625, 0.20507874, 0.20863687, 0.21223076,
    0.21586050, 0.21952620, 0.22322796, 0.22696587, 0.23074005, 0.23455058, 0.23839757, 0.24228112,
    0.24620133, 0.25015828, 0.25415209, 0.25818285, 0.26225066, 0.26635560, 0.27049779, 0.27467731,
    0.27889426, 0.28314874, 0.28744084, 0.29177065, 0.29613827, 0.30054379, 0.30498731, 0.30946892,
    0.31398871, 0.31854678, 0.32314321, 0.32777810, 0.33245154, 0.33716362, 0.34191442, 0.34670406,
    0.35153260, 0.35640014, 0.36130678, 0.36625260, 0.37123768, 0.37626212, 0.38132601, 0.38642943,
    0.39157248, 0.39675523, 0.40197778, 0.40724021, 0.41254261, 0.41788507, 0.42326767, 0.42869050,
    0.43415364, 0.43965717, 0.44520119, 0.45078578, 0.45641102, 0.46207700, 0.46778380, 0.47353150,
    0.47932018, 0.48514994, 0.49102085, 0.49693300, 0.50288646, 0.50888132, 0.51491767, 0.52099557,
    0.52711513, 0.53327640, 0.53947949, 0.54572446, 0.55201140, 0.55834039, 0.56471151, 0.57112483,
    0.57758044, 0.58407842, 0.59061884, 0.59720179, 0.60382734, 0.61049557, 0.61720656, 0.62396039,
    0.63075714, 0.63759687, 0.64447968, 0.65140564, 0.65837482, 0.66538730, 0.67244316, 0.67954247,
    0.68668531, 0.69387176, 0.70110189, 0.70837578, 0.71569350, 0.72305513, 0.73046074, 0.73791041,
    0.74540421, 0.75294222, 0.76052450, 0.76815115, 0.77582222, 0.78353779, 0.79129794, 0.79910274,
    0.80695226, 0.81484657, 0.82278575, 0.83076988, 0.83879901, 0.84687323, 0.85499261, 0.86315721,
    0.87136712, 0.87962240, 0.88792312, 0.89626935, 0.90466117, 0.91309865, 0.92158186, 0.93011086,
    0.93868573, 0.94730654, 0.95597335, 0.96468625, 0.97344529, 0.98225055, 0.99110210, 1.00000000,
];

#[inline]
const fn srgb_u8_to_linear(v: u8) -> f32 {
    SRGB_TO_LINEAR[v as usize]
}

/// Converts a 24-bit sRGB hex color (`0xRRGGBB`) with straight alpha `a` (`0..=255`) to
/// `rune::Color` (linear sRGB).
#[inline]
pub const fn rgba_hex(rgb: u32, a: u8) -> Color {
    let r = srgb_u8_to_linear(((rgb >> 16) & 0xFF) as u8);
    let g = srgb_u8_to_linear(((rgb >> 8) & 0xFF) as u8);
    let b = srgb_u8_to_linear((rgb & 0xFF) as u8);
    let alpha = a as f32 / 255.0;
    Color { r, g, b, a: alpha }
}

/// Converts a 24-bit opaque sRGB hex color (`0xRRGGBB`) to `rune::Color`.
#[inline]
pub const fn rgb_hex(rgb: u32) -> Color {
    rgba_hex(rgb, 255)
}

/// Exact SebChat `v0.10.2` Picnic palette + System-style (`plain`) tokens.
pub mod palette {
    use super::{Color, rgb_hex, rgba_hex};

    // Light cozy picnic cloth & cream surfaces
    pub const BACKGROUND: Color = rgb_hex(0xFBE9D6);
    pub const CHECK: Color = rgb_hex(0xF8E2CC);
    pub const SURFACE: Color = rgb_hex(0xFFF7E8);
    pub const FIELD: Color = rgb_hex(0xFFFBF2);
    pub const WASH: Color = rgb_hex(0xFDEEDB);

    // Ink & hierarchy
    pub const INK: Color = rgb_hex(0x4A2F22);
    pub const MUTED: Color = rgb_hex(0x73533F);
    pub const LINE: Color = rgb_hex(0xECD0AE);
    pub const OUTLINE: Color = rgb_hex(0x5B331C);
    pub const BUTTON_LOW: Color = rgb_hex(0xE7C9A4);
    pub const DROP: Color = rgba_hex(0x5B331C, 0x30);
    pub const SCRIM: Color = rgba_hex(0x4A2F22, 0x66);

    // Berry primary keys & accents
    pub const ACCENT: Color = rgb_hex(0xB8445F);
    pub const KEY: Color = rgb_hex(0xC2506A);
    pub const KEY_HIGH: Color = rgb_hex(0xE8778F);
    pub const KEY_LOW: Color = rgb_hex(0x92384E);
    pub const PINK: Color = rgb_hex(0xFDE0E6);
    pub const PINK_HIGH: Color = rgb_hex(0xFFF4F7);
    pub const PINK_LOW: Color = rgb_hex(0xE8B5C2);
    pub const PIG_BG: Color = rgb_hex(0xFFE4EC);

    // Semantic status & warning colors
    pub const GREEN: Color = rgb_hex(0x4F8F5A);
    pub const ERROR: Color = rgb_hex(0xA8322D);
    pub const ERROR_HIGH: Color = rgb_hex(0xFF5B55);

    pub const WHITE: Color = Color::WHITE;
    pub const TITLE_SHADOW: Color = rgba_hex(0xB8445F, 0x59);

    // Setup Wizard System-style (`plain`) preview palette (#471)
    pub const PLAIN_BG: Color = rgb_hex(0xF3F3F3);
    pub const PLAIN_SURFACE: Color = rgb_hex(0xFFFFFF);
    pub const PLAIN_FIELD: Color = rgb_hex(0xFFFFFF);
    pub const PLAIN_WASH: Color = rgb_hex(0xEBEBEB);
    pub const PLAIN_INK: Color = rgb_hex(0x1B1B1B);
    pub const PLAIN_MUTED: Color = rgb_hex(0x5D5D5D);
    pub const PLAIN_LINE: Color = rgb_hex(0xE5E5E5);
    pub const PLAIN_OUTLINE: Color = rgb_hex(0xB4B4B4);
    pub const PLAIN_KEY: Color = rgb_hex(0x0067C0);
    pub const PLAIN_KEY_HIGH: Color = rgb_hex(0x1975C5);
    pub const PLAIN_KEY_LOW: Color = rgb_hex(0x005A9E);
    pub const PLAIN_TINT: Color = rgb_hex(0xEAF1FB);
    pub const PLAIN_GOOD: Color = rgb_hex(0x0F7B0F);
    pub const PLAIN_DANGER: Color = rgb_hex(0xC42B1C);
    pub const PLAIN_SHADOW_1: Color = rgba_hex(0x000000, 0x09);
    pub const PLAIN_SHADOW_2: Color = rgba_hex(0x000000, 0x0E);
    pub const PLAIN_SHADOW_3: Color = rgba_hex(0x000000, 0x14);
    pub const PLAIN_SHADOW_4: Color = rgba_hex(0x000000, 0x1C);
}

/// Active theme colors, resolved cleanly for either Picnic (`plain = false`) or the Setup Wizard's
/// System-style preview (`plain = true`).
#[derive(Clone, Copy, Debug)]
pub struct ThemeColors {
    pub plain: bool,
    pub bg: Color,
    pub surface: Color,
    pub field: Color,
    pub wash: Color,
    pub ink: Color,
    pub muted: Color,
    pub line: Color,
    pub outline: Color,
    pub button_low: Color,
    pub accent: Color,
    pub key: Color,
    pub key_high: Color,
    pub key_low: Color,
    pub pink: Color,
    pub pink_high: Color,
    pub pink_low: Color,
    pub good: Color,
    pub danger: Color,
}

impl ThemeColors {
    pub const PICNIC: Self = Self {
        plain: false,
        bg: palette::BACKGROUND,
        surface: palette::SURFACE,
        field: palette::FIELD,
        wash: palette::WASH,
        ink: palette::INK,
        muted: palette::MUTED,
        line: palette::LINE,
        outline: palette::OUTLINE,
        button_low: palette::BUTTON_LOW,
        accent: palette::ACCENT,
        key: palette::KEY,
        key_high: palette::KEY_HIGH,
        key_low: palette::KEY_LOW,
        pink: palette::PINK,
        pink_high: palette::PINK_HIGH,
        pink_low: palette::PINK_LOW,
        good: palette::GREEN,
        danger: palette::ERROR,
    };

    pub const PLAIN: Self = Self {
        plain: true,
        bg: palette::PLAIN_BG,
        surface: palette::PLAIN_SURFACE,
        field: palette::PLAIN_FIELD,
        wash: palette::PLAIN_WASH,
        ink: palette::PLAIN_INK,
        muted: palette::PLAIN_MUTED,
        line: palette::PLAIN_LINE,
        outline: palette::PLAIN_OUTLINE,
        button_low: palette::PLAIN_LINE,
        accent: palette::PLAIN_KEY,
        key: palette::PLAIN_KEY,
        key_high: palette::PLAIN_KEY_HIGH,
        key_low: palette::PLAIN_KEY_LOW,
        pink: palette::PLAIN_TINT,
        pink_high: palette::PLAIN_SURFACE,
        pink_low: palette::PLAIN_LINE,
        good: palette::PLAIN_GOOD,
        danger: palette::PLAIN_DANGER,
    };

    #[inline]
    pub const fn for_plain(plain: bool) -> Self {
        if plain { Self::PLAIN } else { Self::PICNIC }
    }
}

/// Shared layout spacing and dimension tokens aligned with SebChat `v0.10.2`.
pub mod metrics {
    /// Pixel frame border width (3 logical px = 1 picnic art pixel).
    pub const FRAME_PX: f32 = 3.0;
    /// Standard card inset padding.
    pub const CARD_INSET: f32 = 14.0;
    /// Unified Settings row minimum height & spacing.
    pub const SETTINGS_ROW_MIN_H: f32 = 44.0;
    pub const SETTINGS_ROW_GAP: f32 = 12.0;
    pub const SETTINGS_SECTION_GAP: f32 = 16.0;
    pub const SETTINGS_SIDEBAR_W: f32 = 244.0;
    pub const SETTINGS_CONTENT_MAX_W: f32 = 760.0;
    /// Minimum touch target height on Mobile / narrow layout.
    pub const MOBILE_TOUCH_MIN: f32 = 44.0;
    /// Breakpoint below which Configurator collapses from 2-column sidebar to stacked navigation.
    pub const NARROW_BREAKPOINT: f32 = 620.0;
    /// Custom Picnic desktop titlebar height (`54 px`, matching SebChat `v0.10.2`).
    pub const TITLEBAR_HEIGHT: f32 = 54.0;
    /// Pixel-block thickness of the unmaximized desktop `WindowBody` frame (`6 px`).
    pub const WINDOW_PIXEL: f32 = 6.0;
    /// Hard drop-shadow allowance right of and below the framed desktop window (`9 px`).
    pub const WINDOW_DROP: f32 = 9.0;
    /// Plain / System-style outer shadow margin (`10 px`, matching `test.sh`).
    pub const PLAIN_FRAME_MARGIN: f32 = 10.0;
    /// Invisible resize grip strip thickness along framed desktop window edges (`6 px`, corners `12 px`).
    pub const WINDOW_EDGE_GRIP: f32 = 6.0;
}

/// Typography constructors tuned for English pixel fonts (`Jersey 10`, `Pixelify Sans`) and crisp
/// CJK (`zh-Hans`, `zh-Hant`, `ja`) via `Rubik` + locale-aware OS fallback.
pub mod typo {
    use super::*;

    /// App wordmark ("SebType") — Jersey 10 at 34pt in Picnic, Rubik Bold in plain/System style.
    pub const fn brand_title(size: f32, plain: bool) -> TextStyle {
        if plain {
            TextStyle::new((size - 10.0).max(18.0), 700.0).family(FAMILY_RUBIK)
        } else {
            TextStyle::new(size, 400.0).family(FAMILY_JERSEY10)
        }
    }

    /// Page / section heading: Pixelify Sans SemiBold in English Picnic, bold Rubik/CJK in CJK or plain.
    pub const fn heading(locale: Locale, size: f32, plain: bool) -> TextStyle {
        if plain || !matches!(locale, Locale::En) {
            TextStyle::new(size - 2.0, 700.0).family(FAMILY_RUBIK)
        } else {
            TextStyle::new(size, 600.0).family(FAMILY_PIXELIFY)
        }
    }

    /// Button label: Pixelify Sans SemiBold in English Picnic, Rubik Bold in CJK or plain.
    pub const fn button(locale: Locale, compact: bool, plain: bool) -> TextStyle {
        let size = if compact { 14.0 } else { 16.0 };
        if plain || !matches!(locale, Locale::En) {
            TextStyle::new(if compact { 13.5 } else { 15.0 }, 700.0).family(FAMILY_RUBIK)
        } else {
            TextStyle::new(size, 600.0).family(FAMILY_PIXELIFY)
        }
    }

    /// Standard body text (Rubik Medium 15pt).
    pub const fn body() -> TextStyle {
        TextStyle::new(15.0, 500.0).family(FAMILY_RUBIK)
    }

    /// Primary row title (Bold 15pt so both Latin Rubik and CJK Noto Sans match visual weight).
    pub const fn row_title() -> TextStyle {
        TextStyle::new(15.0, 700.0).family(FAMILY_RUBIK)
    }

    /// Card header / emphasized body (Rubik Bold 16pt).
    pub const fn card_title() -> TextStyle {
        TextStyle::new(16.0, 700.0).family(FAMILY_RUBIK)
    }

    /// Secondary / detail text (Rubik Medium 13pt).
    pub const fn status() -> TextStyle {
        TextStyle::new(13.0, 500.0).family(FAMILY_RUBIK)
    }

    /// Bold small label (Rubik Bold 13pt).
    pub const fn status_bold() -> TextStyle {
        TextStyle::new(13.0, 700.0).family(FAMILY_RUBIK)
    }

    /// Tiny badge / tag text (12pt Bold).
    pub const fn badge() -> TextStyle {
        TextStyle::new(12.0, 700.0).family(FAMILY_RUBIK)
    }

    /// Candidate preview text at dynamic user font size.
    pub const fn candidate(size: f32) -> TextStyle {
        TextStyle::new(size, 500.0).family(FAMILY_RUBIK)
    }
}

/// Picnic motion tokens & zero-ghosting solid-opacity transitions (matching SebChat `v0.10.2`).
pub mod motion {
    use rune::{Curve, Easing, Effect, Spring, SpringPair, Transition, Vec2};

    pub const SNAP: Spring = Spring::new(0.16, 0.0);
    pub const SNAP_EXIT: Spring = Spring::new(0.11, 0.0);
    pub const POP: Spring = Spring::new(0.18, 0.08);
    pub const SWITCH: Spring = Spring::new(0.15, 0.06);

    pub const ENTER_TWEEN: Curve = Curve::tween(0.16, Easing::ENTER);
    pub const EXIT_TWEEN: Curve = Curve::tween(0.11, Easing::EXIT);
    pub const PRESS_DOWN: Curve = Curve::tween(0.05, Easing::EASE_OUT);

    /// Solid 100%-opacity directional slide-in with instant swap-out so screens and tabs
    /// never cross-fade ghost over each other.
    pub fn screen_enter(dx: f32, dy: f32) -> Transition {
        Transition::asymmetric(
            Transition::offset(dx, dy).springs(SpringPair::new(SNAP, SNAP_EXIT)),
            Transition::none(),
        )
    }

    /// Crisp solid-opacity inline entrance with instant swap-out for dialogs and banners.
    pub fn inline_reveal(dy: f32) -> Transition {
        screen_enter(0.0, dy)
    }

    /// Crisp non-fade upward scale-pop for the global toast overlay.
    pub fn toast_pop() -> Transition {
        let insertion = Effect {
            opacity: 1.0,
            scale: 0.96,
            offset: Vec2::new(0.0, 12.0),
            ..Effect::IDENTITY
        };
        let removal = Effect {
            opacity: 0.0,
            scale: 0.96,
            offset: Vec2::new(0.0, 12.0),
            opacity_window: (0.0, 0.12),
            ..Effect::IDENTITY
        };
        Transition {
            insertion,
            removal,
            pop_layout: true,
            springs: SpringPair::new(POP, SNAP_EXIT),
        }
    }
}
