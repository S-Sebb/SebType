//! Reusable Picnic pixel-art widgets matching SebChat `v0.10.2` across Desktop and Mobile,
//! with full System-style (`plain`) preview support for the Setup Wizard (#471).

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use rune::a11y::Action as A11yAction;
use rune::{
    Color, Cursor, Drag, El, ImageFilter, Live, Phase, ScrollPos, ScrollSpec, SecretInput,
    TextEdit, Tx, child_path, col, el, row, runtime_slot, secret_input, spacer, text, text_input,
};

use crate::art::{Sprite, icons};
use crate::i18n::{Locale, Strs};
use crate::model::UiState;
use crate::theme::{ThemeColors, metrics, motion, palette, rgb_hex, typo};

/// Full-bleed checkered Picnic cloth background tiled at 3pt per cloth pixel (`192 × 192` pt),
/// or solid System-style background when `plain == true`.
pub fn cloth_surface(plain: bool, content: El) -> El {
    let th = ThemeColors::for_plain(plain);
    let mut base = el().w_full().h_full().fill(th.bg);
    if !plain {
        let bank = icons();
        base = base.child(
            el().w_full()
                .h_full()
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .pixels_tile(&bank.cloth, [192.0, 192.0])
                .image_filter(ImageFilter::Nearest),
        );
    }
    base.child(content)
}

/// Attaches true notched 3D-beveled Picnic pixel-frame layers (exact match to SebChat `v0.10.2`)
/// as out-of-flow pinned background decorators on `container`: cutaway `pixel × pixel` corners,
/// `high` top-left inner bevel, `low` bottom-right inner bevel, 4 notched `outline` bars, and an
/// optional hard notched `DROP` pixel shadow.
#[allow(clippy::too_many_arguments)]
pub fn attach_notched_frame(
    mut container: El,
    fill: Color,
    high: Color,
    low: Color,
    outline: Color,
    pixel: f32,
    shadow: bool,
) -> El {
    let w = pixel;
    if shadow {
        container = container
            .child(
                el().pin(None, Some(3.0 * w), Some(-w), Some(-w))
                    .w(w)
                    .fill(palette::DROP),
            )
            .child(
                el().pin(Some(3.0 * w), None, Some(-w), Some(-w))
                    .h(w)
                    .fill(palette::DROP),
            )
            .child(
                el().pin(None, None, Some(0.0), Some(0.0))
                    .size(w, w)
                    .fill(palette::DROP),
            );
    }

    container
        // Notched interior fill (2 overlapping rects leaving 4 cutaway `w×w` corners)
        .child(el().pin(Some(w), Some(0.0), Some(w), Some(0.0)).fill(fill))
        .child(el().pin(Some(0.0), Some(w), Some(0.0), Some(w)).fill(fill))
        // Bottom & right lowlight bevel
        .child(el().pin(Some(w), None, Some(w), Some(w)).h(w).fill(low))
        .child(el().pin(None, Some(w), Some(w), Some(w)).w(w).fill(low))
        // Top & left highlight bevel
        .child(el().pin(Some(w), Some(w), Some(w), None).h(w).fill(high))
        .child(el().pin(Some(w), Some(w), None, Some(w)).w(w).fill(high))
        // Four notched outline bars skipping all four `w×w` corners
        .child(
            el().pin(Some(w), Some(0.0), Some(w), None)
                .h(w)
                .fill(outline),
        )
        .child(
            el().pin(Some(w), None, Some(w), Some(0.0))
                .h(w)
                .fill(outline),
        )
        .child(
            el().pin(Some(0.0), Some(w), None, Some(w))
                .w(w)
                .fill(outline),
        )
        .child(
            el().pin(None, Some(w), Some(0.0), Some(w))
                .w(w)
                .fill(outline),
        )
}

/// Picnic card frame (`plain = false`) or crisp rounded System-style box (`plain = true`).
pub fn pixel_frame(plain: bool, fill: Color, inset: f32, gap: f32) -> El {
    let th = ThemeColors::for_plain(plain);
    pixel_frame_styled(plain, fill, th.outline, !plain, inset, gap)
}

pub fn pixel_frame_styled(
    plain: bool,
    fill: Color,
    outline: Color,
    shadow: bool,
    inset: f32,
    gap: f32,
) -> El {
    if plain {
        return col()
            .padding(inset)
            .gap(gap)
            .fill(fill)
            .radius(6.0)
            .border(1.0, outline);
    }
    let (high, low) = if fill == palette::KEY {
        (palette::KEY_HIGH, palette::KEY_LOW)
    } else if fill == palette::PINK {
        (palette::PINK_HIGH, palette::PINK_LOW)
    } else if fill == palette::ERROR {
        (palette::ERROR_HIGH, palette::KEY_LOW)
    } else {
        (palette::WHITE, palette::LINE)
    };
    let pad = inset + metrics::FRAME_PX;
    attach_notched_frame(
        col().padding(pad).gap(gap),
        fill,
        high,
        low,
        outline,
        metrics::FRAME_PX,
        shadow,
    )
}

/// App wordmark ("SebType") in Jersey 10 with 3px berry drop shadow in Picnic, or clean bold Rubik
/// in plain/System style.
pub fn brand_title(label: &str, size: f32, plain: bool) -> El {
    let th = ThemeColors::for_plain(plain);
    let main_el = text(label)
        .font(typo::brand_title(size, plain))
        .color(th.ink);
    if plain {
        return el().child(main_el);
    }
    let shadow_el = text(label)
        .font(typo::brand_title(size, false))
        .color(palette::TITLE_SHADOW)
        .absolute(3.0, 3.0);
    el().child(shadow_el).child(main_el)
}

