//! Frameless desktop window chrome matching SebChat `v0.10.2` (`WindowBody` + `54 px` `TitleBar`),
//! plus opaque-frame Windows RDP fallback (#471) and Setup Wizard System-style (`plain`) frame.

use rune::a11y::Action as A11yAction;
use rune::{Cursor, El, ResizeEdge, Tx, el, row, spacer};

use crate::art::{Sprite, icons};
use crate::i18n::Strs;
use crate::model::{UiEvent, UiState};
use crate::theme::{ThemeColors, metrics, motion, palette};
use crate::widgets::{attach_notched_frame, brand_title};

/// Computes the inner content `(width, height)` inside [`window_body`] for a desktop window of
/// logical size `(vw, vh)`.
#[inline]
pub fn window_body_inner_size(
    vw: f32,
    vh: f32,
    framed: bool,
    opaque_chrome: bool,
    plain: bool,
) -> (f32, f32) {
    if !framed {
        return (vw.max(0.0), vh.max(0.0));
    }
    if plain {
        let inset = if opaque_chrome {
            1.0
        } else {
            metrics::PLAIN_FRAME_MARGIN + 1.0
        };
        return ((vw - 2.0 * inset).max(0.0), (vh - 2.0 * inset).max(0.0));
    }
    let drop = if opaque_chrome {
        0.0
    } else {
        metrics::WINDOW_DROP
    };
    let inset = drop + 5.0 * metrics::WINDOW_PIXEL;
    ((vw - inset).max(0.0), (vh - inset).max(0.0))
}

