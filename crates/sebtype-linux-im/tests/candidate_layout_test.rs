// Unit tests for SebType's candidate layout, theme palettes, X11 positioning, and headless Cairo/Pango renderer.
// Apache-2.0, SebType.
use sebtype_core::EXPANDED_ROWS;
use sebtype_linux_im::ui::candidate_layout::{
    contrast, kde_system_palette, page_word, parse_kde_globals, picnic_palette, CandidateCell,
    CandidateConfig, CandidateLayout, UiBox,
};
use sebtype_linux_im::ui::candidate_renderer::RenderedBuffer;
use sebtype_linux_im::ui::x11_popup::{
    monitor_logical_width_for_caret, parse_xft_dpi, place_popup_rect, put_image_row_bands,
    CaretRect, MonitorRect, XCB_PUT_IMAGE_HEADER_BYTES,
};

#[cfg(has_system_libs)]
use std::env;
#[cfg(has_system_libs)]
use std::ffi::CString;
#[cfg(has_system_libs)]
use std::fs;
#[cfg(has_system_libs)]
use std::path::{Path, PathBuf};

#[cfg(has_system_libs)]
use sebtype_core::{keycap, Candidate, Lang, Segment};
#[cfg(has_system_libs)]
use sebtype_linux_im::ffi::cairo_pango as cp;
#[cfg(has_system_libs)]
use sebtype_linux_im::ui::candidate_layout::{breeze_dark_colors, breeze_light_colors};
#[cfg(has_system_libs)]
use sebtype_linux_im::ui::candidate_renderer::{CandidateRenderer, PillState, RenderState};

fn assert_float_eq(a: f32, b: f32) {
    assert!((a - b).abs() < 1e-4, "expected {a} ~= {b}");
}

// Deterministic fixed-advance UTF-8 codepoint measure for pure layout geometry tests.
fn fixed_measure(text: &str, x: f32, y: f32) -> UiBox {
    let cps = text.chars().count();
    let w = (cps as f32) * 14.0;
    let h = if text.is_empty() { 0.0 } else { 24.0 };
    UiBox {
        l: x,
        t: y,
        r: x + w,
        b: y + h,
    }
}

fn cell(label: &str, text: &str, comment: &str) -> CandidateCell {
    CandidateCell {
        label: label.to_string(),
        text: text.to_string(),
        comment: comment.to_string(),
        ..CandidateCell::default()
    }
}

#[test]
fn config_parsing_defaults_and_clamping() {
    let def = CandidateConfig::parse("");
    assert!(!def.vertical);
    assert_eq!(def.font_size, 14);
    assert!(def.picnic);
    assert!(def.pinyin_row);

    let custom = CandidateConfig::parse(
        "[Chinese]\n\
         Scheme=pinyin\n\
         [Candidates]\n\
         Vertical=1\n\
         FontSize=18\n\
         Picnic=0\n\
         PinyinRow=0\n",
    );
    assert!(custom.vertical);
    assert_eq!(custom.font_size, 18);
    assert!(!custom.picnic);
    assert!(!custom.pinyin_row);

    assert_eq!(
        CandidateConfig::parse("[Candidates]\nFontSize=2\n").font_size,
        8
    );
    assert_eq!(
        CandidateConfig::parse("[Candidates]\nFontSize=200\n").font_size,
        72
    );
}

