//! Tests for Windows candidate window layout: page arrows, kept width, wrapping,
//! expanded multi-row grid, Picnic pig, romaji aux clamping, hit testing, `page_word`,
//! and WCAG palette contrast.

use sebtype_win_tip::candidate_layout::{
    contrast, effective_font_pt, hilite_padding, page_word, picnic_palette,
    resolve_candidate_scale, system_palette, viewport_compact_scale, CandidateLayout, LayoutBox,
    LayoutCell, Palette, RectI, SystemColors, DEFAULT_FONT_SIZE, HIT_EXPAND, HIT_NEXT, HIT_NONE,
    HIT_PREV, LAYOUT_EXPANDED_RIGHT_INSET, LAYOUT_MARGIN, LAYOUT_SPACING,
};

fn measure(text: &str, x: f32, y: f32) -> LayoutBox {
    LayoutBox::new(x, y, x + 10.0 * text.chars().count() as f32, y + 20.0)
}

fn page(vertical: bool, words: &[&str], keep_width: f32) -> CandidateLayout {
    let mut l = CandidateLayout::default();
    l.vertical = vertical;
    l.preedit = vec!["ni hao".to_owned()];
    for (i, &w) in words.iter().enumerate() {
        l.cells.push(LayoutCell::new(format!("{}.", i + 1), w, ""));
    }
    l.has_prev = keep_width > 0.0;
    l.has_next = true;
    l.keep_width = keep_width;
    l.max_width = 1000.0;
    l.run(measure);
    l
}

fn same_row(l: &CandidateLayout, a: usize, b: usize) -> bool {
    l.cells[a].all.t == l.cells[b].all.t
}

#[test]
fn horizontal_vertical_wrapping_and_picnic() {
    // Across: the first page on one row, controls (< > ⌄) at the top right in the pinyin row.
    let first = page(false, &["你好", "拟好", "你", "尼", "泥", "逆"], 0.0);
    assert!(same_row(&first, 0, 5));
    assert!(!first.expand_box.is_empty());
    assert_eq!(first.expand_box.r, first.width - LAYOUT_MARGIN);
    assert_eq!(first.expand_box.t, first.preedit_boxes[0].t);
    assert_eq!(first.expand_box.b, first.preedit_boxes[0].b);
    assert!(first.next_box.r < first.expand_box.l);
    assert_eq!(first.next_box.t, first.preedit_boxes[0].t);
    assert_eq!(first.next_box.b, first.preedit_boxes[0].b);
    assert!(first.prev_box.r < first.next_box.l);
    assert!(first.preedit_boxes[0].r < first.prev_box.l);
    assert!(first.cells.last().unwrap().all.r <= first.width - LAYOUT_MARGIN);

    // A later page with long candidates keeps the width and wraps: taller, not wider, controls in place.
    let later = page(
        false,
        &[
            "中华人民共和国国务院",
            "中华人民共和国",
            "中华人民",
            "中华",
            "中",
        ],
        first.width,
    );
    assert_eq!(later.width, first.width);
    assert!(later.height > first.height);
    assert!(!same_row(&later, 0, 4));
    assert_eq!(later.expand_box.l, first.expand_box.l);
    assert_eq!(later.expand_box.t, first.expand_box.t);
    assert_eq!(later.next_box.l, first.next_box.l);
    assert_eq!(later.next_box.t, first.next_box.t);
    for c in &later.cells {
        assert!(c.all.r <= later.width - LAYOUT_MARGIN);
    }
    // A short later page keeps the width too.
    assert_eq!(page(false, &["你"], first.width).width, first.width);
    // One candidate wider than the kept width widens the box for it.
    let wide = page(
        false,
        &["一二三四五六七八九十一二三四五六七八九十一二三四五六七八九十一二三四五六七八九十"],
        first.width,
    );
    assert!(wide.width > first.width);

    // Monitor width: the first page wraps within it.
    let mut narrow_wrap = CandidateLayout::default();
    narrow_wrap.vertical = false;
    for _ in 0..9 {
        narrow_wrap
            .cells
            .push(LayoutCell::new("1.", "中华人民共和国", ""));
    }
    narrow_wrap.max_width = 400.0;
    narrow_wrap.run(measure);
    assert!(narrow_wrap.width <= 400.0);
    assert!(!same_row(&narrow_wrap, 0, 8));

    // Down: arrows in the same spot (no expand chevron in vertical mode); width kept.
    let down = page(true, &["你好", "拟好", "你"], 0.0);
    assert!(down.expand_box.is_empty());
    assert_eq!(down.next_box.r, down.width - LAYOUT_MARGIN);
    assert_eq!(down.next_box.t, down.preedit_boxes[0].t);
    assert_eq!(page(true, &["你"], down.width).width, down.width);
    assert!(page(true, &["中华人民共和国国务院中华人民共和国"], down.width).width > down.width);

    // The pig (Picnic) sits left; controls stay at the right edge.
    let mut picnic = CandidateLayout::default();
    picnic.vertical = false;
    picnic.picnic = true;
    picnic.preedit = vec!["ni hao".to_owned()];
    picnic.cells = vec![
        LayoutCell::new("1.", "你好", ""),
        LayoutCell::new("2.", "你", ""),
    ];
    picnic.has_next = true;
    picnic.run(measure);
    assert!(!picnic.pig_box.is_empty());
    assert!(picnic.pig_box.r < picnic.cells[0].all.l);
    assert!(picnic.pig_box.r < picnic.preedit_boxes[0].l);
    assert!(picnic.pig_box.t >= LAYOUT_MARGIN && picnic.pig_box.b <= picnic.height - LAYOUT_MARGIN);
    assert_eq!(picnic.expand_box.r, picnic.width - LAYOUT_MARGIN);
    assert!(picnic.next_box.r < picnic.expand_box.l);

    // Clicks: candidate, expand chevron, arrow, faint arrow of missing page.
    assert_eq!(
        first.hit(first.cells[2].all.l + 1.0, first.cells[2].all.t + 1.0),
        2
    );
    assert_eq!(
        first.hit(first.expand_box.l + 1.0, first.expand_box.t + 1.0),
        HIT_EXPAND
    );
    assert_eq!(
        first.hit(first.next_box.l + 1.0, first.next_box.t + 1.0),
        HIT_NEXT
    );
    assert_eq!(
        first.hit(first.prev_box.l + 1.0, first.prev_box.t + 1.0),
        HIT_NONE
    );
    assert_eq!(
        later.hit(later.prev_box.l + 1.0, later.prev_box.t + 1.0),
        HIT_PREV
    );
    assert_eq!(
        later.hit(later.cells[4].all.l + 1.0, later.cells[4].all.b - 1.0),
        4
    );
    assert_eq!(first.hit(1.0, 1.0), HIT_NONE);
}