/// Wraps `inner` in SebChat `v0.10.2`'s chunky notched `6 px` Picnic frame + `9 px` hard drop
/// shadow + native [`window_edges`] resize grips (or opaque square border when `opaque_chrome`
/// is true on Windows RDP, or clean grey 1 px System frame when `plain` is true).
/// When maximized/fullscreen (`framed == false`), renders `inner` full-bleed.
pub fn window_body(
    vw: f32,
    vh: f32,
    framed: bool,
    opaque_chrome: bool,
    plain: bool,
    inner: El,
) -> El {
    let mut root = el().key("window-body").size(vw, vh);

    if !framed {
        return root.child(
            el().key("window-inner")
                .absolute(0.0, 0.0)
                .size(vw.max(0.0), vh.max(0.0))
                .clip_rounded(0.0)
                .child(inner),
        );
    }

    if plain {
        if opaque_chrome {
            let bw = 1.0;
            root = root
                .fill(palette::PLAIN_OUTLINE)
                .child(
                    el().key("window-inner")
                        .absolute(bw, bw)
                        .size((vw - 2.0 * bw).max(0.0), (vh - 2.0 * bw).max(0.0))
                        .clip_rounded(0.0)
                        .child(inner),
                )
                .child(window_edges(vw, vh));
            return root;
        }
        // System-style transparent frame: 4-step soft even translucent shadow (CPU-safe, zero GPU
        // blur) + crisp 1 px #B4B4B4 border at x=10, y=10 (matching `pc/configurator/test.sh`).
        let m = metrics::PLAIN_FRAME_MARGIN;
        let fw = (vw - 2.0 * m).max(0.0);
        let fh = (vh - 2.0 * m).max(0.0);
        root = root
            .child(
                el().absolute(m - 5.0, m - 2.0)
                    .size(fw + 10.0, (fh + m + 2.0).max(0.0))
                    .radius(8.0)
                    .fill(palette::PLAIN_SHADOW_1),
            )
            .child(
                el().absolute(m - 3.0, m - 1.0)
                    .size(fw + 6.0, (fh + 8.0).max(0.0))
                    .radius(6.0)
                    .fill(palette::PLAIN_SHADOW_2),
            )
            .child(
                el().absolute(m - 2.0, m)
                    .size(fw + 4.0, (fh + 5.0).max(0.0))
                    .radius(4.0)
                    .fill(palette::PLAIN_SHADOW_3),
            )
            .child(
                el().absolute(m - 1.0, m + 1.0)
                    .size(fw + 2.0, (fh + 2.0).max(0.0))
                    .radius(2.0)
                    .fill(palette::PLAIN_SHADOW_4),
            )
            // Crisp 1 px #B4B4B4 system outline
            .child(
                el().absolute(m, m)
                    .size(fw, fh)
                    .fill(palette::PLAIN_OUTLINE),
            )
            .child(
                el().key("window-inner")
                    .absolute(m + 1.0, m + 1.0)
                    .size((fw - 2.0).max(0.0), (fh - 2.0).max(0.0))
                    .clip_rounded(0.0)
                    .child(inner),
            )
            .child(window_edges(vw, vh));
        return root;
    }

    let p = metrics::WINDOW_PIXEL;
    let drop = if opaque_chrome {
        0.0
    } else {
        metrics::WINDOW_DROP
    };
    let w = (vw - drop).max(0.0);
    let h = (vh - drop).max(0.0);

    if !opaque_chrome {
        // 1. Hard right & bottom pixel drop shadow (`palette::DROP`)
        root = root
            .child(
                el().absolute(w, drop + p)
                    .size(drop, (h - drop - p).max(0.0))
                    .fill(palette::DROP),
            )
            .child(
                el().absolute(drop + p, h)
                    .size((w - 2.0 * p).max(0.0), drop)
                    .fill(palette::DROP),
            )
            .child(
                el().absolute(w + drop - p, h)
                    .size(p, (drop - p).max(0.0))
                    .fill(palette::DROP),
            )
            .child(el().absolute(w - p, h - p).size(p, p).fill(palette::DROP));

        // 2. Notched thick outer outline (`palette::OUTLINE`), `6×6` notched corners
        root = root
            .child(
                el().absolute(p, 0.0)
                    .size((w - 2.0 * p).max(0.0), h)
                    .fill(palette::OUTLINE),
            )
            .child(
                el().absolute(0.0, p)
                    .size(w, (h - 2.0 * p).max(0.0))
                    .fill(palette::OUTLINE),
            );
    } else {
        // Opaque RDP / software-chrome fallback: full square Picnic outline (zero transparent corners)
        root = root.fill(palette::OUTLINE);
    }

    // 3. Chunky 3D bevel (`BUTTON_LOW` right/bottom shade + `#FFFFFF` top/left highlight)
    root = root
        .child(
            el().absolute(p, p)
                .size((w - 2.0 * p).max(0.0), (h - 2.0 * p).max(0.0))
                .fill(palette::BUTTON_LOW),
        )
        .child(
            el().absolute(p, p)
                .size((w - 4.0 * p).max(0.0), (h - 4.0 * p).max(0.0))
                .fill(palette::WHITE),
        );

    // 4. Clipped inner window body
    let inner_w = (w - 5.0 * p).max(0.0);
    let inner_h = (h - 5.0 * p).max(0.0);
    root = root.child(
        el().key("window-inner")
            .absolute(2.0 * p, 2.0 * p)
            .size(inner_w, inner_h)
            .clip_rounded(0.0)
            .child(inner),
    );

    // 5. Native compositor/OS window edge & corner resize grips
    root.child(window_edges(w, h))
}