#[test]
fn horizontal_vertical_wrapping_keep_width_and_hit_test() {
    // Horizontal with Picnic pig + preedit + page arrows.
    let mut h = CandidateLayout::default();
    h.vertical = false;
    h.picnic = true;
    h.preedit = vec!["ni".to_string(), " hao".to_string()];
    h.has_prev = true;
    h.has_next = true;
    h.cells = vec![
        cell("1.", "你好", ""),
        cell("2.", "拟好", ""),
        cell("3.", "泥蒿", ""),
    ];
    h.run(fixed_measure);

    assert!(h.width > 160.0);
    assert_float_eq(h.height, h.card_height + 2.0); // 2 px Picnic shadow
    assert!(!h.pig_box.is_empty());
    assert!(!h.prev_box.is_empty());
    assert!(!h.next_box.is_empty());
    assert!(h.cells[0].all.l > h.pig_box.r);

    // Hit-testing arrows, expand toggle, and candidate cells.
    assert!(!h.expand_box.is_empty());
    assert_float_eq(h.expand_box.r, h.width - 12.0);
    assert!(h.next_box.r < h.expand_box.l);
    assert_eq!(
        h.hit(
            (h.expand_box.l + h.expand_box.r) / 2.0,
            (h.expand_box.t + h.expand_box.b) / 2.0
        ),
        CandidateLayout::HIT_EXPAND
    );
    assert_eq!(
        h.hit(
            (h.prev_box.l + h.prev_box.r) / 2.0,
            (h.prev_box.t + h.prev_box.b) / 2.0
        ),
        CandidateLayout::HIT_PREV
    );
    assert_eq!(
        h.hit(
            (h.next_box.l + h.next_box.r) / 2.0,
            (h.next_box.t + h.next_box.b) / 2.0
        ),
        CandidateLayout::HIT_NEXT
    );
    for (i, c) in h.cells.iter().enumerate() {
        let b = c.all;
        assert_eq!(h.hit((b.l + b.r) / 2.0, (b.t + b.b) / 2.0), i as i32);
    }
    assert_eq!(h.hit(1.0, 1.0), CandidateLayout::HIT_NONE);

    // keepWidth preserves width across pages of the same word.
    let mut h2 = h.clone();
    h2.cells = vec![cell("1.", "你", "")];
    h2.keep_width = h.width;
    h2.run(fixed_measure);
    assert!(h2.width >= h.width - 1.0);

    // Wrapping at narrow maxWidth creates multiple rows.
    let mut wrap = CandidateLayout::default();
    wrap.vertical = false;
    wrap.picnic = false;
    wrap.max_width = 180.0;
    wrap.cells = vec![
        cell("1.", "你好世界", ""),
        cell("2.", "第二候选", ""),
        cell("3.", "第三候选", ""),
    ];
    wrap.run(fixed_measure);
    assert!(wrap.cells[2].all.t > wrap.cells[0].all.t);
    assert!(wrap.pig_box.is_empty());

    // Vertical layout aligns comments in a dedicated right column.
    let mut v = CandidateLayout::default();
    v.vertical = true;
    v.picnic = true;
    v.preedit = vec!["ni hao".to_string()];
    v.cells = vec![
        cell("1.", "你好", "nǐ hǎo"),
        cell("2.", "你好啊", "greeting"),
    ];
    v.run(fixed_measure);
    assert!(v.cells[1].all.t > v.cells[0].all.b);
    assert_float_eq(v.cells[0].comment_box.l, v.cells[1].comment_box.l);
    assert!(!v.pig_box.is_empty());

    // Language pill (empty cells) MUST omit pig and expand toggle.
    let mut pill = CandidateLayout::default();
    pill.picnic = true;
    pill.preedit = vec!["中文".to_string()];
    pill.run(fixed_measure);
    assert!(pill.pig_box.is_empty());
    assert!(pill.expand_box.is_empty());
    assert_float_eq(pill.height, pill.card_height + 2.0);
}