#[test]
fn inline_preedit_romaji_aux_and_narrow_clamping() {
    let mut l = CandidateLayout::default();
    l.vertical = true;
    l.aux = "ojousama".to_owned();
    l.cells = vec![
        LayoutCell::new("", "お嬢様", ""),
        LayoutCell::new("", "おじょうさま", ""),
    ];
    l.has_next = true;
    l.max_width = 1000.0;
    l.run(measure);
    assert!(l.preedit_boxes.is_empty());
    assert_eq!(l.aux_box.l, LAYOUT_MARGIN);
    assert_eq!(l.aux_box.t, LAYOUT_MARGIN);
    assert_eq!(l.next_box.t, l.aux_box.t);
    assert_eq!(l.next_box.b, l.aux_box.b);
    assert!(l.aux_box.r < l.prev_box.l);
    assert!(l.prev_box.r < l.next_box.l);
    assert_eq!(l.next_box.r, l.width - LAYOUT_MARGIN);
    assert!(l.aux_box.b < l.cells[0].all.t);

    let mut wider = l.clone();
    wider.aux = "ojousama  10/18".to_owned();
    wider.has_prev = true;
    wider.keep_width = l.width;
    wider.run(measure);
    assert!(wider.width > l.width);
    assert!(wider.aux_box.r < wider.prev_box.l);
    assert_eq!(wider.next_box.r, wider.width - LAYOUT_MARGIN);

    let mut picnic_aux = l.clone();
    picnic_aux.picnic = true;
    picnic_aux.run(measure);
    assert!(!picnic_aux.pig_box.is_empty());
    assert!(picnic_aux.pig_box.r < picnic_aux.aux_box.l);
    assert!(picnic_aux.aux_box.r < picnic_aux.prev_box.l);
    assert_eq!(picnic_aux.next_box.r, picnic_aux.width - LAYOUT_MARGIN);

    // Narrow monitor (maxWidth = 300) with long romaji aux + arrows.
    let mut narrow = CandidateLayout::default();
    narrow.vertical = true;
    narrow.aux = "watashihanihongononyuuryokutesutowoshiteimasu  10/18".to_owned();
    narrow.cells = vec![
        LayoutCell::new("", "私は日本語の入力テスト", ""),
        LayoutCell::new("", "わたしはにほんご", ""),
    ];
    narrow.has_prev = true;
    narrow.has_next = true;
    narrow.max_width = 300.0;
    narrow.run(measure);
    assert!(narrow.width <= 300.0);
    assert!(narrow.aux_box.r <= narrow.prev_box.l - LAYOUT_SPACING);
    assert!(narrow.aux_box.r <= narrow.width - LAYOUT_MARGIN);
    assert!(narrow.aux_box.r > narrow.aux_box.l);

    let mut narrow_picnic = narrow.clone();
    narrow_picnic.picnic = true;
    narrow_picnic.run(measure);
    assert!(!narrow_picnic.pig_box.is_empty());
    assert!(narrow_picnic.pig_box.r < narrow_picnic.aux_box.l);
    assert!(narrow_picnic.aux_box.r <= narrow_picnic.prev_box.l - LAYOUT_SPACING);
    assert!(narrow_picnic.aux_box.r <= narrow_picnic.width - LAYOUT_MARGIN);

    let mut narrow_no_arrows = narrow.clone();
    narrow_no_arrows.has_prev = false;
    narrow_no_arrows.has_next = false;
    narrow_no_arrows.run(measure);
    assert!(narrow_no_arrows.width <= 300.0);
    assert!(narrow_no_arrows.aux_box.r <= narrow_no_arrows.width - LAYOUT_MARGIN);
    assert!(narrow_no_arrows.aux_box.r > narrow_no_arrows.aux_box.l);
}

