//! Root screen router adapting seamlessly between Desktop (Picnic frameless `WindowBody` +
//! `54 px` `TitleBar`) and Mobile (full-screen safe-area layout), plus global toast overlay.

pub mod chrome;
pub mod configurator;
pub mod import;
pub mod setup;

use rune::{BackGestureEvent, Cx, El, Key, KeyEvent, MotionIntent, Tx, col, el, row, text};

use crate::i18n::{Locale, Strs};
use crate::model::{AppMode, FormFactor, LayoutMode, Msg, UiState};
use crate::theme::{ThemeColors, metrics, motion, palette, typo};
use crate::widgets::{ButtonOpts, pixel_button, pixel_frame};

/// Read-only viewport and platform metrics threaded to every screen builder.
#[derive(Clone, Copy, Debug)]
pub struct ViewCtx {
    pub width: f32,
    pub height: f32,
    pub scale: f32,
    /// `[top, right, bottom, left]` safe-area insets (notches / navigation bar on Mobile).
    pub safe_area: [f32; 4],
    pub keyboard_inset: f32,
    pub layout: LayoutMode,
}

impl ViewCtx {
    #[inline]
    pub fn top_pad(&self, base: f32) -> f32 {
        base + self.safe_area[0]
    }

    #[inline]
    pub fn bottom_pad(&self, base: f32) -> f32 {
        base + self.safe_area[2].max(self.keyboard_inset)
    }

    #[inline]
    pub fn left_pad(&self, base: f32) -> f32 {
        base + self.safe_area[3]
    }

    #[inline]
    pub fn right_pad(&self, base: f32) -> f32 {
        base + self.safe_area[1]
    }
}

/// Top-level Rune `view` function for `sebtype-ui`.
pub fn root_view(state: &UiState, cx: &mut Cx<UiState>) -> El {
    // CRITICAL (Phase 0 §2.4): Set BCP-47 language tag before shaping/layout so OS CJK fallback
    // selects exact regional glyphs for `en`, `zh-Hans`, `zh-Hant`, and `ja`.
    rune::text::set_language(Some(state.locale.bcp47()));

    let (vw, vh) = cx.window_size();
    let scale = cx.env().scale.max(1.0);
    crate::art::set_display_scale(scale);
    let safe_area = cx.safe_area();
    let keyboard_inset = cx.keyboard_inset();

    if state.form_factor == FormFactor::Mobile {
        return mobile_root_view(state, vw, vh, scale, safe_area, keyboard_inset);
    }

    desktop_root_view(state, cx, vw, vh, scale, safe_area, keyboard_inset)
}

fn mobile_root_view(
    state: &UiState,
    vw: f32,
    vh: f32,
    scale: f32,
    safe_area: [f32; 4],
    keyboard_inset: f32,
) -> El {
    let layout = LayoutMode::from_viewport(FormFactor::Mobile, vw);
    let ctx = ViewCtx {
        width: vw,
        height: vh,
        scale,
        safe_area,
        keyboard_inset,
        layout,
    };
    let plain = state.is_plain();
    let th = ThemeColors::for_plain(plain);

    let body = match state.mode {
        AppMode::Configurator => configurator::view(state, &ctx),
        AppMode::Setup => setup::view(state, &ctx),
        AppMode::Import => import::view(state, &ctx),
    };

    let mut root = el()
        .key("sebtype-root")
        .instant_changes()
        .w_full()
        .h_full()
        .fill(th.bg)
        .on_key_preview(|s, ev, tx| handle_global_key(s, ev, tx, true))
        .child(body);

    if state.can_go_back() {
        root = root.on_back_gesture(|s: &mut UiState, ev: BackGestureEvent, _| match ev {
            BackGestureEvent::Committed => s.handle_back(),
            BackGestureEvent::Started { .. }
            | BackGestureEvent::Progressed { .. }
            | BackGestureEvent::Cancelled => s.can_go_back(),
        });
    }

    if state.toast != Msg::None {
        root = root.child(toast_overlay(
            state.toast,
            &state.toast_arg,
            state.locale,
            ctx.bottom_pad(18.0),
        ));
    }

    root
}