/// Pink (or System-tinted) section header tag matching Picnic cards.
pub fn section_tag(label: &str, plain: bool) -> El {
    let th = ThemeColors::for_plain(plain);
    let inner = text(label).font(typo::status_bold()).color(th.ink);
    if plain {
        return row().w_full().pt(4.0).child(
            el().px(10.0)
                .py(4.0)
                .fill(th.pink)
                .radius(5.0)
                .border(1.0, th.outline)
                .child(inner),
        );
    }
    row().w_full().pt(4.0).child(
        attach_notched_frame(
            el().px(12.0).py(5.0),
            palette::PINK,
            palette::PINK_HIGH,
            palette::PINK_LOW,
            palette::OUTLINE,
            metrics::FRAME_PX,
            false,
        )
        .child(inner),
    )
}

/// Tip / informational callout card in soft pink (or light blue in System style).
pub fn info_box(message: &str, plain: bool) -> El {
    let th = ThemeColors::for_plain(plain);
    pixel_frame(plain, th.pink, 10.0, 0.0)
        .w_full()
        .child(text(message).font(typo::status()).color(th.ink).wrap())
}

/// Keycap badge (`Win+Space`, `Shift`, `Alt+` `, `Ctrl+Shift+F`).
pub fn kbd_cap(label: &str, plain: bool) -> El {
    let th = ThemeColors::for_plain(plain);
    if plain {
        return el()
            .min_h(30.0)
            .px(10.0)
            .py(5.0)
            .center()
            .fill(th.surface)
            .radius(5.0)
            .border(1.0, th.outline)
            .child(text(label).font(typo::badge()).color(th.ink));
    }
    attach_notched_frame(
        el().min_h(32.0).px(12.0).py(6.0).center(),
        palette::SURFACE,
        palette::WHITE,
        palette::BUTTON_LOW,
        palette::OUTLINE,
        metrics::FRAME_PX,
        true,
    )
    .child(text(label).font(typo::badge()).color(palette::INK))
}

/// Compact tag pill (used for step indicator, version tags, etc.).
pub fn tag_pill(label: &str, bg: Color, fg: Color, plain: bool) -> El {
    let th = ThemeColors::for_plain(plain);
    let mut chip = el()
        .px(10.0)
        .py(4.0)
        .fill(bg)
        .border(if plain { 1.0 } else { 2.0 }, th.outline)
        .child(text(label).font(typo::badge()).color(fg));
    if plain {
        chip = chip.radius(5.0);
    }
    chip
}

/// Green check mark or berry/red X status mark (#452).
pub fn status_mark(ok: bool, plain: bool) -> El {
    let bank = icons();
    let sprite = match (ok, plain) {
        (true, false) => &bank.tick_picnic,
        (true, true) => &bank.tick_plain,
        (false, false) => &bank.cross_picnic,
        (false, true) => &bank.cross_plain,
    };
    el().size(18.0, 18.0).center().child(sprite.view(2.0))
}

/// Disables OpenType ligatures (`liga`, `clig`, `dlig`) on Pixelify Sans text so `"fi"` never
/// renders as an `"A"`-like glyph (`"ConAgurator"`) and `"ff"` stays crisp (`"Turn off"`).
pub const PIXELIFY_NO_LIGATURES: [([u8; 4], u16); 3] =
    [(*b"liga", 0), (*b"clig", 0), (*b"dlig", 0)];

/// Heading text helper that automatically disables ligatures when Pixelify Sans is active.
pub fn heading_text(label: &str, locale: Locale, size: f32, plain: bool) -> El {
    let mut el = text(label).font(typo::heading(locale, size, plain));
    if !plain && matches!(locale, Locale::En) {
        el = el.font_features(PIXELIFY_NO_LIGATURES);
    }
    el
}

/// Button configuration for [`pixel_button`].
pub struct ButtonOpts<'a> {
    pub key: &'a str,
    pub label: &'a str,
    pub a11y_label: Option<&'a str>,
    pub icon: Option<&'a Sprite>,
    pub icon_scale: f32,
    pub primary: bool,
    pub danger: bool,
    pub compact: bool,
    /// When true (Mobile touch ergonomics), enforces `>= 44 px` minimum touch target height.
    pub mobile: bool,
    pub enabled: bool,
    pub locale: Locale,
    pub plain: bool,
    /// When true, renders the label in crisp `Rubik Bold` instead of pixel font (ideal for `A−`,
    /// `A+`, `5..9`, or CJK-mixed labels).
    pub rubik_label: bool,
}

impl<'a> ButtonOpts<'a> {
    pub fn secondary(key: &'a str, label: &'a str, locale: Locale) -> Self {
        Self {
            key,
            label,
            a11y_label: None,
            icon: None,
            icon_scale: 2.0,
            primary: false,
            danger: false,
            compact: false,
            mobile: false,
            enabled: true,
            locale,
            plain: false,
            rubik_label: false,
        }
    }

    pub fn primary(key: &'a str, label: &'a str, locale: Locale) -> Self {
        Self {
            primary: true,
            ..Self::secondary(key, label, locale)
        }
    }
}