#[test]
fn expanded_multi_row_layout_and_active_row() {
    for picnic in [false, true] {
        let mut col = CandidateLayout::default();
        col.vertical = false;
        col.picnic = picnic;
        col.preedit = vec!["shi".to_owned()];
        col.cells = vec![
            LayoutCell::new("1.", "是", ""),
            LayoutCell::new("2.", "时", ""),
            LayoutCell::new("3.", "事", ""),
            LayoutCell::new("4.", "十", ""),
            LayoutCell::new("5.", "市", ""),
            LayoutCell::new("6.", "世", ""),
        ];
        col.has_next = true;
        col.max_width = 1000.0;
        col.run(measure);

        let mut exp = CandidateLayout::default();
        exp.vertical = false;
        exp.picnic = picnic;
        exp.expanded = true;
        exp.max_rows = 5;
        exp.cursor = 0;
        exp.preedit = vec!["shi".to_owned()];
        exp.keep_width = col.width;
        exp.max_width = 1000.0;
        for _ in 0..40 {
            exp.cells.push(LayoutCell::new("", "测试", ""));
        }
        exp.run(measure);

        assert_eq!(exp.width, col.width);
        assert!(exp.height > col.height);
        assert_eq!(exp.rows.len(), 5);
        assert_eq!(exp.visible_count, exp.cells.len());
        assert!(exp.visible_count < 40);
        assert!(exp.has_next);
        assert!(!exp.divider_box.is_empty());
        assert_eq!(exp.expand_box.l, col.expand_box.l);
        assert_eq!(exp.expand_box.t, col.expand_box.t);
        assert_eq!(
            exp.expand_box.l - exp.next_box.r,
            exp.next_box.l - exp.prev_box.r
        );
        assert_eq!(
            exp.hit(exp.expand_box.l + 1.0, exp.expand_box.t + 1.0),
            HIT_EXPAND
        );
        assert_eq!(
            exp.hit(exp.next_box.l + 1.0, exp.next_box.t + 1.0),
            HIT_NEXT
        );

        assert_eq!(exp.active_row, 0);
        for i in exp.rows[0].start..exp.rows[0].end {
            let c = &exp.cells[i as usize];
            assert!(!c.label.is_empty());
            assert_eq!(c.label_box.l, c.all.l);
            assert!(c.text_box.l > c.label_box.r);
        }
        for i in exp.rows[1].start..(exp.cells.len() as i32) {
            let c = &exp.cells[i as usize];
            assert!(c.label.is_empty());
            assert_eq!(c.text_box.l, c.all.l);
        }

        let row0_count = exp.rows[0].end - exp.rows[0].start;
        for r in 1..exp.rows.len() {
            assert_eq!(exp.rows[r].end - exp.rows[r].start, row0_count);
            for c in 0..row0_count {
                let a = &exp.cells[(exp.rows[r].start + c) as usize];
                let b = &exp.cells[(exp.rows[0].start + c) as usize];
                assert_eq!(a.all.l, b.all.l);
                assert_eq!(a.all.r, b.all.r);
            }
        }

        let row0_box_before = exp.cells[0].all;
        let row1_start = exp.rows[1].start as usize;
        let row1_box_before = exp.cells[row1_start].all;
        exp.update_active_row(exp.rows[1].start, measure);
        assert_eq!(exp.active_row, 1);
        assert!(exp.cells[0].label.is_empty());
        assert_eq!(exp.cells[0].text_box.l, exp.cells[0].all.l);
        assert_eq!(exp.cells[row1_start].label, "1.");
        assert_eq!(
            exp.cells[row1_start].label_box.l,
            exp.cells[row1_start].all.l
        );
        assert!(exp.cells[row1_start].text_box.l > exp.cells[row1_start].label_box.r);
        assert_eq!(exp.cells[0].all.l, row0_box_before.l);
        assert_eq!(exp.cells[0].all.r, row0_box_before.r);
        assert_eq!(exp.cells[row1_start].all.l, row1_box_before.l);
        assert_eq!(exp.cells[row1_start].all.r, row1_box_before.r);

        let row2_start = exp.rows[2].start as usize;
        assert_eq!(
            exp.hit(
                exp.cells[row2_start].all.l + 1.0,
                exp.cells[row2_start].all.t + 1.0
            ),
            exp.rows[2].start
        );
        assert!(
            exp.cells[(exp.rows[0].end - 1) as usize].all.r
                <= exp.width - (LAYOUT_MARGIN + LAYOUT_EXPANDED_RIGHT_INSET) + 0.01
        );

        let hi_row1 = exp.highlight_box(row1_start);
        assert_eq!(hi_row1.l, exp.cells[row1_start].all.l);
        assert_eq!(hi_row1.r, exp.cells[row1_start].text_box.r);
        assert!(hi_row1.r <= exp.cells[row1_start].all.r);

        // Mixed 2-char + 1-char + multi-column phrase.
        let mut mixed = CandidateLayout::default();
        mixed.vertical = false;
        mixed.picnic = picnic;
        mixed.expanded = true;
        mixed.max_rows = 5;
        mixed.cursor = 0;
        mixed.preedit = vec!["ce shi".to_owned()];
        mixed.keep_width = col.width + 120.0;
        mixed.max_width = 1000.0;
        for w in [
            "测试",
            "测时",
            "策试",
            "册谥",
            "测",
            "策",
            "侧",
            "册",
            "厕",
            "笧",
            "恻",
            "测试项目说明",
        ] {
            mixed.cells.push(LayoutCell::new("", w, ""));
        }
        mixed.run(measure);
        assert!(mixed.rows.len() >= 2);
        let m_r1 = mixed.rows[1].start as usize;
        assert_eq!(mixed.cells[m_r1].all.l, mixed.cells[0].all.l);
        assert_eq!(mixed.cells[m_r1].text_box.l, mixed.cells[0].all.l);
        let base_col_w = mixed.cells[0].all.r - mixed.cells[0].all.l;
        let last_c = mixed.cells.last().unwrap();
        assert!(last_c.all.r - last_c.all.l > base_col_w + 1.0);
        mixed.update_active_row(4, measure);
        assert!(
            (mixed.highlight_box(4).r - mixed.highlight_box(4).l)
                < (mixed.cells[4].all.r - mixed.cells[4].all.l)
        );

        if picnic {
            assert!(!exp.pig_box.is_empty());
            assert_eq!(exp.pig_box.b - exp.pig_box.t, col.pig_box.b - col.pig_box.t);
            assert!(exp.pig_box.r < exp.cells[0].all.l);
            assert!(exp.pig_box.r < exp.divider_box.l);
        } else {
            assert!(exp.pig_box.is_empty());
        }

        // Oversized candidate in expanded mode locks width and sets ellipsize flags independently.
        let mut oversized = CandidateLayout::default();
        oversized.vertical = false;
        oversized.picnic = picnic;
        oversized.expanded = true;
        oversized.max_rows = 5;
        oversized.cursor = 0;
        oversized.preedit = vec!["shi".to_owned()];
        oversized.keep_width = col.width;
        oversized.max_width = 1000.0;
        oversized.cells = vec![
            LayoutCell::new("", "是", ""),
            LayoutCell::new(
                "",
                "一二三四五六七八九十一二三四五六七八九十一二三四五六七八九十",
                "",
            ),
            LayoutCell::new(
                "",
                "时",
                "这是一个非常非常非常非常非常非常非常非常长的注释说明",
            ),
        ];
        oversized.run(measure);
        assert_eq!(oversized.width, col.width);
        assert_eq!(oversized.cells.len(), 3);
        assert!(oversized.cells[1].ellipsize_text && !oversized.cells[1].ellipsize_comment);
        assert!(oversized.cells[1].all.r <= oversized.width - LAYOUT_MARGIN);
        assert!(oversized.cells[1].text_box.r <= oversized.width - LAYOUT_MARGIN);
        assert!(!oversized.cells[2].ellipsize_text && oversized.cells[2].ellipsize_comment);
        assert!(oversized.cells[2].comment_box.r <= oversized.width - LAYOUT_MARGIN);
    }
}