fn desktop_root_view(
    state: &UiState,
    cx: &mut Cx<UiState>,
    vw: f32,
    vh: f32,
    scale: f32,
    safe_area: [f32; 4],
    keyboard_inset: f32,
) -> El {
    let maximized = cx.is_maximized();
    let fullscreen = cx.is_full_screen();
    let framed = !maximized && !fullscreen;
    let plain = state.is_plain();
    let th = ThemeColors::for_plain(plain);

    let (inner_w, inner_h) =
        chrome::window_body_inner_size(vw, vh, framed, state.opaque_chrome, plain);
    let body_w = inner_w;
    let body_h = (inner_h - metrics::TITLEBAR_HEIGHT).max(0.0);

    let ctx = ViewCtx {
        width: body_w,
        height: body_h,
        scale,
        safe_area,
        keyboard_inset,
        layout: LayoutMode::from_viewport(FormFactor::Desktop, body_w),
    };

    let main_area = match state.mode {
        AppMode::Configurator => configurator::view(state, &ctx),
        AppMode::Setup => setup::view(state, &ctx),
        AppMode::Import => import::view(state, &ctx),
    };

    let mut body_stack = el()
        .key("desktop-body")
        .w_full()
        .h(0.0)
        .grow(1.0)
        .min_h(0.0)
        .fill(th.bg)
        .child(main_area);

    if !plain {
        body_stack = body_stack.child(chrome::title_bar_drop_shadow());
    }

    if state.toast != Msg::None {
        body_stack = body_stack.child(toast_overlay(
            state.toast,
            &state.toast_arg,
            state.locale,
            18.0,
        ));
    }

    let badge = if state.mode == AppMode::Setup {
        setup::step_badge(state)
    } else {
        None
    };

    let inner_col = col()
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(chrome::title_bar(state, maximized, badge))
        .child(body_stack);

    let narrow = ctx.layout.is_narrow();
    el().key("sebtype-root")
        .instant_changes()
        .w_full()
        .h_full()
        .on_key_preview(move |s, ev, tx| handle_global_key(s, ev, tx, narrow))
        .child(chrome::window_body(
            vw,
            vh,
            framed,
            state.opaque_chrome,
            plain,
            inner_col,
        ))
}

fn handle_global_key(state: &mut UiState, ev: &KeyEvent, _tx: &mut Tx, narrow: bool) -> bool {
    if ev.key == Key::Escape {
        return state.handle_back_in(narrow);
    }
    false
}

fn toast_overlay(msg: Msg, arg: &str, locale: Locale, bottom: f32) -> El {
    let t = Strs::new(locale);
    let label = t.toast_message(msg, arg);
    let is_error = matches!(
        msg,
        Msg::Failed
            | Msg::NotABackup
            | Msg::PinyinLettersOnly
            | Msg::ReadingHiraganaOnly
            | Msg::WordsChanged
            | Msg::WordGone
            | Msg::SyncDeleteFailed
    );
    let fill = if is_error {
        palette::PINK
    } else {
        palette::SURFACE
    };
    let bar = row()
        .items_center()
        .gap(10.0)
        .child(
            text(label)
                .font(typo::status_bold())
                .color(if is_error {
                    palette::ERROR
                } else {
                    palette::INK
                })
                .wrap(),
        )
        .child(pixel_button(
            ButtonOpts {
                key: "global-toast-close",
                label: "×",
                compact: true,
                locale,
                rubik_label: true,
                ..ButtonOpts::secondary("global-toast-close", "×", locale)
            },
            |s| {
                s.toast = Msg::None;
                s.toast_arg.clear();
            },
        ));

    el().key("global-toast-layer")
        .pin(Some(16.0), None, Some(16.0), Some(bottom))
        .center()
        .animated_changes()
        .motion_intent(MotionIntent::OVERSHOOT)
        .transition(motion::toast_pop())
        .transition_motion(motion::POP, motion::EXIT_TWEEN)
        .child(
            pixel_frame(false, fill, 10.0, 0.0)
                .mount_whole()
                .instant_changes()
                .max_w(520.0)
                .child(bar),
        )
}