/// 6px edge strips and 12×12px corner grips wired to Rune's native `.window_resize(...)`.
fn window_edges(w: f32, h: f32) -> El {
    let e = metrics::WINDOW_EDGE_GRIP;
    let c = 2.0 * e;
    el().key("window-edges")
        .absolute(0.0, 0.0)
        .size(w, h)
        .child(
            el().key("window-edge-w")
                .absolute(0.0, 0.0)
                .size(e, h)
                .window_resize(ResizeEdge::West),
        )
        .child(
            el().key("window-edge-e")
                .absolute((w - e).max(0.0), 0.0)
                .size(e, h)
                .window_resize(ResizeEdge::East),
        )
        .child(
            el().key("window-edge-n")
                .absolute(0.0, 0.0)
                .size(w, e)
                .window_resize(ResizeEdge::North),
        )
        .child(
            el().key("window-edge-s")
                .absolute(0.0, (h - e).max(0.0))
                .size(w, e)
                .window_resize(ResizeEdge::South),
        )
        .child(
            el().key("window-edge-nw")
                .absolute(0.0, 0.0)
                .size(c, c)
                .window_resize(ResizeEdge::NorthWest),
        )
        .child(
            el().key("window-edge-se")
                .absolute((w - c).max(0.0), (h - c).max(0.0))
                .size(c, c)
                .window_resize(ResizeEdge::SouthEast),
        )
        .child(
            el().key("window-edge-ne")
                .absolute((w - c).max(0.0), 0.0)
                .size(c, c)
                .window_resize(ResizeEdge::NorthEast),
        )
        .child(
            el().key("window-edge-sw")
                .absolute(0.0, (h - c).max(0.0))
                .size(c, c)
                .window_resize(ResizeEdge::SouthWest),
        )
}

/// Custom 54 px Picnic `TitleBar` (matching SebChat `v0.10.2`), with `.window_drag()` across
/// the title region and `.no_window_drag()` protecting the optional badge and 40×34 pixel window
/// control buttons (`Minimize`, `Maximize`/`Restore`, `Close`).
pub fn title_bar(state: &UiState, maximized: bool, trailing_badge: Option<El>) -> El {
    let bank = icons();
    let t = Strs::new(state.locale);
    let plain = state.is_plain();
    let th = ThemeColors::for_plain(plain);

    let mut right_controls = row().items_center().gap(8.0).no_window_drag();
    if let Some(badge) = trailing_badge {
        right_controls = right_controls.child(badge);
    }

    let min_icon = if plain {
        &bank.minimize_plain
    } else {
        &bank.minimize
    };
    let max_icon = match (maximized, plain) {
        (true, false) => &bank.restore,
        (true, true) => &bank.restore_plain,
        (false, false) => &bank.maximize,
        (false, true) => &bank.maximize_plain,
    };
    let close_icon = if plain {
        &bank.close_plain
    } else {
        &bank.close
    };

    right_controls = right_controls
        .child(window_button(
            0,
            "titlebar-minimize",
            t.tr("Minimize", "最小化", "最小化"),
            min_icon,
            None,
            false,
            plain,
            state.hovered_window_btn == Some(0),
            |_: &mut UiState, tx: &mut Tx| tx.minimize(),
        ))
        .child(window_button(
            1,
            "titlebar-maximize",
            if maximized {
                t.tr("Restore", "还原", "元のサイズに戻す")
            } else {
                t.tr("Maximize", "最大化", "最大化")
            },
            max_icon,
            None,
            false,
            plain,
            state.hovered_window_btn == Some(1),
            |_: &mut UiState, tx: &mut Tx| tx.toggle_maximized(),
        ))
        .child(window_button(
            2,
            "titlebar-close",
            t.tr("Close", "关闭", "閉じる"),
            close_icon,
            Some(if plain {
                &bank.close_plain_white
            } else {
                &bank.close_white
            }),
            true,
            plain,
            state.hovered_window_btn == Some(2),
            |s: &mut UiState, tx: &mut Tx| {
                s.hovered_window_btn = None;
                s.emit(UiEvent::CloseWindow);
                tx.close_window();
            },
        ));

    let bottom_trim = if plain { 1.0 } else { 6.0 };
    let bar_content = row()
        .w_full()
        .h(metrics::TITLEBAR_HEIGHT - bottom_trim)
        .pl(10.0)
        .pr(10.0)
        .items_center()
        .gap(10.0)
        .child(bank.mascot_view(38.0))
        .child(brand_title("SebType", 34.0, plain))
        .child(spacer())
        .child(right_controls);

    let mut bar = el()
        .key("desktop-titlebar")
        .w_full()
        .h(metrics::TITLEBAR_HEIGHT)
        .fill(th.surface)
        .window_drag()
        .child(bar_content);

    if plain {
        bar = bar.child(
            el().absolute(0.0, metrics::TITLEBAR_HEIGHT - 1.0)
                .w_full()
                .h(1.0)
                .fill(th.outline),
        );
    } else {
        bar = bar
            .child(
                el().absolute(0.0, metrics::TITLEBAR_HEIGHT - 6.0)
                    .w_full()
                    .h(3.0)
                    .fill(palette::LINE),
            )
            .child(
                el().absolute(0.0, metrics::TITLEBAR_HEIGHT - 3.0)
                    .w_full()
                    .h(3.0)
                    .fill(palette::OUTLINE),
            );
    }
    bar
}