/// SebChat `v0.10.2` chunky notched 3D-beveled cream/berry/danger pixel button (or clean rounded
/// button in System `plain` mode) with full accessibility role, keyboard focus, and press motion.
pub fn pixel_button(opts: ButtonOpts<'_>, on_click: impl Fn(&mut UiState) + Clone + 'static) -> El {
    let th = ThemeColors::for_plain(opts.plain);
    let (fill, high, low, fg) = if opts.danger {
        (
            th.danger,
            if opts.plain {
                th.danger
            } else {
                palette::ERROR_HIGH
            },
            th.key_low,
            palette::WHITE,
        )
    } else if opts.primary {
        (th.key, th.key_high, th.key_low, palette::WHITE)
    } else {
        (th.surface, palette::WHITE, th.button_low, th.ink)
    };
    let min_h = if opts.mobile {
        metrics::MOBILE_TOUCH_MIN
    } else if opts.compact {
        36.0
    } else {
        44.0
    };
    let min_w = if opts.mobile && opts.label.is_empty() {
        metrics::MOBILE_TOUCH_MIN
    } else {
        0.0
    };
    let px = if opts.label.is_empty() || opts.compact {
        12.0
    } else {
        18.0
    };

    let mut content =
        row()
            .center()
            .items_center()
            .gap(8.0)
            .px(px)
            .py(if opts.compact && !opts.mobile {
                7.0
            } else {
                10.0
            });

    if let Some(sp) = opts.icon {
        content = content.child(sp.view(opts.icon_scale));
    }
    if !opts.label.is_empty() {
        let use_pixelify = !opts.rubik_label && !opts.plain && matches!(opts.locale, Locale::En);
        let label_font = if opts.rubik_label {
            typo::status_bold()
        } else {
            typo::button(opts.locale, opts.compact, opts.plain)
        };
        let mut lbl = text(opts.label).font(label_font).color(fg);
        if use_pixelify {
            lbl = lbl.font_features(PIXELIFY_NO_LIGATURES);
        }
        content = content.child(lbl);
    }

    let a11y_name = opts.a11y_label.unwrap_or(opts.label).to_string();
    let enabled = opts.enabled;
    let on_press_cb = on_click.clone();
    let on_a11y_cb = on_click;

    let mut base = el()
        .key(opts.key)
        .role("button")
        .label(a11y_name)
        .focusable(enabled)
        .disabled(!enabled)
        .min_h(min_h)
        .opacity(if enabled { 1.0 } else { 0.55 })
        .center()
        .hit()
        .cursor(if enabled {
            Cursor::Pointer
        } else {
            Cursor::Default
        });
    if min_w > 0.0 {
        base = base.min_w(min_w);
    }

    let mut btn = if opts.plain {
        base.fill(fill).radius(5.0).border(1.0, th.outline)
    } else {
        attach_notched_frame(
            base,
            fill,
            high,
            low,
            palette::OUTLINE,
            metrics::FRAME_PX,
            enabled,
        )
    };

    if enabled {
        let hover_bright = if opts.primary || opts.danger {
            1.08
        } else {
            1.05
        };
        btn = btn
            .hover_brightness(hover_bright)
            .press_offset(0.0, 2.0)
            .press_brightness(0.94)
            .press_motion(motion::PRESS_DOWN, motion::SNAP)
            .focus_ring(2.0, 2.0, th.accent);
    }

    btn.on_press(move |s: &mut UiState| {
        if enabled {
            on_press_cb(s);
        }
    })
    .on_a11y_action(move |s: &mut UiState, _key: &str, action: A11yAction, _| {
        if enabled && action == A11yAction::Click {
            on_a11y_cb(s);
            true
        } else {
            false
        }
    })
    .child(content)
}

/// SebChat `v0.10.2` cute notched-corner pixel-art Picnic toggle switch (`46×24` normal, `40×22`
/// compact) with spring-animated 3D beveled pixel keycap knob, optional `44px` mobile touch target,
/// disabled state, and full `role("switch")` accessibility. In `plain` mode renders a clean rounded
/// system switch.
#[allow(clippy::too_many_arguments)]
pub fn pixel_switch_touch(
    key: &str,
    a11y_label: &str,
    on: bool,
    compact: bool,
    mobile_touch: bool,
    enabled: bool,
    plain: bool,
    on_toggle: impl Fn(&mut UiState) + Clone + 'static,
) -> El {
    let (w, h): (f32, f32) = if compact { (40.0, 22.0) } else { (46.0, 24.0) };
    let th = ThemeColors::for_plain(plain);
    let on_press_cb = on_toggle.clone();
    let on_a11y_cb = on_toggle;

    let track = if plain {
        let knob = h - 6.0;
        let dx = if on { w - knob - 3.0 } else { 3.0 };
        let knob_el = el()
            .key("knob")
            .animated_changes()
            .size(knob, knob)
            .radius(knob * 0.5)
            .fill(if on { palette::WHITE } else { th.muted })
            .absolute(0.0, 3.0)
            .offset(dx, 0.0)
            .offset_motion(motion::SWITCH);
        el().size(w, h)
            .radius(h * 0.5)
            .fill(if on { th.key } else { th.surface })
            .border(1.5, if on { th.key } else { th.outline })
            .child(knob_el)
    } else {
        let px = 2.0;
        let knob = h;
        let dx = if on { w - knob } else { 0.0 };

        let cue_el = if on {
            let left_center_x = (px + (w - knob)) * 0.5;
            let cue_x = (left_center_x - 1.0).round();
            let cue_y = ((h - 6.0) * 0.5).round();
            el().size(2.0, 6.0)
                .fill(palette::PINK)
                .absolute(cue_x, cue_y)
        } else {
            let right_center_x = (knob + (w - px)) * 0.5;
            let cue_x = (right_center_x - 2.0).round();
            let cue_y = ((h - 4.0) * 0.5).round();
            el().size(4.0, 4.0)
                .border(1.0, palette::MUTED.alpha(0.65))
                .absolute(cue_x, cue_y)
        };

        let pip_xy = ((knob - 4.0) * 0.5).round();
        let knob_el = attach_notched_frame(
            el().key("knob")
                .animated_changes()
                .size(knob, knob)
                .absolute(0.0, 0.0)
                .offset(dx, 0.0)
                .offset_motion(motion::SWITCH),
            palette::SURFACE,
            palette::WHITE,
            palette::BUTTON_LOW,
            palette::OUTLINE,
            px,
            false,
        )
        .child(
            el().size(4.0, 4.0)
                .fill(if on { palette::KEY_HIGH } else { palette::LINE })
                .absolute(pip_xy, pip_xy),
        );

        let (track_fill, track_top_shadow, track_bottom_bevel) = if on {
            (
                palette::KEY,
                palette::KEY_LOW,
                palette::KEY_HIGH.alpha(0.35),
            )
        } else {
            (palette::CHECK, palette::BUTTON_LOW, palette::WASH)
        };
        attach_notched_frame(
            el().size(w, h),
            track_fill,
            track_top_shadow,
            track_bottom_bevel,
            palette::OUTLINE,
            px,
            false,
        )
        .child(cue_el)
        .child(knob_el)
    };

    let interactive = if mobile_touch {
        el().min_w(w)
            .min_h(metrics::MOBILE_TOUCH_MIN)
            .center()
            .child(track)
    } else {
        track
    };

    let mut sw = interactive
        .key(key)
        .role("switch")
        .label(a11y_label.to_string())
        .checked(on)
        .focusable(enabled)
        .disabled(!enabled)
        .opacity(if enabled { 1.0 } else { 0.45 })
        .hit()
        .cursor(if enabled {
            Cursor::Pointer
        } else {
            Cursor::Default
        });

    if enabled {
        sw = sw
            .hover_brightness(1.06)
            .press_brightness(0.94)
            .focus_ring(2.0, 2.0, th.accent);
    }

    sw.on_press(move |s: &mut UiState| {
        if enabled {
            on_press_cb(s);
        }
    })
    .on_a11y_action(move |s: &mut UiState, _key: &str, action: A11yAction, _| {
        if enabled && action == A11yAction::Click {
            on_a11y_cb(s);
            true
        } else {
            false
        }
    })
}