#[test]
fn expanded_multi_row_layout_geometry_hit_test_and_picnic_pig() {
    let sample_words = [
        "是", "时", "事", "十", "市", "世", "使", "实", "式", "视", "示", "室", "试", "师", "势",
        "适", "士", "石", "食", "识", "始", "史", "失", "诗", "施", "湿", "狮", "饰", "释", "誓",
        "逝", "嗜", "氏", "驶", "侍", "仕",
    ];

    for picnic in [true, false] {
        let mut col = CandidateLayout::default();
        col.vertical = false;
        col.picnic = picnic;
        col.preedit = vec!["shi".to_string()];
        col.has_next = true;
        col.cells = (0..6)
            .map(|i| cell(&format!("{}.", i + 1), sample_words[i], ""))
            .collect();
        col.run(fixed_measure);
        assert!(!col.expand_box.is_empty());
        assert!(col.divider_box.is_empty());

        let mut exp = CandidateLayout::default();
        exp.vertical = false;
        exp.picnic = picnic;
        exp.expanded = true;
        exp.max_rows = EXPANDED_ROWS;
        exp.cursor = 0;
        exp.preedit = vec!["shi".to_string()];
        exp.keep_width = col.width;
        exp.cells = sample_words.iter().map(|w| cell("", w, "")).collect();
        exp.run(fixed_measure);

        // Exact same width as collapsed, taller height, 5 packed rows, expand chevron anchored identically.
        assert_float_eq(exp.width, col.width);
        assert!(exp.height > col.height);
        assert_eq!(exp.rows.len(), EXPANDED_ROWS as usize);
        assert_eq!(exp.visible_count, exp.cells.len());
        assert!(exp.visible_count < sample_words.len());
        assert!(exp.has_next);
        assert!(!exp.has_prev);
        assert!(!exp.divider_box.is_empty());
        assert_float_eq(exp.expand_box.l, col.expand_box.l);
        assert_float_eq(exp.expand_box.t, col.expand_box.t);
        assert_float_eq(
            exp.expand_box.l - exp.next_box.r,
            exp.next_box.l - exp.prev_box.r,
        );

        // Active row (row 0) has 1..N labels flush at each column left edge; inactive rows have no phantom indent.
        assert_eq!(exp.active_row, 0);
        for i in exp.rows[0].start..exp.rows[0].end {
            let c = &exp.cells[i as usize];
            assert_eq!(c.label, format!("{}.", (i - exp.rows[0].start) + 1));
            assert_float_eq(c.label_box.l, c.all.l);
            assert!(c.text_box.l > c.label_box.r);
        }
        for i in exp.rows[1].start..(exp.cells.len() as i32) {
            let c = &exp.cells[i as usize];
            assert!(c.label.is_empty());
            assert_float_eq(c.text_box.l, c.all.l);
        }

        // Columns align vertically across all rows.
        let row0_cols = exp.rows[0].end - exp.rows[0].start;
        for r in 1..exp.rows.len() {
            assert_eq!(exp.rows[r].end - exp.rows[r].start, row0_cols);
            for c in 0..row0_cols {
                assert_float_eq(
                    exp.cells[(exp.rows[r].start + c) as usize].all.l,
                    exp.cells[(exp.rows[0].start + c) as usize].all.l,
                );
                assert_float_eq(
                    exp.cells[(exp.rows[r].start + c) as usize].all.r,
                    exp.cells[(exp.rows[0].start + c) as usize].all.r,
                );
            }
        }

        // Moving active row updates labels cleanly without shifting any cell bounds or row breaks.
        let row0_cell0 = exp.cells[0].all;
        let row1_cell0 = exp.cells[exp.rows[1].start as usize].all;
        exp.update_active_row(exp.rows[1].start, fixed_measure);
        assert_eq!(exp.active_row, 1);
        assert!(exp.cells[0].label.is_empty());
        assert_float_eq(exp.cells[0].text_box.l, exp.cells[0].all.l);
        let r1s = exp.rows[1].start as usize;
        assert_eq!(exp.cells[r1s].label, "1.");
        assert_float_eq(exp.cells[r1s].label_box.l, row1_cell0.l);
        assert!(exp.cells[r1s].text_box.l > exp.cells[r1s].label_box.r);
        assert_float_eq(exp.cells[0].all.l, row0_cell0.l);
        assert_float_eq(exp.cells[0].all.r, row0_cell0.r);
        assert_float_eq(exp.cells[r1s].all.l, row1_cell0.l);
        assert_float_eq(exp.cells[r1s].all.r, row1_cell0.r);

        // Right-edge breathing room: rightmost grid cell stays comfortably inside right card margin (12 + 4 px inset).
        assert!(exp.cells[(exp.rows[0].end - 1) as usize].all.r <= exp.width - 16.0 + 0.01);

        // Highlight pill hugs content tightly while c.all keeps full grid width.
        let hi_box0 = exp.highlight_box(0);
        assert_float_eq(hi_box0.l, exp.cells[0].all.l);
        assert_float_eq(hi_box0.r, exp.cells[0].text_box.r);
        assert!(hi_box0.r <= exp.cells[0].all.r);

        // Mixed 2-char + 1-char + multi-column phrase aligns onto shared columns across rows.
        let mut mixed = CandidateLayout::default();
        mixed.vertical = false;
        mixed.picnic = picnic;
        mixed.expanded = true;
        mixed.max_rows = EXPANDED_ROWS;
        mixed.cursor = 0;
        mixed.preedit = vec!["ce shi".to_string()];
        mixed.keep_width = col.width + 120.0;
        mixed.cells = vec![
            cell("", "测试", ""),
            cell("", "测时", ""),
            cell("", "策试", ""),
            cell("", "册谥", ""),
            cell("", "测", ""),
            cell("", "策", ""),
            cell("", "侧", ""),
            cell("", "册", ""),
            cell("", "厕", ""),
            cell("", "笧", ""),
            cell("", "恻", ""),
            cell("", "测试项目说明", ""),
        ];
        mixed.run(fixed_measure);
        assert!(mixed.rows.len() >= 2);
        let mr1 = mixed.rows[1].start as usize;
        assert_float_eq(mixed.cells[mr1].all.l, mixed.cells[0].all.l);
        assert_float_eq(mixed.cells[mr1].text_box.l, mixed.cells[0].all.l);
        assert!(mixed.cells.last().unwrap().all.width() > mixed.cells[0].all.width() + 1.0);
        mixed.update_active_row(4, fixed_measure);
        assert!(mixed.highlight_box(4).width() < mixed.cells[4].all.width());

        // Hit-testing expand toggle, next arrow, and cells across rows.
        assert_eq!(
            exp.hit(
                (exp.expand_box.l + exp.expand_box.r) * 0.5,
                (exp.expand_box.t + exp.expand_box.b) * 0.5
            ),
            CandidateLayout::HIT_EXPAND
        );
        assert_eq!(
            exp.hit(
                (exp.next_box.l + exp.next_box.r) * 0.5,
                (exp.next_box.t + exp.next_box.b) * 0.5
            ),
            CandidateLayout::HIT_NEXT
        );
        assert_eq!(
            exp.hit(
                (exp.prev_box.l + exp.prev_box.r) * 0.5,
                (exp.prev_box.t + exp.prev_box.b) * 0.5
            ),
            CandidateLayout::HIT_NONE
        );
        for r in 0..exp.rows.len() {
            let idx = exp.rows[r].start;
            let b = exp.cells[idx as usize].all;
            assert_eq!(exp.hit((b.l + b.r) * 0.5, (b.t + b.b) * 0.5), idx);
        }

        // Picnic pig keeps compact fixed height and never overlaps divider or candidates.
        if picnic {
            assert!(!exp.pig_box.is_empty());
            assert_float_eq(exp.pig_box.height(), col.pig_box.height());
            assert!(exp.pig_box.r < exp.cells[0].all.l);
            assert!(exp.pig_box.r < exp.divider_box.l);
        } else {
            assert!(exp.pig_box.is_empty());
        }

        // Oversized candidate in expanded mode keeps width strictly locked to collapsed width.
        let mut oversized = CandidateLayout::default();
        oversized.vertical = false;
        oversized.picnic = picnic;
        oversized.expanded = true;
        oversized.max_rows = EXPANDED_ROWS;
        oversized.cursor = 0;
        oversized.preedit = vec!["shi".to_string()];
        oversized.keep_width = col.width;
        oversized.cells = vec![
            cell("", "是", ""),
            cell(
                "",
                "一二三四五六七八九十一二三四五六七八九十一二三四五六七八九十",
                "",
            ),
            cell(
                "",
                "时",
                "这是一个非常非常非常非常非常非常非常非常长的注释说明",
            ),
        ];
        oversized.run(fixed_measure);
        assert_float_eq(oversized.width, col.width);
        assert_eq!(oversized.cells.len(), 3);
        assert!(oversized.cells[1].ellipsize_text);
        assert!(!oversized.cells[1].ellipsize_comment);
        assert!(oversized.cells[1].all.r <= oversized.width - 12.0 + 0.01);
        assert!(oversized.cells[1].text_box.r <= oversized.width - 12.0 + 0.01);
        assert!(!oversized.cells[2].ellipsize_text);
        assert!(oversized.cells[2].ellipsize_comment);
        assert!(oversized.cells[2].comment_box.r <= oversized.width - 12.0 + 0.01);
    }
}