#[test]
fn popup_reuse_page_word_and_palettes() {
    // No other page: no arrows.
    let mut single = CandidateLayout::default();
    single.preedit = vec!["a".to_owned()];
    single.cells = vec![LayoutCell::new("1.", "啊", "")];
    single.run(measure);
    assert!(single.prev_box.is_empty() && single.next_box.is_empty());

    // Popup after Picnic page clears arrows and pig (#348).
    let mut reuse = CandidateLayout::default();
    reuse.vertical = false;
    reuse.picnic = true;
    reuse.preedit = vec!["ni".to_owned()];
    reuse.cells = vec![LayoutCell::new("1.", "你", "")];
    reuse.has_next = true;
    reuse.max_width = 1000.0;
    reuse.run(measure);
    assert!(!reuse.next_box.is_empty() && !reuse.pig_box.is_empty());
    reuse.preedit = vec!["日本語暂不可用".to_owned()];
    reuse.cells.clear();
    reuse.has_prev = false;
    reuse.has_next = false;
    reuse.run(measure);
    assert!(reuse.prev_box.is_empty() && reuse.next_box.is_empty() && reuse.pig_box.is_empty());

    // page_word
    let s = |v: &[&str]| v.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
    assert_eq!(
        page_word(&s(&["ni hao"]), 0, true),
        page_word(&s(&["ni", "hao"]), 0, true)
    );
    assert_ne!(
        page_word(&s(&["ni hao"]), 0, true),
        page_word(&s(&["ni hao", "m"]), 0, true)
    );
    assert_eq!(
        page_word(&s(&["今日", "は"]), 0, false),
        page_word(&s(&["京", "は"]), 0, false)
    );
    assert_ne!(
        page_word(&s(&["今日", "は"]), 0, false),
        page_word(&s(&["今日", "は"]), 1, false)
    );
    assert_ne!(
        page_word(&s(&["きょう"]), -1, false),
        page_word(&s(&["きょうは"]), -1, false)
    );

    // Colours & WCAG contrast.
    let readable = |p: Palette| {
        assert!(contrast(p.text, p.back) >= 4.5);
        assert!(contrast(p.cand_text, p.back) >= 4.5);
        assert!(contrast(p.comment, p.back) >= 4.5);
        assert!(contrast(p.learned, p.back) >= 4.5);
        assert!(contrast(p.hilite_text, p.hilite_back) >= 4.5);
        assert!(contrast(p.cand_hilite_text, p.cand_hilite_back) >= 4.5);
        assert!(contrast(p.faint, p.back) >= 3.0);
        assert!(contrast(p.faint, p.back) < contrast(p.text, p.back));
    };
    let blue = SystemColors {
        accent_light2: 0x4cc2ff,
        accent_dark1: 0x0067c0,
        ..SystemColors::default()
    };
    let yellow = SystemColors {
        accent_light2: 0xffe980,
        accent_dark1: 0xc29b00,
        ..SystemColors::default()
    };
    for mut c in [blue, yellow] {
        for dark in [false, true] {
            c.dark = dark;
            let p = system_palette(&c);
            readable(p);
            assert_eq!(
                p.cand_hilite_back,
                if dark {
                    c.accent_light2
                } else {
                    c.accent_dark1
                }
            );
            assert_eq!(dark, p.back < 0x808080);
        }
    }
    let night = SystemColors {
        high_contrast: true,
        window: 0x000000,
        window_text: 0xffffff,
        highlight: 0x8ee3f0,
        highlight_text: 0x263b50,
        gray_text: 0xa6a6a6,
        ..SystemColors::default()
    };
    let desert = SystemColors {
        high_contrast: true,
        window: 0xfffaef,
        window_text: 0x3d3d3d,
        highlight: 0x903909,
        highlight_text: 0xfff5e3,
        gray_text: 0x676767,
        ..SystemColors::default()
    };
    for c in [night, desert] {
        let p = system_palette(&c);
        readable(p);
        assert_eq!(p.back, c.window);
        assert_eq!(p.cand_hilite_back, c.highlight);
        assert_eq!(p.faint, c.gray_text);
        let mut dark_too = c;
        dark_too.dark = true;
        assert_eq!(system_palette(&dark_too).back, c.window);
    }
    let picnic = picnic_palette();
    assert!(contrast(picnic.learned, picnic.back) >= 4.5);
    assert_eq!(picnic.text, 0x4a2f22);
    assert_eq!(picnic.back, 0xfff7e8);
    assert_eq!(picnic.border, 0x5b331c);
    assert_eq!(picnic.hilite_text, 0x4a2f22);
    assert_eq!(picnic.hilite_back, 0xfde0e6);
    assert_eq!(picnic.cand_text, 0x4a2f22);
    assert_eq!(picnic.comment, 0x73533f);
    assert_eq!(picnic.cand_hilite_text, 0xffffff);
    assert_eq!(picnic.cand_hilite_back, 0xc2506a);
}