/// Segmented option strip (e.g. `简体`/`繁體`, `5..9`, `Horizontal`/`Vertical`, `Picnic`/`System`).
#[allow(clippy::too_many_arguments)]
pub fn segmented_row<T: Copy + PartialEq + 'static>(
    key_prefix: &str,
    options: &[(&str, T)],
    selected: T,
    enabled: bool,
    mobile: bool,
    locale: Locale,
    plain: bool,
    rubik_label: bool,
    on_select: impl Fn(&mut UiState, T) + Clone + 'static,
) -> El {
    let dense = options.len() >= 4;
    let mut r = row().items_center().gap(if dense { 4.0 } else { 6.0 });
    for (idx, &(label, val)) in options.iter().enumerate() {
        let key = format!("{key_prefix}-{idx}");
        let is_selected = val == selected;
        let cb = on_select.clone();
        r = r.child(pixel_button(
            ButtonOpts {
                key: &key,
                label,
                primary: is_selected,
                compact: true,
                mobile,
                enabled,
                locale,
                plain,
                rubik_label,
                ..ButtonOpts::secondary(&key, label, locale)
            },
            move |s| cb(s, val),
        ));
    }
    r
}

/// Single-line IME-ready notched Picnic text field with sunk-in top-left inner shade.
#[allow(clippy::too_many_arguments)]
pub fn text_field(
    key: &str,
    label_text: &str,
    placeholder: &str,
    enabled: bool,
    plain: bool,
    edit: &TextEdit,
    lens: impl for<'a> Fn(&'a mut UiState) -> &'a mut TextEdit + 'static,
) -> El {
    let th = ThemeColors::for_plain(plain);
    let a11y_name = if !label_text.is_empty() {
        label_text
    } else if !placeholder.is_empty() {
        placeholder
    } else {
        key
    };
    let field = text_input(edit, typo::body())
        .key(key)
        .label(a11y_name.to_string())
        .placeholder(placeholder, th.muted)
        .color(th.ink)
        .single_line()
        .no_focus_ring()
        .disabled(!enabled)
        .w_full()
        .min_h(22.0)
        .on_edit(lens);

    wrap_field_frame(label_text, enabled, plain, field)
}

/// Like [`text_field`], also invoking `on_submit` when Enter is pressed.
#[allow(clippy::too_many_arguments)]
pub fn text_field_submit(
    key: &str,
    label_text: &str,
    placeholder: &str,
    enabled: bool,
    plain: bool,
    edit: &TextEdit,
    lens: impl for<'a> Fn(&'a mut UiState) -> &'a mut TextEdit + 'static,
    on_submit: impl Fn(&mut UiState, &mut Tx) + 'static,
) -> El {
    let th = ThemeColors::for_plain(plain);
    let a11y_name = if !label_text.is_empty() {
        label_text
    } else if !placeholder.is_empty() {
        placeholder
    } else {
        key
    };
    let field = text_input(edit, typo::body())
        .key(key)
        .label(a11y_name.to_string())
        .placeholder(placeholder, th.muted)
        .color(th.ink)
        .single_line()
        .no_focus_ring()
        .disabled(!enabled)
        .w_full()
        .min_h(22.0)
        .on_edit(lens)
        .on_submit(on_submit);

    wrap_field_frame(label_text, enabled, plain, field)
}