#[test]
fn page_word_key_and_palettes() {
    assert_eq!(
        page_word(&["ni".to_string(), " hao".to_string()], 0, true),
        page_word(&["ni hao".to_string()], 0, true)
    );
    assert_eq!(
        page_word(&["日本".to_string(), "語".to_string()], 0, false),
        page_word(&["にほん".to_string(), "語".to_string()], 0, false)
    );
    assert_ne!(
        page_word(&["日本".to_string(), "語".to_string()], 0, false),
        page_word(&["日本".to_string(), "語".to_string()], 1, false)
    );

    let pic = picnic_palette();
    assert_eq!(pic.text, 0x4a2f22);
    assert_eq!(pic.back, 0xfff7e8);
    assert_eq!(pic.border, 0x5b331c);
    assert_eq!(pic.shadow, 0xe7c9a4);
    assert!(pic.has_shadow);
    assert_eq!(pic.hilite_back, 0xfde0e6);
    assert_eq!(pic.cand_hilite_back, 0xc2506a);
    assert_eq!(pic.cand_hilite_text, 0xffffff);

    let light = parse_kde_globals(
        "[Colors:Window]\n\
         BackgroundNormal=239,240,241\n\
         ForegroundNormal=35,38,41\n\
         [Colors:Selection]\n\
         BackgroundNormal=61,174,233\n\
         ForegroundNormal=252,252,252\n",
        false,
    );
    assert!(!light.dark);
    assert_eq!(light.window_back, 0xeff0f1);
    assert_eq!(light.selection_back, 0x3daee9);
    let light_pal = kde_system_palette(&light);
    assert!(!light_pal.has_shadow);
    assert!(contrast(light_pal.cand_hilite_text, light_pal.cand_hilite_back) >= 4.5);

    let dark = parse_kde_globals(
        "[Colors:Window]\n\
         BackgroundNormal=42,46,50\n\
         ForegroundNormal=252,252,252\n\
         [Colors:Selection]\n\
         BackgroundNormal=61,174,233\n",
        false,
    );
    assert!(dark.dark);
    let dark_pal = kde_system_palette(&dark);
    assert_eq!(dark_pal.back, 0x2a2e32);
    assert_eq!(dark_pal.text, 0xfcfcfc);
}