#[test]
fn viewport_scaling_pill_clearance_and_low_res_proportions() {
    assert_eq!(DEFAULT_FONT_SIZE, 12);
    // Spacious displays (1440p@100%, 4K@150%, portrait 1080x1920@100%) stay at compact_scale == 1.0.
    assert_eq!(viewport_compact_scale(2560.0, 1392.0), 1.0);
    assert_eq!(viewport_compact_scale(1080.0, 1872.0), 1.0);
    assert_eq!(viewport_compact_scale(0.0, 0.0), 1.0);

    // Compact / low-res displays scale smoothly and monotonically, with gentle ~0.92x on 1080p@100%.
    let c720 = viewport_compact_scale(1280.0, 672.0); // 1280x720@100% or 1920x1080@150%
    let c768 = viewport_compact_scale(1366.0, 720.0); // 1366x768@100%
    let c125 = viewport_compact_scale(1536.0, 816.0); // 1920x1080@125%
    let c1080 = viewport_compact_scale(1920.0, 1032.0); // 1920x1080@100%
    let c1440 = viewport_compact_scale(2560.0, 1392.0); // 2560x1440@100%
    assert!(c720 >= 0.75 && c720 < c768);
    assert!(c768 < c125 && c125 < c1080);
    assert!((0.90..=0.93).contains(&c1080) && c1080 < c1440 && c1440 == 1.0);

    // Legible font floor: >= 9 pt (Windows 11 UI font), distinguishing 12 vs 11 pt on 768p/1080p@150%
    // and 10/11/12 pt on 1080p@100%, without enlarging explicit 8 pt user choices.
    assert!(effective_font_pt(14, c768) >= 10.5 && effective_font_pt(14, c768) < 11.5);
    assert!(effective_font_pt(12, c768) > effective_font_pt(11, c768));
    assert!(effective_font_pt(12, c720) > effective_font_pt(11, c720));
    assert!(effective_font_pt(12, c1080) > effective_font_pt(11, c1080));
    assert!(effective_font_pt(11, c1080) > effective_font_pt(10, c1080));
    assert_eq!(effective_font_pt(10, c720), 9.0);
    assert_eq!(effective_font_pt(8, c720), 8.0);
    assert!(effective_font_pt(20, c768) > 15.0 && effective_font_pt(20, c768) < 17.0);

    // Invalid/zero DPI and empty work area fall back cleanly without zeroing font_px or layout_scale.
    let zero_dpi = resolve_candidate_scale(12, 0, RectI::new(0, 0, 1366, 720));
    assert_eq!(zero_dpi.dpi_scale, 1.0);
    assert!(zero_dpi.font_px > 0.0);
    assert_eq!(zero_dpi.compact_scale, c768);
    let empty_work = resolve_candidate_scale(14, 144, RectI::new(0, 0, 0, 0));
    assert_eq!(empty_work.dpi_scale, 1.5);
    assert_eq!(empty_work.compact_scale, 1.0);

    // Same-DPI monitors with different resolutions produce distinct compact_scale.
    let mon1440 = resolve_candidate_scale(14, 96, RectI::new(0, 0, 2560, 1392));
    let mon768 = resolve_candidate_scale(14, 96, RectI::new(0, 0, 1366, 720));
    assert_eq!(mon1440.dpi_scale, mon768.dpi_scale);
    assert!(mon768.compact_scale < mon1440.compact_scale - 0.1);

    // Approximate DirectWrite Microsoft YaHei metrics (lineH = ceil(fontPx * 1.32)).
    let yahei_measure = |font_px: f32| {
        move |text: &str, x: f32, y: f32| -> LayoutBox {
            let mut w = 0.0f32;
            for ch in text.chars() {
                if (ch as u32) > 127 {
                    w += font_px;
                } else if ch == ' ' {
                    w += font_px * 0.30;
                } else if ch.is_ascii_digit() || ch == '.' {
                    w += font_px * 0.48;
                } else {
                    w += font_px * 0.54;
                }
            }
            LayoutBox::new(x, y, x + w.ceil(), y + (font_px * 1.32).ceil())
        }
    };

    struct ScreenCase {
        name: &'static str,
        dpi: u32,
        work: RectI,
        low_res: bool,
    }
    let cases = [
        ScreenCase {
            name: "1366x768 @ 100%",
            dpi: 96,
            work: RectI::new(0, 0, 1366, 720),
            low_res: true,
        },
        ScreenCase {
            name: "1280x720 @ 100%",
            dpi: 96,
            work: RectI::new(0, 0, 1280, 672),
            low_res: true,
        },
        ScreenCase {
            name: "1920x1080 @ 150%",
            dpi: 144,
            work: RectI::new(0, 0, 1920, 1008),
            low_res: true,
        },
        ScreenCase {
            name: "1920x1080 @ 175%",
            dpi: 168,
            work: RectI::new(0, 0, 1920, 996),
            low_res: true,
        },
        ScreenCase {
            name: "1920x1080 @ 125%",
            dpi: 120,
            work: RectI::new(0, 0, 1920, 1020),
            low_res: false,
        },
        ScreenCase {
            name: "1920x1080 @ 100%",
            dpi: 96,
            work: RectI::new(0, 0, 1920, 1032),
            low_res: false,
        },
        ScreenCase {
            name: "1920x1080 @ 200%",
            dpi: 192,
            work: RectI::new(0, 0, 1920, 984),
            low_res: true,
        },
        ScreenCase {
            name: "2560x1440 @ 100%",
            dpi: 96,
            work: RectI::new(0, 0, 2560, 1392),
            low_res: false,
        },
        ScreenCase {
            name: "1080x1920 @ 100%",
            dpi: 96,
            work: RectI::new(0, 0, 1080, 1872),
            low_res: false,
        },
    ];

    for font_pt in [12, 14] {
        for sc in &cases {
            let rs = resolve_candidate_scale(font_pt, sc.dpi, sc.work);
            let m = yahei_measure(rs.font_px);
            let work_w = (sc.work.right - sc.work.left) as f32;
            let work_h = (sc.work.bottom - sc.work.top) as f32;
            let pad = hilite_padding(rs.layout_scale);

            for picnic_mode in [false, true] {
                // Collapsed horizontal "nihao"
                let mut col = CandidateLayout::default();
                col.vertical = false;
                col.picnic = picnic_mode;
                col.scale = rs.layout_scale;
                col.dpi_scale = rs.dpi_scale;
                col.preedit = vec!["ni hao".to_owned()];
                col.cells = vec![
                    LayoutCell::new("1.", "你好", ""),
                    LayoutCell::new("2.", "拟好", ""),
                    LayoutCell::new("3.", "你", ""),
                    LayoutCell::new("4.", "尼", ""),
                    LayoutCell::new("5.", "泥", ""),
                    LayoutCell::new("6.", "逆", ""),
                ];
                col.has_next = true;
                col.max_width = work_w;
                col.max_height = work_h;
                col.run(m);

                let col_dip_h = col.height / rs.dpi_scale;
                let col_dip_w = col.width / rs.dpi_scale;
                assert!(col.width <= work_w && col.height <= work_h, "{}", sc.name);
                // Uncompressed DPI clearance: >= 3.0 DIP between pinyin and selected candidate pills.
                let pill_gap = (col.cells[0].all.t - pad) - (col.preedit_boxes[0].b + pad);
                assert!(
                    pill_gap >= 3.0 * rs.dpi_scale,
                    "{} font={} picnic={} pill_gap={} < {}",
                    sc.name,
                    font_pt,
                    picnic_mode,
                    pill_gap,
                    3.0 * rs.dpi_scale
                );
                if sc.low_res {
                    assert!(
                        (50.0..=64.0).contains(&col_dip_h),
                        "{} col_dip_h={}",
                        sc.name,
                        col_dip_h
                    );
                    if work_h / rs.dpi_scale >= 640.0 {
                        assert!(col_dip_h / (work_h / rs.dpi_scale) < 0.095, "{}", sc.name);
                        assert!(col_dip_w / (work_w / rs.dpi_scale) < 0.26, "{}", sc.name);
                    }
                } else {
                    assert!(
                        (54.0..=78.0).contains(&col_dip_h),
                        "{} col_dip_h={}",
                        sc.name,
                        col_dip_h
                    );
                }
                if picnic_mode {
                    let margin_px = (LAYOUT_MARGIN * rs.layout_scale).round();
                    assert!(!col.pig_box.is_empty());
                    assert!(col.pig_box.t >= margin_px && col.pig_box.b <= col.height - margin_px);
                }

                // Expanded 5-row grid stays locked to collapsed width, bounded, and >= 2.0 DIP clear of divider.
                let mut exp = CandidateLayout::default();
                exp.vertical = false;
                exp.picnic = picnic_mode;
                exp.expanded = true;
                exp.max_rows = 5;
                exp.cursor = 0;
                exp.scale = rs.layout_scale;
                exp.dpi_scale = rs.dpi_scale;
                exp.preedit = vec!["ni hao".to_owned()];
                exp.keep_width = col.width;
                exp.max_width = work_w;
                exp.max_height = work_h;
                for _ in 0..40 {
                    exp.cells.push(LayoutCell::new("", "你好", ""));
                }
                exp.run(m);

                assert_eq!(exp.width, col.width, "{}", sc.name);
                assert_eq!(exp.rows.len(), 5, "{}", sc.name);
                let top_div_gap = exp.divider_box.t - (exp.preedit_boxes[0].b + pad);
                let bot_div_gap = (exp.cells[0].all.t - pad) - exp.divider_box.b;
                assert!(
                    top_div_gap >= 2.0 * rs.dpi_scale,
                    "{} top_div_gap={} < {}",
                    sc.name,
                    top_div_gap,
                    2.0 * rs.dpi_scale
                );
                assert!(
                    bot_div_gap >= 2.0 * rs.dpi_scale,
                    "{} bot_div_gap={} < {}",
                    sc.name,
                    bot_div_gap,
                    2.0 * rs.dpi_scale
                );
                if work_h / rs.dpi_scale >= 640.0 {
                    assert!(exp.height / work_h < 0.25, "{}", sc.name);
                }

                // Vertical 6-candidate list
                let mut vert = CandidateLayout::default();
                vert.vertical = true;
                vert.picnic = picnic_mode;
                vert.scale = rs.layout_scale;
                vert.dpi_scale = rs.dpi_scale;
                vert.preedit = vec!["ni hao".to_owned()];
                vert.cells = vec![
                    LayoutCell::new("1.", "你好", ""),
                    LayoutCell::new("2.", "拟好", ""),
                    LayoutCell::new("3.", "你", ""),
                    LayoutCell::new("4.", "尼", ""),
                    LayoutCell::new("5.", "泥", ""),
                    LayoutCell::new("6.", "逆", ""),
                ];
                vert.has_next = true;
                vert.max_width = work_w;
                vert.max_height = work_h;
                vert.run(m);

                let vert_pill_gap = (vert.cells[0].all.t - pad) - (vert.preedit_boxes[0].b + pad);
                assert!(vert_pill_gap >= 3.0 * rs.dpi_scale, "{}", sc.name);
                if work_h / rs.dpi_scale >= 640.0 {
                    assert!(vert.height / work_h < 0.28, "{}", sc.name);
                }
                assert!(vert.width <= work_w, "{}", sc.name);
            }

            // Notice pill stays sleek and compact.
            let mut pill = CandidateLayout::default();
            pill.vertical = false;
            pill.picnic = true;
            pill.scale = rs.layout_scale;
            pill.dpi_scale = rs.dpi_scale;
            pill.preedit = vec!["中".to_owned()];
            pill.max_width = work_w;
            pill.max_height = work_h;
            pill.run(m);
            assert!(pill.height / rs.dpi_scale <= 44.0, "{}", sc.name);
            assert!(pill.pig_box.is_empty());
        }
    }

    // Single-row Picnic box (PinyinRow=0, no paging controls): pig stays recognizable (>= 22 DIP)
    // while remaining cleanly inside the card border.
    {
        let rs = resolve_candidate_scale(12, 96, RectI::new(0, 0, 1366, 720));
        let mut no_pinyin = CandidateLayout::default();
        no_pinyin.vertical = false;
        no_pinyin.picnic = true;
        no_pinyin.scale = rs.layout_scale;
        no_pinyin.dpi_scale = rs.dpi_scale;
        no_pinyin.cells = vec![
            LayoutCell::new("1.", "你好", ""),
            LayoutCell::new("2.", "拟好", ""),
        ];
        no_pinyin.max_width = 1366.0;
        no_pinyin.max_height = 720.0;
        no_pinyin.run(yahei_measure(rs.font_px));
        let border_px = (3.0 * rs.layout_scale).round().max(1.0);
        assert!(!no_pinyin.pig_box.is_empty());
        assert!(no_pinyin.pig_box.b - no_pinyin.pig_box.t >= 22.0);
        assert!(
            no_pinyin.pig_box.t >= border_px && no_pinyin.pig_box.b <= no_pinyin.height - border_px
        );
    }

    // Extreme accessibility font size on a tiny screen caps expanded rows to stay within max_height.
    {
        let rs = resolve_candidate_scale(72, 96, RectI::new(0, 0, 800, 440));
        let mut huge = CandidateLayout::default();
        huge.vertical = false;
        huge.expanded = true;
        huge.max_rows = 5;
        huge.cursor = 0;
        huge.scale = rs.layout_scale;
        huge.dpi_scale = rs.dpi_scale;
        huge.preedit = vec!["shi".to_owned()];
        huge.max_width = 800.0;
        huge.max_height = 440.0;
        for _ in 0..40 {
            huge.cells.push(LayoutCell::new("", "是", ""));
        }
        huge.run(yahei_measure(rs.font_px));
        assert!(!huge.rows.is_empty() && huge.rows.len() < 5);
        assert!(huge.height <= 440.0);
    }
}