/// Masked password field in a sunk-in notched Picnic frame with a show/hide visibility toggle
/// button, invoking `on_submit` on Enter.
#[allow(clippy::too_many_arguments)]
pub fn secret_field_submit(
    key: &str,
    label_text: &str,
    placeholder: &str,
    show_label: &str,
    hide_label: &str,
    enabled: bool,
    plain: bool,
    mobile: bool,
    secret: &SecretInput,
    lens: impl for<'a> Fn(&'a mut UiState) -> &'a mut SecretInput + 'static,
    on_submit: impl Fn(&mut UiState, &mut Tx) + 'static,
    on_toggle: impl Fn(&mut UiState) + Clone + 'static,
) -> El {
    let th = ThemeColors::for_plain(plain);
    let a11y_name = if !label_text.is_empty() {
        label_text
    } else if !placeholder.is_empty() {
        placeholder
    } else {
        key
    };
    let revealed = secret.is_revealed();
    let toggle_label = if revealed { hide_label } else { show_label };
    let bank = icons();
    let eye_sprite = match (revealed, plain) {
        (false, false) => &bank.eye_picnic,
        (true, false) => &bank.eye_off_picnic,
        (false, true) => &bank.eye_plain,
        (true, true) => &bank.eye_off_plain,
    };

    let field = secret_input(secret, typo::body())
        .key(key)
        .label(a11y_name.to_string())
        .placeholder(placeholder, th.muted)
        .color(th.ink)
        .no_focus_ring()
        .disabled(!enabled)
        .grow(1.0)
        .min_w(0.0)
        .min_h(22.0)
        .on_secret_edit(lens)
        .on_submit(on_submit);

    let on_press_cb = on_toggle.clone();
    let on_a11y_cb = on_toggle;
    let (toggle_w, toggle_h, toggle_my, toggle_mr) = if mobile {
        (
            metrics::MOBILE_TOUCH_MIN,
            metrics::MOBILE_TOUCH_MIN,
            -11.0,
            -10.0,
        )
    } else {
        (28.0, 24.0, -1.0, 0.0)
    };
    let mut toggle = el()
        .key(format!("{key}-toggle"))
        .role("button")
        .label(toggle_label.to_string())
        .focusable(enabled)
        .preserve_focus_on_press(true)
        .disabled(!enabled)
        .size(toggle_w, toggle_h)
        .my(toggle_my)
        .mr(toggle_mr)
        .center()
        .hit()
        .radius(if plain { 4.0 } else { 0.0 })
        .cursor(if enabled {
            Cursor::Pointer
        } else {
            Cursor::Default
        })
        .child(eye_sprite.view(2.0));

    if enabled {
        toggle = toggle
            .hover_fill(if plain {
                th.wash
            } else {
                palette::PINK.alpha(0.35)
            })
            .press_offset(0.0, 1.0)
            .press_brightness(0.92)
            .focus_ring(2.0, 1.0, th.accent);
    }

    let toggle = toggle
        .on_press(move |s: &mut UiState| {
            if enabled {
                on_press_cb(s);
            }
        })
        .on_a11y_action(move |s: &mut UiState, _key: &str, action: A11yAction, _| {
            if enabled && action == A11yAction::Click {
                on_a11y_cb(s);
                true
            } else {
                false
            }
        });

    let inner = row()
        .w_full()
        .items_center()
        .gap(6.0)
        .child(field)
        .child(toggle);

    wrap_field_frame(label_text, enabled, plain, inner)
}

fn wrap_field_frame(label_text: &str, enabled: bool, plain: bool, field: El) -> El {
    let th = ThemeColors::for_plain(plain);
    let box_el = if plain {
        el().w_full()
            .px(12.0)
            .py(9.0)
            .fill(th.field)
            .radius(5.0)
            .border(1.0, th.outline)
            .opacity(if enabled { 1.0 } else { 0.55 })
            .focus_within_ring(2.0, 1.0, th.accent)
            .child(field)
    } else {
        attach_notched_frame(
            el().w_full().px(14.0).py(10.0),
            palette::FIELD,
            palette::LINE,
            palette::FIELD,
            palette::OUTLINE,
            metrics::FRAME_PX,
            false,
        )
        .opacity(if enabled { 1.0 } else { 0.55 })
        .focus_within_ring(2.0, 1.0, palette::ACCENT)
        .child(field)
    };

    if label_text.is_empty() {
        return box_el;
    }

    col()
        .w_full()
        .gap(6.0)
        .child(text(label_text).font(typo::status_bold()).color(th.muted))
        .child(box_el)
}

/// Unified Settings row: `>= 44px` min height, vertically centered title + optional detail on the
/// left, trailing control aligned flush right.
pub fn settings_row(
    title: &str,
    subtitle: Option<&str>,
    enabled: bool,
    plain: bool,
    trailing: El,
) -> El {
    let th = ThemeColors::for_plain(plain);
    let mut left = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(text(title).font(typo::body()).color(th.ink).wrap());
    if let Some(sub) = subtitle
        && !sub.is_empty()
    {
        left = left.child(text(sub).font(typo::status()).color(th.muted).wrap());
    }
    row()
        .w_full()
        .min_h(metrics::SETTINGS_ROW_MIN_H)
        .items_center()
        .gap(metrics::SETTINGS_ROW_GAP)
        .opacity(if enabled { 1.0 } else { 0.5 })
        .child(left)
        .child(trailing)
}

/// Clickable navigation row with a right pixel chevron (`>`), aligned flush with [`settings_row`].
pub fn nav_row(
    key: &str,
    title: &str,
    subtitle: &str,
    enabled: bool,
    plain: bool,
    on_click: impl Fn(&mut UiState) + Clone + 'static,
) -> El {
    let bank = icons();
    let th = ThemeColors::for_plain(plain);
    let on_press_cb = on_click.clone();
    let on_a11y_cb = on_click;

    let mut left = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(text(title).font(typo::body()).color(th.ink).wrap());
    if !subtitle.is_empty() {
        left = left.child(text(subtitle).font(typo::status()).color(th.muted).wrap());
    }

    let mut item = row()
        .key(key)
        .role("button")
        .label(title.to_string())
        .focusable(enabled)
        .disabled(!enabled)
        .w_full()
        .min_h(metrics::SETTINGS_ROW_MIN_H)
        .py(4.0)
        .radius(6.0)
        .items_center()
        .gap(metrics::SETTINGS_ROW_GAP)
        .opacity(if enabled { 1.0 } else { 0.5 })
        .hit()
        .cursor(if enabled {
            Cursor::Pointer
        } else {
            Cursor::Default
        })
        .child(left)
        .child(bank.chevron.view(2.0));

    if enabled {
        item = item
            .hover_fill(th.wash)
            .press_brightness(0.96)
            .focus_ring(2.0, 1.0, th.accent);
    }

    item.on_press(move |s: &mut UiState| {
        if enabled {
            on_press_cb(s);
        }
    })
    .on_a11y_action(move |s: &mut UiState, _k: &str, action: A11yAction, _| {
        if enabled && action == A11yAction::Click {
            on_a11y_cb(s);
            true
        } else {
            false
        }
    })
}