/// Hard 3px drop shadow strip directly beneath [`title_bar`] in Picnic mode.
pub fn title_bar_drop_shadow() -> El {
    el().key("titlebar-drop-shadow")
        .pin(Some(0.0), Some(0.0), Some(0.0), None)
        .h(3.0)
        .fill(palette::DROP)
}

#[allow(clippy::too_many_arguments)]
fn window_button(
    btn_id: u8,
    key: &'static str,
    a11y_label: &str,
    icon: &Sprite,
    hover_icon: Option<&Sprite>,
    danger: bool,
    plain: bool,
    hovered: bool,
    on_click: impl Fn(&mut UiState, &mut Tx) + Clone + 'static,
) -> El {
    let th = ThemeColors::for_plain(plain);
    let (fill, high, low) = if hovered {
        if danger {
            if plain {
                (th.danger, th.danger, th.danger)
            } else {
                (palette::KEY, palette::KEY_HIGH, palette::KEY_LOW)
            }
        } else {
            (th.pink, th.pink_high, th.pink_low)
        }
    } else {
        (th.surface, palette::WHITE, th.button_low)
    };
    let active_icon = if hovered {
        hover_icon.unwrap_or(icon)
    } else {
        icon
    };
    let on_press_cb = on_click.clone();
    let on_a11y_cb = on_click;

    let base = el()
        .key(key)
        .role("button")
        .label(a11y_label.to_string())
        .focusable(true)
        .size(40.0, 34.0)
        .center()
        .hit()
        .cursor(Cursor::Pointer);

    let framed = if plain {
        base.fill(if hovered {
            if danger { th.danger } else { th.wash }
        } else {
            th.surface
        })
        .radius(4.0)
        .border(1.0, if hovered { th.outline } else { th.line })
    } else {
        attach_notched_frame(
            base,
            fill,
            high,
            low,
            palette::OUTLINE,
            metrics::FRAME_PX,
            true,
        )
    };

    framed
        .press_offset(0.0, if plain { 1.0 } else { 2.0 })
        .press_brightness(0.94)
        .press_motion(motion::PRESS_DOWN, motion::SNAP)
        .focus_ring(2.0, 2.0, th.accent)
        .on_hover_change(move |s: &mut UiState, over: bool, _| {
            if over {
                s.hovered_window_btn = Some(btn_id);
            } else if s.hovered_window_btn == Some(btn_id) {
                s.hovered_window_btn = None;
            }
        })
        .on_press(move |s: &mut UiState, tx: &mut Tx| {
            on_press_cb(s, tx);
        })
        .on_a11y_action(
            move |s: &mut UiState, _k: &str, action: A11yAction, tx: &mut Tx| {
                if action == A11yAction::Click {
                    on_a11y_cb(s, tx);
                    true
                } else {
                    false
                }
            },
        )
        .child(active_icon.view(if plain { 1.0 } else { 2.0 }))
}