#[test]
fn x11_dpi_parsing_and_monitor_clamping() {
    assert_float_eq(parse_xft_dpi(""), 96.0);
    assert_float_eq(
        parse_xft_dpi("Xcursor.size: 24\nXft.dpi:\t144\nXft.antialias: 1\n"),
        144.0,
    );
    assert_float_eq(parse_xft_dpi("Xft.dpi: 192.0"), 192.0);
    assert_float_eq(parse_xft_dpi("Xft.dpi: 9999"), 96.0);

    let mons = [
        MonitorRect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        },
        MonitorRect {
            left: 1920,
            top: 0,
            right: 3840,
            bottom: 1080,
        },
    ];
    // Normal placement below caret on first monitor.
    assert_eq!(
        place_popup_rect(
            CaretRect {
                x: 100,
                y: 200,
                w: 2,
                h: 24,
                valid: true
            },
            300,
            90,
            &mons,
            3840,
            1080
        ),
        (100, 228)
    );
    // Near bottom of monitor: flips above caret.
    assert_eq!(
        place_popup_rect(
            CaretRect {
                x: 100,
                y: 1020,
                w: 2,
                h: 24,
                valid: true
            },
            300,
            90,
            &mons,
            3840,
            1080
        ),
        (100, 926)
    );
    // Near right edge of second monitor: clamps within second monitor.
    assert_eq!(
        place_popup_rect(
            CaretRect {
                x: 3700,
                y: 300,
                w: 2,
                h: 24,
                valid: true
            },
            300,
            90,
            &mons,
            3840,
            1080
        ),
        (3540, 328)
    );

    // Monitor logical width respects selected monitor and HiDPI scale.
    let mixed_mons = [
        MonitorRect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        },
        MonitorRect {
            left: 1920,
            top: 0,
            right: 3200,
            bottom: 1080,
        },
    ];
    assert_float_eq(
        monitor_logical_width_for_caret(
            CaretRect {
                x: 100,
                y: 100,
                w: 2,
                h: 20,
                valid: true,
            },
            &mixed_mons,
            3200,
            1.5,
        ),
        1920.0 / 1.5 - 24.0,
    );
    assert_float_eq(
        monitor_logical_width_for_caret(
            CaretRect {
                x: 2100,
                y: 100,
                w: 2,
                h: 20,
                valid: true,
            },
            &mixed_mons,
            3200,
            2.0,
        ),
        1280.0 / 2.0 - 24.0,
    );
}

#[test]
fn x11_put_image_row_bands_respects_max_request_length() {
    // Fits in a single request.
    assert_eq!(put_image_row_bands(400, 80, 65_535), vec![(0, 80)]);

    // Oversized image splits into contiguous horizontal strips within request budget.
    let max_units: u32 = 65_535;
    let phys_w = 1000usize;
    let phys_h = 200usize;
    let bands = put_image_row_bands(phys_w, phys_h, max_units);
    assert_eq!(bands, vec![(0, 65), (65, 65), (130, 65), (195, 5)]);
    let mut covered_y = 0usize;
    for (y, h) in bands {
        assert_eq!(y, covered_y);
        assert!(h > 0);
        assert!(h * phys_w * 4 + XCB_PUT_IMAGE_HEADER_BYTES <= (max_units as usize) * 4);
        covered_y += h;
    }
    assert_eq!(covered_y, phys_h);

    // Degenerate / unrepresentable cases return empty.
    assert!(put_image_row_bands(0, 10, 65_535).is_empty());
    assert!(put_image_row_bands(10, 0, 65_535).is_empty());
    assert!(put_image_row_bands(10, 10, 0).is_empty());
    // Single row exceeds max request payload (1000 * 4 = 4000 > 100 * 4 - 32 = 368).
    assert!(put_image_row_bands(1000, 10, 100).is_empty());
}

#[test]
fn rendered_buffer_validates_invariants() {
    assert!(RenderedBuffer::default().is_empty());
    // Valid 2x2 ARGB32 buffer with exact stride (8) and padded stride (16).
    let ok = RenderedBuffer::new(2, 2, 2, 2, 8, 1.0, vec![0u8; 16]).expect("valid buffer");
    assert!(!ok.is_empty());
    assert_eq!(ok.phys_width(), 2);
    assert_eq!(ok.phys_height(), 2);
    assert_eq!(ok.stride(), 8);
    assert_eq!(ok.argb32().len(), 16);

    assert!(RenderedBuffer::new(2, 2, 2, 2, 16, 1.0, vec![0u8; 32]).is_some());
    // Invalid dimensions / non-finite scale.
    assert!(RenderedBuffer::new(0, 2, 2, 2, 8, 1.0, vec![0u8; 16]).is_none());
    assert!(RenderedBuffer::new(2, 2, -1, 2, 8, 1.0, vec![0u8; 16]).is_none());
    assert!(RenderedBuffer::new(2, 2, 2, 0, 8, 1.0, vec![0u8; 16]).is_none());
    assert!(RenderedBuffer::new(2, 2, 2, 2, 8, 0.0, vec![0u8; 16]).is_none());
    assert!(RenderedBuffer::new(2, 2, 2, 2, 8, f32::NAN, vec![0u8; 16]).is_none());
    // Stride smaller than phys_width * 4.
    assert!(RenderedBuffer::new(2, 2, 2, 2, 4, 1.0, vec![0u8; 16]).is_none());
    // Backing vec shorter than stride * phys_height.
    assert!(RenderedBuffer::new(2, 2, 2, 2, 8, 1.0, vec![0u8; 15]).is_none());
    // Overflow in phys_width * 4 or stride * phys_height.
    assert!(RenderedBuffer::new(1, 1, i32::MAX, 1, i32::MAX, 1.0, vec![0u8; 4]).is_none());
    assert!(RenderedBuffer::new(1, 1, 1024, i32::MAX, 4096, 1.0, vec![0u8; 4096]).is_none());
}