/// Flexible full-width Picnic progress bar (`fraction` in `0.0..=1.0`).
pub fn progress_bar_flex(fraction: f32, height: f32, plain: bool) -> El {
    let th = ThemeColors::for_plain(plain);
    let clamped = fraction.clamp(0.0, 1.0);
    let fill_grow = clamped.max(0.0001);
    let rem_grow = (1.0 - clamped).max(0.0001);
    let mut bar = row()
        .w_full()
        .h(height)
        .fill(th.field)
        .border(if plain { 1.0 } else { 2.0 }, th.outline)
        .padding(2.0);
    if plain {
        bar = bar.radius(4.0);
    }
    if clamped > 0.001 {
        let mut fill_el = el().w(0.0).h_full().grow(fill_grow).fill(th.key);
        if !plain && height >= 8.0 {
            fill_el = fill_el.child(
                el().pin(Some(0.0), Some(0.0), Some(0.0), None)
                    .h(2.0)
                    .fill(palette::WHITE.alpha(0.35)),
            );
        }
        bar = bar.child(fill_el);
    }
    if clamped < 0.999 {
        bar = bar.child(el().w(0.0).h_full().grow(rem_grow));
    }
    bar
}

/// Live preview of SebType's candidate window (Picnic vs System style, horizontal vs vertical,
/// page size `5..=9`, font size, and pinyin row).
pub fn candidate_sample(
    picnic: bool,
    vertical: bool,
    count: i32,
    font_size: f32,
    pinyin_row: bool,
) -> El {
    const WORDS: &[&str] = &["你好", "你号", "拟好", "你", "呢", "泥", "尼", "妮", "倪"];
    let bank = icons();
    let count = (count as usize).clamp(1, WORDS.len());
    let label_sep = if picnic { ". " } else { " " };
    let pad_x = if picnic { 4.0 } else { 5.0 };
    let pad_y = if picnic { 3.0 } else { 1.0 };
    let pick = if picnic {
        palette::KEY
    } else {
        rgb_hex(0x808080)
    };
    let ink = if picnic { palette::INK } else { Color::BLACK };
    let bg = if picnic {
        palette::SURFACE
    } else {
        Color::WHITE
    };
    let border_col = if picnic {
        palette::OUTLINE
    } else {
        rgb_hex(0xC0C0C0)
    };

    let mut right_col = col().gap(if picnic { 2.0 } else { 4.0 });

    if pinyin_row || picnic {
        let mut top_row = row().w_full().items_center().gap(6.0);
        if pinyin_row {
            let mut pill = el().px(if picnic { pad_x } else { 0.0 }).py(pad_y);
            if picnic {
                pill = pill.fill(palette::PINK).radius(2.0);
            }
            pill = pill.child(
                text("ni hao")
                    .font(typo::candidate(if picnic {
                        font_size
                    } else {
                        font_size * 0.85
                    }))
                    .color(if picnic { ink } else { rgb_hex(0x555555) }),
            );
            top_row = top_row.child(pill);
        }
        top_row = top_row.child(spacer());
        if picnic {
            top_row = top_row
                .child(el().opacity(0.4).child(bank.chevron_left.view(1.5)))
                .child(bank.chevron.view(1.5));
        }
        right_col = right_col.child(top_row);
    }

    let make_cand = |i: usize, w: &str| {
        let mut item = el().px(pad_x).py(pad_y);
        if i == 0 {
            item = item.fill(pick);
            if picnic {
                item = item.radius(2.0);
            }
        }
        item.child(
            text(format!("{}{label_sep}{w}", i + 1))
                .font(typo::candidate(font_size))
                .color(if i == 0 { palette::WHITE } else { ink }),
        )
    };

    if vertical {
        let mut list = col().gap(2.0);
        for (i, w) in WORDS.iter().take(count).enumerate() {
            list = list.child(make_cand(i, w));
        }
        right_col = right_col.child(list);
    } else {
        let mut list = row().items_center().gap(if picnic { 2.0 } else { 6.0 });
        for (i, w) in WORDS.iter().take(count).enumerate() {
            list = list.child(make_cand(i, w));
        }
        right_col = right_col.child(list);
    }

    let mut content = row()
        .py(6.0)
        .pl(if picnic { 9.0 } else { 6.0 })
        .pr(if picnic { 8.0 } else { 6.0 })
        .gap(9.0);

    if picnic {
        let pig_h = (font_size * 1.448 + 7.5) * 10.0 / 7.0;
        let pig_w = pig_h * 158.0 / 160.0;
        content = content.child(el().pt(2.0).child(bank.pig_sample_view(pig_w, pig_h)));
    }
    content = content.child(right_col);

    el().fill(bg)
        .radius(if picnic { 4.0 } else { 2.0 })
        .border(2.0, border_col)
        .child(content)
}