#[test]
fn vertical_comments_respect_screen_and_picnic_inset() {
    for picnic in [false, true] {
        let mut l = CandidateLayout::default();
        l.vertical = true;
        l.picnic = picnic;
        l.max_width = 180.0;
        l.keep_width = 400.0;
        l.cells = vec![
            LayoutCell::new("1.", "中", "khlg".repeat(40)),
            LayoutCell::new("2.", "国", "~tf"),
        ];
        l.run(measure);
        assert_eq!(l.width, l.max_width);
        assert!(l.cells[0].ellipsize_comment);
        assert_eq!(l.cells[0].comment_box.r, l.width - LAYOUT_MARGIN);
        assert_eq!(l.cells[0].comment_box.l, l.cells[1].comment_box.l);
        assert!(!l.cells[1].ellipsize_comment);
        l.max_width = 110.0;
        l.run(measure);
        assert!(l.width <= l.max_width);
        assert!(l.cells[0].comment_box.r <= l.width - LAYOUT_MARGIN);
    }
}

#[test]
fn learned_dot_fits_between_word_and_comment_in_every_mode() {
    let mut item = sebtype_core::Candidate::new("中");
    item.learned = true;
    item.comment = "khlg".into();
    for (vertical, expanded) in [(false, false), (true, false), (false, true)] {
        let mut l = CandidateLayout::default();
        l.vertical = vertical;
        l.expanded = expanded;
        l.picnic = true;
        l.max_width = 420.0;
        l.forced_cols = 2;
        l.cells = vec![LayoutCell::from_candidate("1.", &item); 4];
        l.cells[1].learned = false;
        l.cells[2].comment.clear();
        l.run(measure);
        for cursor in [0, 2] {
            l.update_active_row(cursor, measure);
            assert!(l.cells[1].marker_box(l.scale).is_empty());
            for i in [0, 2, 3] {
                let c = &l.cells[i];
                let dot = c.marker_box(l.scale);
                assert_eq!(dot.r - dot.l, 4.0);
                assert_eq!(
                    (dot.t + dot.b) * 0.5,
                    (c.text_box.t + c.text_box.b) * 0.5 - 4.0
                );
                assert!(c.label_box.r <= c.text_box.l && c.text_box.r < dot.l);
                assert!(c.comment.is_empty() || dot.r < c.comment_box.l);
                let pill = l.highlight_box(i);
                assert!(pill.t < dot.t && dot.b < pill.b && dot.r <= pill.r);
                assert_eq!(l.hit(dot.l, dot.t), i as i32);
            }
        }
    }
}