#[cfg(has_system_libs)]
#[derive(Default, Copy, Clone)]
struct Pixel {
    a: u8,
    r: u8,
    g: u8,
    b: u8,
}

#[cfg(has_system_libs)]
fn sample_pixel(buf: &RenderedBuffer, x: i32, y: i32) -> Pixel {
    if x < 0 || y < 0 || x >= buf.phys_width() || y >= buf.phys_height() {
        return Pixel::default();
    }
    let off = (y as usize) * (buf.stride() as usize) + (x as usize) * 4;
    let argb = buf.argb32();
    let px = u32::from_ne_bytes([argb[off], argb[off + 1], argb[off + 2], argb[off + 3]]);
    Pixel {
        a: ((px >> 24) & 0xff) as u8,
        r: ((px >> 16) & 0xff) as u8,
        g: ((px >> 8) & 0xff) as u8,
        b: (px & 0xff) as u8,
    }
}

#[cfg(has_system_libs)]
fn near_rgb(p: Pixel, rgb: u32, tol: i32) -> bool {
    let r = ((rgb >> 16) & 0xff) as i32;
    let g = ((rgb >> 8) & 0xff) as i32;
    let b = (rgb & 0xff) as i32;
    p.a > 240
        && (p.r as i32 - r).abs() <= tol
        && (p.g as i32 - g).abs() <= tol
        && (p.b as i32 - b).abs() <= tol
}