/// Top header bar shared by narrow/mobile stacked navigation and sub-screens.
pub fn screen_header(
    back_key: &str,
    title: &str,
    locale: Locale,
    mobile: bool,
    plain: bool,
    on_back: impl Fn(&mut UiState) + Clone + 'static,
) -> El {
    let bank = icons();
    let t = Strs::new(locale);
    let th = ThemeColors::for_plain(plain);
    let back_label = t.tr("Back", "返回", "戻る");
    row()
        .w_full()
        .items_center()
        .gap(12.0)
        .child(pixel_button(
            ButtonOpts {
                key: back_key,
                label: back_label,
                icon: Some(&bank.previous),
                icon_scale: 2.0,
                compact: true,
                mobile,
                locale,
                plain,
                ..ButtonOpts::secondary(back_key, back_label, locale)
            },
            on_back,
        ))
        .child(
            heading_text(title, locale, 22.0, plain)
                .color(th.ink)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
}

// --- Chunky berry-pink Picnic scrollbar (ported verbatim from SebChat v0.10.2) ---

const PICNIC_SCROLLBAR_W: f32 = 12.0;
const PICNIC_SCROLLBAR_HIT_W: f32 = 14.0;
const PICNIC_SCROLLBAR_RIGHT_INSET: f32 = 4.0;
const PICNIC_SCROLLBAR_V_INSET: f32 = 6.0;
const PICNIC_SCROLLBAR_MIN_THUMB: f32 = 42.0;
const PICNIC_SCROLLBAR_BORDER: f32 = 2.0;
const PICNIC_SCROLLBAR_CACHE_CAP: usize = 128;

#[derive(Clone, Copy, Debug)]
struct ScrollBarMetrics {
    thumb_y: f32,
    thumb_h: f32,
    travel: f32,
    max_y: f32,
}

struct PicnicScrollBarState {
    hit_rect: Live<[f32; 4]>,
    track: Live<[f32; 4]>,
    thumb: Live<[f32; 4]>,
    thumb_hi_top: Live<[f32; 4]>,
    thumb_hi_left: Live<[f32; 4]>,
    thumb_fill: Live<Color>,
    opacity: Live<f32>,
    metrics: Cell<Option<ScrollBarMetrics>>,
    hovered: Cell<bool>,
    pressed: Cell<bool>,
    drag_start_thumb_y: Cell<f32>,
}

impl PicnicScrollBarState {
    fn new() -> Self {
        Self {
            hit_rect: Live::new([0.0; 4]),
            track: Live::new([0.0; 4]),
            thumb: Live::new([0.0; 4]),
            thumb_hi_top: Live::new([0.0; 4]),
            thumb_hi_left: Live::new([0.0; 4]),
            thumb_fill: Live::new(palette::KEY_HIGH),
            opacity: Live::new(0.0),
            metrics: Cell::new(None),
            hovered: Cell::new(false),
            pressed: Cell::new(false),
            drag_start_thumb_y: Cell::new(0.0),
        }
    }

    fn sync_thumb_fill(&self) {
        let color = if self.hovered.get() || self.pressed.get() {
            palette::KEY
        } else {
            palette::KEY_HIGH
        };
        self.thumb_fill.snap(color);
    }

    fn set_hovered(&self, inside: bool) {
        self.hovered.set(inside);
        self.sync_thumb_fill();
    }

    fn update_scroll(&self, pos: ScrollPos) {
        let vw = if pos.drawn[0] > 0.0 {
            pos.drawn[0]
        } else {
            pos.viewport[0]
        };
        let vh = if pos.drawn[1] > 0.0 {
            pos.drawn[1]
        } else {
            pos.viewport[1]
        };
        let max_y = pos.max[1];
        let track_h = (vh - 2.0 * PICNIC_SCROLLBAR_V_INSET).max(0.0);
        let overflows = vh > 0.0 && max_y > 0.5 && track_h > 0.0;
        if !overflows {
            self.hit_rect.snap([0.0; 4]);
            self.track.snap([0.0; 4]);
            self.thumb.snap([0.0; 4]);
            self.thumb_hi_top.snap([0.0; 4]);
            self.thumb_hi_left.snap([0.0; 4]);
            self.opacity.snap(0.0);
            self.metrics.set(None);
            self.pressed.set(false);
            self.hovered.set(false);
            self.thumb_fill.snap(palette::KEY_HIGH);
            return;
        }
        let content_h = vh + max_y;
        let thumb_h = (track_h * vh / content_h)
            .max(PICNIC_SCROLLBAR_MIN_THUMB)
            .min(track_h);
        let travel = (track_h - thumb_h).max(0.0);
        let ratio = (pos.offset[1] / max_y).clamp(0.0, 1.0);
        let thumb_y = ratio * travel;
        let hit_pad = (PICNIC_SCROLLBAR_HIT_W - PICNIC_SCROLLBAR_W) * 0.5;
        let track_x = (vw - PICNIC_SCROLLBAR_W - PICNIC_SCROLLBAR_RIGHT_INSET).max(0.0);
        let hit_x = (track_x - hit_pad).max(0.0);
        let track_local_x = track_x - hit_x;
        let b = PICNIC_SCROLLBAR_BORDER;
        let inner_w = (PICNIC_SCROLLBAR_W - 2.0 * b).max(0.0);
        let inner_h = (thumb_h - 2.0 * b).max(0.0);
        self.hit_rect.snap([
            hit_x,
            PICNIC_SCROLLBAR_V_INSET,
            PICNIC_SCROLLBAR_HIT_W,
            track_h,
        ]);
        self.track
            .snap([track_local_x, 0.0, PICNIC_SCROLLBAR_W, track_h]);
        self.thumb.snap([0.0, thumb_y, PICNIC_SCROLLBAR_W, thumb_h]);
        self.thumb_hi_top.snap([b, b, inner_w, b.min(inner_h)]);
        self.thumb_hi_left.snap([b, b, b.min(inner_w), inner_h]);
        self.opacity.snap(1.0);
        self.metrics.set(Some(ScrollBarMetrics {
            thumb_y,
            thumb_h,
            travel,
            max_y,
        }));
    }

    fn handle_drag(&self, target: &str, d: &Drag, tx: &mut Tx) {
        match d.phase {
            Phase::Down => {
                let Some(m) = self.metrics.get() else {
                    return;
                };
                self.pressed.set(true);
                self.sync_thumb_fill();
                if d.y >= m.thumb_y && d.y <= m.thumb_y + m.thumb_h {
                    self.drag_start_thumb_y.set(m.thumb_y);
                } else {
                    let target_top = (d.y - m.thumb_h * 0.5).clamp(0.0, m.travel);
                    self.drag_start_thumb_y.set(target_top);
                    let target_scroll = if m.travel > 0.0 {
                        (target_top / m.travel) * m.max_y
                    } else {
                        0.0
                    };
                    tx.scroll_to_y_f64(target, f64::from(target_scroll));
                }
            }
            Phase::Move => {
                if !self.pressed.get() {
                    return;
                }
                let Some(m) = self.metrics.get() else {
                    return;
                };
                let target_top = (self.drag_start_thumb_y.get() + d.dy).clamp(0.0, m.travel);
                let target_scroll = if m.travel > 0.0 {
                    (target_top / m.travel) * m.max_y
                } else {
                    0.0
                };
                tx.scroll_to_y_f64(target, f64::from(target_scroll));
            }
            Phase::Up => {
                self.pressed.set(false);
                self.sync_thumb_fill();
            }
        }
    }
}

#[derive(Default)]
struct PicnicBarStore(HashMap<String, Rc<PicnicScrollBarState>>);

fn kept_picnic_bar(area_path: &str) -> Rc<PicnicScrollBarState> {
    let slot = runtime_slot(PicnicBarStore::default, None);
    let mut guard = slot.borrow_mut();
    if let Some(existing) = guard.0.get(area_path) {
        return Rc::clone(existing);
    }
    if guard.0.len() >= PICNIC_SCROLLBAR_CACHE_CAP {
        guard.0.retain(|_, bar| Rc::strong_count(bar) > 1);
        if guard.0.len() >= PICNIC_SCROLLBAR_CACHE_CAP {
            guard.0.clear();
        }
    }
    let created = Rc::new(PicnicScrollBarState::new());
    guard.0.insert(area_path.to_owned(), Rc::clone(&created));
    created
}

/// Reusable vertical scrollable pane with SebChat `v0.10.2`'s chunky berry-pink Picnic scrollbar
/// on Desktop (auto-hidden when content fits) and touch-friendly scrolling on Mobile.
pub fn picnic_scroll_pane(key: &str, show_scrollbar: bool, content: El) -> El {
    picnic_scroll_pane_tail(key, show_scrollbar, None, content)
}

/// Callback pair `(margin_px, on_tail_gap)` for [`picnic_scroll_pane_tail`].
pub type ScrollTailObserver = (f32, fn(&mut UiState, bool) -> bool);

/// Like [`picnic_scroll_pane`], also attaching an `on_scroll_tail_gap_if(margin, cb)` observer
/// directly on the scroll viewport for zero-overhead infinite-scroll pagination.
pub fn picnic_scroll_pane_tail(
    key: &str,
    show_scrollbar: bool,
    tail_observer: Option<ScrollTailObserver>,
    content: El,
) -> El {
    let attach_tail = |mut vp: El| {
        if let Some((margin, cb)) = tail_observer {
            vp = vp.on_scroll_tail_gap_if(margin, cb);
        }
        vp
    };

    if !show_scrollbar {
        return attach_tail(
            col()
                .key(key)
                .w_full()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(content),
        );
    }

    let scroll_key = key.to_owned();
    let area_key = format!("{key}-area");
    let hit_key = format!("{key}-scrollbar-hit");
    let track_key = format!("{key}-scrollbar");
    let thumb_key = format!("{key}-scrollbar-thumb");

    let viewport = attach_tail(
        col()
            .key(key)
            .w_full()
            .grow(1.0)
            .shrink()
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .child(content)
            .bind_path(|viewport_path, patch| {
                let area_path = viewport_path.rsplit_once('/').map_or("", |(p, _)| p);
                let bar = kept_picnic_bar(area_path);
                patch.on_scroll_offset(move |pos| bar.update_scroll(pos));
            }),
    );

    col()
        .key(area_key)
        .child(viewport)
        .bind_path(move |area_path, patch| {
            let bar = kept_picnic_bar(area_path);
            let target = child_path(area_path, &scroll_key);
            let bar_hover = Rc::clone(&bar);
            let bar_drag = Rc::clone(&bar);
            let drag_target = target.clone();
            let thumb = el()
                .key(thumb_key.clone())
                .absolute(0.0, 0.0)
                .live_rect(&bar.thumb)
                .live_fill(&bar.thumb_fill)
                .border(PICNIC_SCROLLBAR_BORDER, palette::OUTLINE)
                .child(
                    el().absolute(0.0, 0.0)
                        .live_rect(&bar.thumb_hi_top)
                        .fill(palette::WHITE),
                )
                .child(
                    el().absolute(0.0, 0.0)
                        .live_rect(&bar.thumb_hi_left)
                        .fill(palette::WHITE),
                );
            let track = el()
                .key(track_key.clone())
                .absolute(0.0, 0.0)
                .live_rect(&bar.track)
                .fill(palette::FIELD)
                .border(PICNIC_SCROLLBAR_BORDER, palette::LINE)
                .child(thumb);
            let hit_strip = el()
                .key(hit_key.clone())
                .absolute(0.0, 0.0)
                .live_rect(&bar.hit_rect)
                .live_opacity(&bar.opacity)
                .cursor(Cursor::Pointer)
                .a11y_hidden()
                .wheel_scrolls(target)
                .on_hover_change_any(move |inside, tx| {
                    tx.live_only();
                    bar_hover.set_hovered(inside);
                })
                .on_drag_any(move |d, tx| {
                    tx.live_only();
                    bar_drag.handle_drag(&drag_target, d, tx);
                })
                .child(track);
            patch.child(hit_strip);
        })
}