#[cfg(has_system_libs)]
#[test]
fn headless_cairo_render_and_optional_preview_export() {
    let mut renderer = CandidateRenderer::new();
    let pig_png = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../windows/data/sebtype-logo.png");
    assert!(renderer.load_pig_png(&pig_png.to_string_lossy()));

    let mut zh_state = RenderState {
        lang: Lang::Chinese,
        ui_lang: Lang::Chinese,
        preedit_in_panel: true,
        ..RenderState::default()
    };
    zh_state.preedit.segments = vec![
        Segment {
            text: "ni".to_string(),
            underline: false,
            highlight: true,
        },
        Segment {
            text: " hao".to_string(),
            underline: false,
            highlight: false,
        },
    ];
    zh_state.page.items = ["你好", "拟好", "泥蒿", "你好啊", "你好吗", "倪浩"]
        .into_iter()
        .map(Candidate::new)
        .collect();
    zh_state.page.labels = ["1 ", "2 ", "3 ", "4 ", "5 ", "6 "]
        .into_iter()
        .map(String::from)
        .collect();
    zh_state.page.cursor = 0;
    zh_state.page.has_prev = false;
    zh_state.page.has_next = true;

    // 1. Picnic horizontal 1x & 2x
    let mut cfg = CandidateConfig {
        picnic: true,
        vertical: false,
        font_size: 14,
        ..CandidateConfig::default()
    };
    renderer.set_config(cfg);

    let picnic_h1 = renderer.render_candidates(&zh_state, 1.0);
    assert!(!picnic_h1.is_empty());
    assert!(!renderer.last_layout().pig_box.is_empty());
    assert!(near_rgb(
        sample_pixel(&picnic_h1, picnic_h1.phys_width() / 2, 1),
        0x5b331c,
        10
    ));

    let picnic_h2 = renderer.render_candidates(&zh_state, 2.0);
    assert!(!picnic_h2.is_empty());
    assert_eq!(picnic_h2.phys_width(), picnic_h1.logical_width() * 2);
    assert_eq!(picnic_h2.phys_height(), picnic_h1.logical_height() * 2);

    // 2. Picnic vertical 1x
    cfg.vertical = true;
    renderer.set_config(cfg);
    let mut zh_vert_state = zh_state.clone();
    zh_vert_state.page.items[0].comment = "nǐ hǎo".to_string();
    zh_vert_state.page.items[1].comment = "nǐ hǎo".to_string();
    let picnic_v1 = renderer.render_candidates(&zh_vert_state, 1.0);
    assert!(!picnic_v1.is_empty());
    assert!(picnic_v1.logical_height() > picnic_h1.logical_height());
    assert!(near_rgb(
        sample_pixel(&picnic_v1, picnic_v1.phys_width() / 2, 1),
        0x5b331c,
        10
    ));

    // 3. System Light & Dark 1x
    cfg.picnic = false;
    cfg.vertical = false;
    renderer.set_config(cfg);
    renderer.set_kde_colors(breeze_light_colors());
    let sys_light = renderer.render_candidates(&zh_state, 1.0);
    assert!(!sys_light.is_empty());
    assert!(renderer.last_layout().pig_box.is_empty());

    renderer.set_kde_colors(breeze_dark_colors());
    let sys_dark = renderer.render_candidates(&zh_state, 1.0);
    assert!(!sys_dark.is_empty());
    assert!(near_rgb(
        sample_pixel(&sys_dark, sys_dark.phys_width() / 2, 4),
        0x2a2e32,
        15
    ));

    // 4. Picnic language pills (EN / 中 / あ / ア / zh-wait) — verify exact keycap::base border colors!
    cfg.picnic = true;
    renderer.set_config(cfg);
    let pill_cases = [
        ("EN", "en", Lang::English),
        ("中", "zh", Lang::Chinese),
        ("あ", "hira", Lang::Japanese),
        ("ア", "kata", Lang::Japanese),
        ("中文…", "zh-wait", Lang::Chinese),
    ];
    let mut pill_bufs = Vec::new();
    for (text, icon, lang) in pill_cases {
        let pb = renderer.render_pill(
            &PillState {
                text: text.to_string(),
                icon: icon.to_string(),
                lang,
                ui_lang: lang,
            },
            1.0,
        );
        assert!(!pb.is_empty());
        assert!(renderer.last_layout().pig_box.is_empty());
        assert!(
            near_rgb(
                sample_pixel(&pb, pb.phys_width() / 2, 1),
                keycap::base(icon),
                10
            ),
            "pill border color mismatch for icon {icon}"
        );
        pill_bufs.push(pb);
    }

    // Verify PNG writing works to a temp path.
    let smoke_png =
        env::temp_dir().join(format!("sebtype-render-smoke-{}.png", std::process::id()));
    assert!(picnic_h1.save_png(&smoke_png.to_string_lossy()));
    assert!(fs::metadata(&smoke_png).unwrap().len() > 500);
    let _ = fs::remove_file(&smoke_png);

    // Optional visual preview export when SEBTYPE_PREVIEW_OUT_DIR is set.
    if let Ok(preview_dir) = env::var("SEBTYPE_PREVIEW_OUT_DIR") {
        if !preview_dir.is_empty() {
            let out_dir = PathBuf::from(&preview_dir);
            let _ = fs::create_dir_all(&out_dir);
            assert!(picnic_h1.save_png(&out_dir.join("picnic-horizontal-1x.png").to_string_lossy()));
            assert!(picnic_h2.save_png(&out_dir.join("picnic-horizontal-2x.png").to_string_lossy()));
            assert!(picnic_v1.save_png(&out_dir.join("picnic-vertical-1x.png").to_string_lossy()));
            assert!(sys_light.save_png(&out_dir.join("system-light-1x.png").to_string_lossy()));
            assert!(sys_dark.save_png(&out_dir.join("system-dark-1x.png").to_string_lossy()));

            let pad = 16;
            let gap = 16;
            let mut total_w = pad;
            let mut max_h = 0;
            for (i, pill) in pill_bufs.iter().enumerate() {
                total_w += pill.phys_width() + if i < 3 { gap } else { pad };
                max_h = max_h.max(pill.phys_height());
            }
            let total_h = max_h + 2 * pad;
            // SAFETY: Allocates an ARGB32 Cairo surface of validated positive dimensions, composites
            // pill buffers into it, writes the PNG, and destroys every Cairo object before returning.
            unsafe {
                let comp =
                    cp::cairo_image_surface_create(cp::CAIRO_FORMAT_ARGB32, total_w, total_h);
                let cr = cp::cairo_create(comp);
                cp::cairo_set_operator(cr, cp::CAIRO_OPERATOR_CLEAR);
                cp::cairo_paint(cr);
                cp::cairo_set_operator(cr, cp::CAIRO_OPERATOR_OVER);
                let mut x = pad;
                for pill in &pill_bufs {
                    let mut copy = pill.argb32().to_vec();
                    let src = cp::cairo_image_surface_create_for_data(
                        copy.as_mut_ptr(),
                        cp::CAIRO_FORMAT_ARGB32,
                        pill.phys_width(),
                        pill.phys_height(),
                        pill.stride(),
                    );
                    let y = pad + (max_h - pill.phys_height()) / 2;
                    cp::cairo_set_source_surface(cr, src, x as f64, y as f64);
                    cp::cairo_paint(cr);
                    cp::cairo_surface_destroy(src);
                    x += pill.phys_width() + gap;
                }
                cp::cairo_destroy(cr);
                let c_out =
                    CString::new(out_dir.join("pills-1x.png").to_string_lossy().as_ref()).unwrap();
                assert_eq!(
                    cp::cairo_surface_write_to_png(comp, c_out.as_ptr()),
                    cp::CAIRO_STATUS_SUCCESS
                );
                cp::cairo_surface_destroy(comp);
            }
        }
    }

    if let Ok(preview_849) = env::var("SEBTYPE_PREVIEW_849_DIR") {
        if !preview_849.is_empty() {
            let out_dir = PathBuf::from(&preview_849);
            let _ = fs::create_dir_all(&out_dir);
            let shi_cands = [
                "是", "时", "事", "十", "市", "世", "使", "实", "式", "视", "示", "室", "试", "师",
                "势", "适", "士", "石", "食", "识", "始", "史", "失", "诗", "施", "湿", "狮", "饰",
                "释", "誓", "逝", "嗜", "氏", "驶", "侍", "仕", "柿", "拭", "誓言", "时间", "世界",
                "事情",
            ];
            let make_collapsed = |preedit: &str, items: &[&str]| {
                let mut st = RenderState {
                    lang: Lang::Chinese,
                    ui_lang: Lang::Chinese,
                    preedit_in_panel: true,
                    ..RenderState::default()
                };
                st.preedit.segments = vec![Segment {
                    text: preedit.to_string(),
                    underline: false,
                    highlight: true,
                }];
                for (i, w) in items.iter().take(6).enumerate() {
                    st.page.items.push(Candidate::new(*w));
                    st.page.labels.push(format!("{} ", i + 1));
                }
                st.page.cursor = 0;
                st.page.has_prev = false;
                st.page.has_next = items.len() > 6;
                st
            };
            let make_expanded = |preedit: &str, items: &[&str], keep_w: f32, cursor_idx: i32| {
                let mut st = RenderState {
                    lang: Lang::Chinese,
                    ui_lang: Lang::Chinese,
                    preedit_in_panel: true,
                    expanded: true,
                    max_rows: EXPANDED_ROWS,
                    keep_width: keep_w,
                    ..RenderState::default()
                };
                st.preedit.segments = vec![Segment {
                    text: preedit.to_string(),
                    underline: false,
                    highlight: true,
                }];
                for w in items {
                    st.page.items.push(Candidate::new(*w));
                }
                st.page.cursor = cursor_idx;
                st
            };

            cfg.picnic = true;
            cfg.vertical = false;
            cfg.font_size = 14;
            renderer.set_config(cfg);
            let pic_col = renderer.render_candidates(&make_collapsed("shi", &shi_cands), 2.0);
            let pic_w = renderer.last_layout().width;
            let pic_exp =
                renderer.render_candidates(&make_expanded("shi", &shi_cands, pic_w, 7), 2.0);
            assert_float_eq(renderer.last_layout().width, pic_w);
            assert!(pic_col.save_png(&out_dir.join("picnic-collapsed.png").to_string_lossy()));
            assert!(pic_exp.save_png(&out_dir.join("picnic-expanded.png").to_string_lossy()));

            cfg.picnic = false;
            renderer.set_config(cfg);
            renderer.set_kde_colors(breeze_light_colors());
            let sys_col = renderer.render_candidates(&make_collapsed("shi", &shi_cands), 2.0);
            let sys_w = renderer.last_layout().width;
            let sys_exp =
                renderer.render_candidates(&make_expanded("shi", &shi_cands, sys_w, 7), 2.0);
            assert_float_eq(renderer.last_layout().width, sys_w);
            assert!(sys_col.save_png(&out_dir.join("system-collapsed.png").to_string_lossy()));
            assert!(sys_exp.save_png(&out_dir.join("system-expanded.png").to_string_lossy()));

            renderer.set_kde_colors(breeze_dark_colors());
            let sys_dark_exp =
                renderer.render_candidates(&make_expanded("shi", &shi_cands, sys_w, 7), 2.0);
            assert_float_eq(renderer.last_layout().width, sys_w);
            assert!(
                sys_dark_exp.save_png(&out_dir.join("system-dark-expanded.png").to_string_lossy())
            );

            cfg.picnic = true;
            renderer.set_config(cfg);
            let last_page_cands = [
                "柿", "拭", "誓言", "时间", "世界", "事情", "使用", "实现", "实际", "市场",
            ];
            let mut short_last = make_expanded("shi", &last_page_cands, pic_w, 2);
            short_last.page.has_prev = true;
            short_last.page.has_next = false;
            let pic_short_last = renderer.render_candidates(&short_last, 2.0);
            assert_float_eq(renderer.last_layout().width, pic_w);
            assert!(pic_short_last
                .save_png(&out_dir.join("picnic-short-last-page.png").to_string_lossy()));
        }
    }
}
