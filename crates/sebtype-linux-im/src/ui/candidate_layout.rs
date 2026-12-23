//! UTF-8 candidate popup and language pill layout and theme palettes
//! (shared SebType Picnic and KDE Breeze visual geometry).

use sebtype_core::{pack_expanded_grid, ExpandedGridMetrics, ExpandedRow, EXPANDED_MAX_COLS};

const MARGIN: f32 = 12.0;
const SPACING: f32 = 10.0;
const VERT_CANDIDATE_SPACING: f32 = 5.0;
const HORIZ_CANDIDATE_SPACING: f32 = 12.0;
const EXPANDED_COL_SPACING: f32 = 10.0;
const EXPANDED_ROW_SPACING: f32 = 8.0;
const EXPANDED_RIGHT_INSET: f32 = 4.0;
const HILITE_SPACING: f32 = 4.0;
const MIN_WIDTH: f32 = 160.0;
const PIG_WIDTH: f32 = 158.0;
const PIG_HEIGHT: f32 = 160.0;
const PIG_GAP: f32 = 9.0;
const PICNIC_BORDER: f32 = 3.0;
const PICNIC_SHADOW: f32 = 2.0;
const ARROW_WIDTH: f32 = 0.8;
const ARROW_GAP: f32 = 4.0;
const EXPAND_WIDTH: f32 = 0.95;
const EXPAND_GAP: f32 = 4.0;

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct CandidateConfig {
    pub vertical: bool,
    pub font_size: i32,
    pub picnic: bool,
    pub pinyin_row: bool,
}

impl Default for CandidateConfig {
    fn default() -> Self {
        Self {
            vertical: false,
            font_size: 14,
            picnic: true,
            pinyin_row: true,
        }
    }
}

impl CandidateConfig {
    pub fn parse(ini: &str) -> Self {
        let mut cfg = Self::default();
        let mut section = String::new();
        for raw_line in ini.lines() {
            let line = raw_line.trim_end_matches('\r').trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            if line.len() > 1 && line.starts_with('[') && line.ends_with(']') {
                section = line[1..line.len() - 1].to_string();
                continue;
            }
            if section != "Candidates" {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let key = k.trim();
            let val = v.trim();
            match key {
                "Vertical" => cfg.vertical = matches!(val, "1" | "true" | "True"),
                "Picnic" => cfg.picnic = !matches!(val, "0" | "false" | "False"),
                "PinyinRow" => cfg.pinyin_row = !matches!(val, "0" | "false" | "False"),
                "FontSize" => {
                    if let Ok(n) = val.parse::<i32>() {
                        cfg.font_size = n.clamp(8, 72);
                    }
                }
                _ => {}
            }
        }
        cfg
    }
}

/// A rectangle in logical (or scaled) pixels.
#[derive(Debug, Default, Copy, Clone, PartialEq)]
pub struct UiBox {
    pub l: f32,
    pub t: f32,
    pub r: f32,
    pub b: f32,
}

impl UiBox {
    pub const fn new(l: f32, t: f32, r: f32, b: f32) -> Self {
        Self { l, t, r, b }
    }
    pub fn is_empty(&self) -> bool {
        self.r <= self.l || self.b <= self.t
    }
    pub fn width(&self) -> f32 {
        self.r - self.l
    }
    pub fn height(&self) -> f32 {
        self.b - self.t
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.l && x < self.r && y >= self.t && y < self.b
    }
    pub fn move_by(&mut self, dx: f32, dy: f32) {
        self.l += dx;
        self.r += dx;
        self.t += dy;
        self.b += dy;
    }
}

#[derive(Debug, Default, Clone)]
pub struct CandidateCell {
    pub label: String,
    pub text: String,
    pub comment: String,
    pub all: UiBox,
    pub label_box: UiBox,
    pub text_box: UiBox,
    pub comment_box: UiBox,
    pub ellipsize_text: bool,
    pub ellipsize_comment: bool,
}

#[derive(Debug, Default, Copy, Clone)]
pub(crate) struct ExpandedCellRaw {
    text_w: f32,
    text_h: f32,
    comment_w: f32,
    comment_h: f32,
}

#[derive(Debug, Clone)]
pub struct CandidateLayout {
    pub vertical: bool,
    pub picnic: bool,
    pub expanded: bool,
    pub max_rows: i32,
    pub forced_cols: i32,
    pub cursor: i32,
    pub scale: f32,
    pub preedit: Vec<String>,
    pub aux: String,
    pub cells: Vec<CandidateCell>,
    pub has_prev: bool,
    pub has_next: bool,
    pub keep_width: f32,
    pub max_width: f32,

    pub width: f32,
    pub card_height: f32,
    pub height: f32,
    pub preedit_boxes: Vec<UiBox>,
    pub aux_box: UiBox,
    pub pig_box: UiBox,
    pub prev_box: UiBox,
    pub next_box: UiBox,
    pub expand_box: UiBox,
    pub divider_box: UiBox,
    pub rows: Vec<ExpandedRow>,
    pub grid_cols: i32,
    pub active_row: i32,
    pub visible_count: usize,

    pub(crate) digit_label_w: f32,
    pub(crate) expanded_space: f32,
    pub(crate) expanded_raw: Vec<ExpandedCellRaw>,
}

impl Default for CandidateLayout {
    fn default() -> Self {
        Self {
            vertical: false,
            picnic: true,
            expanded: false,
            max_rows: 0,
            forced_cols: 0,
            cursor: -1,
            scale: 1.0,
            preedit: Vec::new(),
            aux: String::new(),
            cells: Vec::new(),
            has_prev: false,
            has_next: false,
            keep_width: 0.0,
            max_width: f32::INFINITY,
            width: 0.0,
            card_height: 0.0,
            height: 0.0,
            preedit_boxes: Vec::new(),
            aux_box: UiBox::default(),
            pig_box: UiBox::default(),
            prev_box: UiBox::default(),
            next_box: UiBox::default(),
            expand_box: UiBox::default(),
            divider_box: UiBox::default(),
            rows: Vec::new(),
            grid_cols: 0,
            active_row: -1,
            visible_count: 0,
            digit_label_w: 0.0,
            expanded_space: 0.0,
            expanded_raw: Vec::new(),
        }
    }
}

impl CandidateLayout {
    pub const HIT_NONE: i32 = -1;
    pub const HIT_PREV: i32 = -2;
    pub const HIT_NEXT: i32 = -3;
    pub const HIT_EXPAND: i32 = -4;

    pub fn run<F>(&mut self, mut measure: F)
    where
        F: FnMut(&str, f32, f32) -> UiBox,
    {
        let s = self.scale;
        let margin = (MARGIN * s).round();
        let spacing = (SPACING * s).round();
        let cand_spacing = ((if self.vertical {
            VERT_CANDIDATE_SPACING
        } else {
            HORIZ_CANDIDATE_SPACING
        }) * s)
            .round();
        let expanded_col_gap = (EXPANDED_COL_SPACING * s).round();
        let expanded_row_gap = (EXPANDED_ROW_SPACING * s).round();
        let expanded_right_inset = (EXPANDED_RIGHT_INSET * s).round();
        let space = (HILITE_SPACING * s).round();
        let min_width = (MIN_WIDTH * s).round();
        let shadow = if self.picnic {
            (PICNIC_SHADOW * s).round()
        } else {
            0.0
        };
        let border = if self.picnic {
            (PICNIC_BORDER * s).round()
        } else {
            1.0
        };
        let expanded_grid = self.expanded && !self.vertical;
        let initial_has_next = self.has_next;
        let show_expand = !self.vertical
            && !self.cells.is_empty()
            && (self.expanded || self.has_prev || initial_has_next);
        let initial_arrows = self.has_prev || initial_has_next;

        let line = measure("‹›", 0.0, 0.0);
        let line_h = (line.b - line.t).max(1.0);
        let arrow_w = (line_h * ARROW_WIDTH).round();
        let arrow_gap = (ARROW_GAP * s).round();
        let arrows_w = 2.0 * arrow_w + arrow_gap;
        let expand_w = (line_h * EXPAND_WIDTH).round();
        let expand_gap = (EXPAND_GAP * s).round();

        let mut digit_h: f32 = 0.0;
        self.digit_label_w = 0.0;
        let mut em_width = line_h;
        if expanded_grid {
            for d in 1..=EXPANDED_MAX_COLS {
                let db = measure(&format!("{d}."), 0.0, 0.0);
                self.digit_label_w = self.digit_label_w.max(db.width());
                digit_h = digit_h.max(db.height());
            }
            let em_box = measure("测", 0.0, 0.0);
            if em_box.width() > 0.0 {
                em_width = em_box.width();
            }
        }
        let digit_slot = if expanded_grid {
            self.digit_label_w + space
        } else {
            0.0
        };
        self.expanded_space = space;
        self.expanded_raw.clear();
        let mut expanded_item_widths = Vec::new();
        let mut expanded_item_heights = Vec::new();
        if expanded_grid {
            self.expanded_raw.reserve(self.cells.len());
            expanded_item_widths.reserve(self.cells.len());
            expanded_item_heights.reserve(self.cells.len());
            for c in &mut self.cells {
                c.label.clear();
                c.label_box = UiBox::default();
                c.text_box = UiBox::default();
                c.comment_box = UiBox::default();
                c.ellipsize_text = false;
                c.ellipsize_comment = false;
                let tb = measure(&c.text, 0.0, 0.0);
                let cb = if c.comment.is_empty() {
                    UiBox::default()
                } else {
                    measure(&c.comment, 0.0, 0.0)
                };
                let tw = tb.width();
                let th = tb.height();
                let cw = if cb.is_empty() { 0.0 } else { cb.width() };
                let ch = if cb.is_empty() { 0.0 } else { cb.height() };
                self.expanded_raw.push(ExpandedCellRaw {
                    text_w: tw,
                    text_h: th,
                    comment_w: cw,
                    comment_h: ch,
                });
                expanded_item_widths.push(
                    tw + if c.comment.is_empty() {
                        0.0
                    } else {
                        space + cw
                    },
                );
                expanded_item_heights.push(digit_h.max(th).max(ch));
            }
        }

        let mut shift: f32 = 0.0;
        let mut pig_w: f32 = 0.0;
        let mut pig_h: f32 = 0.0;
        let mut effective_has_next = initial_has_next;

        for pass in 0..2 {
            if !expanded_grid {
                for c in &mut self.cells {
                    let mut x = 0.0;
                    c.ellipsize_text = false;
                    c.ellipsize_comment = false;
                    c.label_box = if c.label.is_empty() {
                        UiBox::default()
                    } else {
                        measure(&c.label, x, 0.0)
                    };
                    if !c.label.is_empty() {
                        x = c.label_box.r + space;
                    }
                    c.text_box = measure(&c.text, x, 0.0);
                    c.comment_box = UiBox::default();
                    if !c.comment.is_empty() && !self.vertical {
                        c.comment_box = measure(&c.comment, c.text_box.r + space, 0.0);
                    }
                    c.all = UiBox::new(
                        0.0,
                        0.0,
                        if c.comment_box.is_empty() {
                            c.text_box.r
                        } else {
                            c.comment_box.r
                        },
                        c.label_box.b.max(c.text_box.b).max(c.comment_box.b),
                    );
                }
            }

            let header_controls = initial_arrows || show_expand;
            let header_controls_w = (if initial_arrows { arrows_w } else { 0.0 })
                + (if initial_arrows && show_expand {
                    expand_gap
                } else {
                    0.0
                })
                + (if show_expand { expand_w } else { 0.0 });

            let mut y = margin;
            let mut right: f32 = 0.0;

            self.preedit_boxes.clear();
            self.prev_box = UiBox::default();
            self.next_box = UiBox::default();
            self.expand_box = UiBox::default();
            self.divider_box = UiBox::default();
            self.pig_box = UiBox::default();
            self.rows.clear();
            self.grid_cols = 0;
            self.active_row = -1;
            self.visible_count = 0;

            let mut top_h: f32 = 0.0;
            if !self.preedit.is_empty() {
                let mut x = margin;
                for seg in &self.preedit {
                    let b = measure(seg, x, y);
                    self.preedit_boxes.push(b);
                    x = b.r;
                    top_h = top_h.max(b.b - b.t);
                }
                right = right.max(
                    x + if header_controls {
                        spacing + header_controls_w
                    } else {
                        0.0
                    },
                );
            }
            self.aux_box = UiBox::default();
            if !self.aux.is_empty() {
                let aux_y = if self.preedit.is_empty() {
                    y
                } else {
                    y + top_h + spacing
                };
                self.aux_box = measure(&self.aux, margin, aux_y);
                if self.preedit.is_empty() {
                    top_h = self.aux_box.b - self.aux_box.t;
                }
                right = right.max(
                    self.aux_box.r
                        + if header_controls && self.preedit.is_empty() {
                            spacing + header_controls_w
                        } else {
                            0.0
                        },
                );
            }
            let arrow_top = y;
            let has_header = !self.preedit.is_empty()
                || !self.aux.is_empty()
                || (header_controls && !self.cells.is_empty());
            if !self.preedit.is_empty() || !self.aux.is_empty() {
                y = (if self.aux.is_empty() {
                    y + top_h
                } else {
                    self.aux_box.b
                }) + spacing;
            } else if header_controls && !self.cells.is_empty() {
                top_h = line_h;
                right = right.max(margin + header_controls_w);
                y += top_h + spacing;
            }

            if self.cells.is_empty() {
                self.card_height = (2.0 * margin).max(y - spacing + margin);
                self.width = (right + margin)
                    .max(self.keep_width - shift)
                    .max(self.card_height);
                if self.preedit_boxes.len() == 1 && self.aux.is_empty() {
                    let text_w = self.preedit_boxes[0].width();
                    let centered_x = ((self.width - text_w) / 2.0).round();
                    let dx = centered_x - self.preedit_boxes[0].l;
                    self.preedit_boxes[0].move_by(dx, 0.0);
                }
                self.height = self.card_height + shadow;
                break;
            }

            let mut divider_y = 0.0;
            if expanded_grid && has_header {
                divider_y = (y - spacing * 0.5 + 2.0 * s).round();
                y += (4.0 * s).round();
            }

            let top = y;
            if expanded_grid {
                if self.keep_width > 0.0 {
                    self.width = (self.keep_width - shift)
                        .max(min_width)
                        .min(self.max_width - shift);
                } else {
                    let mut inner = 0.0;
                    let sample = expanded_item_widths.len().min(6);
                    for (i, &w) in expanded_item_widths.iter().take(sample).enumerate() {
                        inner += (if i > 0 { expanded_col_gap } else { 0.0 }) + digit_slot + w;
                    }
                    self.width = (margin + inner + margin)
                        .max(right + margin)
                        .max(min_width)
                        .min(self.max_width - shift);
                }
                let content_w = (self.width - 2.0 * margin - expanded_right_inset).max(1.0);
                let grid = pack_expanded_grid(
                    &expanded_item_widths,
                    content_w,
                    digit_slot,
                    em_width,
                    expanded_col_gap,
                    self.max_rows,
                    self.forced_cols,
                );
                self.grid_cols = grid.cols;
                self.rows = grid.rows.clone();
                self.visible_count = grid.cells.len();

                for (r, row) in grid.rows.iter().enumerate() {
                    if r > 0 {
                        y += expanded_row_gap;
                    }
                    let mut row_h = digit_h;
                    for i in row.start..row.end {
                        row_h = row_h.max(expanded_item_heights[i as usize]);
                    }
                    for i in row.start..row.end {
                        let gc = &grid.cells[i as usize];
                        self.cells[i as usize].all =
                            UiBox::new(margin + gc.left, y, margin + gc.right, y + row_h);
                    }
                    y += row_h;
                }
            } else {
                let mut inner = 0.0;
                let mut widest: f32 = 0.0;
                for (i, c) in self.cells.iter().enumerate() {
                    let w = c.all.r;
                    widest = widest.max(w);
                    inner = if self.vertical {
                        0.0
                    } else {
                        inner + (if i > 0 { cand_spacing } else { 0.0 }) + w
                    };
                }
                let mut comment_left = 0.0;
                if self.vertical {
                    comment_left = margin + widest + space;
                    let mut comment_right = margin + widest;
                    for c in &self.cells {
                        if !c.comment.is_empty() {
                            comment_right =
                                comment_right.max(comment_left + measure(&c.comment, 0.0, 0.0).r);
                        }
                    }
                    inner = comment_right - margin;
                }

                let fit = margin + (if self.vertical { inner } else { widest }) + margin;
                let w = if self.keep_width > 0.0 {
                    (self.keep_width - shift).max(fit)
                } else {
                    margin + inner + margin
                };
                self.width = w
                    .max(right + margin)
                    .max(min_width)
                    .min(self.max_width - shift)
                    .max(fit);

                if self.vertical {
                    for i in 0..self.cells.len() {
                        if i > 0 {
                            y += cand_spacing;
                        }
                        let c = &mut self.cells[i];
                        if !c.label_box.is_empty() {
                            c.label_box.move_by(margin, y);
                        }
                        c.text_box.move_by(margin, y);
                        c.all = UiBox::new(margin, y, self.width - margin, y + c.all.b);
                        if !c.comment.is_empty() {
                            c.comment_box = measure(&c.comment, comment_left, c.text_box.t);
                        }
                        y = c.all.b;
                    }
                } else {
                    let mut x = margin;
                    let mut h: f32 = 0.0;
                    let mut row_start: usize = 0;
                    let n = self.cells.len();
                    for i in 0..n {
                        let cw = self.cells[i].all.r;
                        let ch = self.cells[i].all.b;
                        if i > 0 && x + cand_spacing + cw > self.width - margin {
                            for cell in &mut self.cells[row_start..i] {
                                cell.all.b = cell.all.t + h;
                            }
                            self.rows.push(ExpandedRow {
                                start: row_start as i32,
                                end: i as i32,
                            });
                            y += h + cand_spacing;
                            x = margin;
                            h = 0.0;
                            row_start = i;
                        } else if i > 0 {
                            x += cand_spacing;
                        }
                        let c = &mut self.cells[i];
                        if !c.label_box.is_empty() {
                            c.label_box.move_by(x, y);
                        }
                        c.text_box.move_by(x, y);
                        if !c.comment_box.is_empty() {
                            c.comment_box.move_by(x, y);
                        }
                        c.all = UiBox::new(x, y, x + cw, y);
                        x += cw;
                        h = h.max(ch);
                    }
                    for cell in &mut self.cells[row_start..n] {
                        cell.all.b = cell.all.t + h;
                    }
                    self.rows.push(ExpandedRow {
                        start: row_start as i32,
                        end: n as i32,
                    });
                    y += h;
                }
                self.visible_count = self.cells.len();
            }

            if expanded_grid && divider_y > 0.0 {
                self.divider_box =
                    UiBox::new(margin, divider_y, self.width - margin, divider_y + 1.0);
            }

            self.card_height = y + margin;
            self.height = self.card_height + shadow;

            effective_has_next = if expanded_grid {
                (self.visible_count < self.cells.len()) || initial_has_next
            } else {
                initial_has_next
            };
            let effective_arrows = self.has_prev || effective_has_next;
            let effective_controls = effective_arrows || show_expand;
            let effective_controls_w = (if effective_arrows { arrows_w } else { 0.0 })
                + (if effective_arrows && show_expand {
                    expand_gap
                } else {
                    0.0
                })
                + (if show_expand { expand_w } else { 0.0 });

            if effective_controls {
                let t = arrow_top + ((top_h - line_h) / 2.0).round();
                let mut rx = self.width - margin;
                if show_expand {
                    self.expand_box = UiBox::new(rx - expand_w, t, rx, t + line_h);
                    rx = self.expand_box.l - if effective_arrows { expand_gap } else { 0.0 };
                }
                if effective_arrows {
                    self.next_box = UiBox::new(rx - arrow_w, t, rx, t + line_h);
                    self.prev_box = self.next_box;
                    self.prev_box.move_by(-(arrows_w - arrow_w), 0.0);
                }
            }

            if !self.aux.is_empty() {
                let max_aux_r = self.width
                    - margin
                    - if effective_controls && self.preedit.is_empty() {
                        spacing + effective_controls_w
                    } else {
                        0.0
                    };
                self.aux_box.r = self.aux_box.r.min(self.aux_box.l.max(max_aux_r));
            }

            if !self.picnic {
                break;
            }

            if pass == 0 {
                let row_h = self.cells[0].all.b - self.cells[0].all.t;
                let desired_pig_h = ((row_h + margin) * 10.0 / 7.0).floor();
                if self.card_height < desired_pig_h + 2.0 * border {
                    break;
                }
                pig_h = desired_pig_h;
                pig_w = (pig_h * PIG_WIDTH / PIG_HEIGHT).floor();
                shift = pig_w + (margin / 2.0).floor() + (PIG_GAP * s).floor();
                continue;
            }

            let mut pig_top =
                if self.preedit.is_empty() && self.aux.is_empty() && !effective_controls {
                    top
                } else {
                    margin
                };
            pig_top = pig_top.min(self.card_height - border - pig_h).max(border);
            self.pig_box = UiBox::new(margin, pig_top, margin + pig_w, pig_top + pig_h);
            for b in &mut self.preedit_boxes {
                b.move_by(shift, 0.0);
            }
            if !self.aux_box.is_empty() {
                self.aux_box.move_by(shift, 0.0);
            }
            if !self.divider_box.is_empty() {
                self.divider_box.move_by(shift, 0.0);
            }
            for c in self.cells.iter_mut().take(self.visible_count) {
                c.all.move_by(shift, 0.0);
                if !c.label_box.is_empty() {
                    c.label_box.move_by(shift, 0.0);
                }
                if !c.text_box.is_empty() {
                    c.text_box.move_by(shift, 0.0);
                }
                if !c.comment_box.is_empty() {
                    c.comment_box.move_by(shift, 0.0);
                }
            }
            self.width += shift;
            if !self.prev_box.is_empty() {
                self.prev_box.move_by(shift, 0.0);
            }
            if !self.next_box.is_empty() {
                self.next_box.move_by(shift, 0.0);
            }
            if !self.expand_box.is_empty() {
                self.expand_box.move_by(shift, 0.0);
            }
            break;
        }

        if expanded_grid {
            self.has_next = effective_has_next;
            self.cells.truncate(self.visible_count);
            self.expanded_raw.truncate(self.visible_count);
            let cur = self.cursor;
            self.update_active_row(cur, measure);
        }
    }

    pub fn update_active_row<F>(&mut self, new_cursor: i32, mut measure: F)
    where
        F: FnMut(&str, f32, f32) -> UiBox,
    {
        self.cursor = new_cursor;
        self.active_row = -1;
        if !self.expanded || self.vertical || self.cells.is_empty() || self.rows.is_empty() {
            return;
        }

        let clamped = if self.cursor >= 0 && (self.cursor as usize) < self.cells.len() {
            self.cursor
        } else {
            0
        };
        for (r, row) in self.rows.iter().enumerate() {
            if clamped >= row.start && clamped < row.end {
                self.active_row = r as i32;
                break;
            }
        }

        for r in 0..self.rows.len() {
            let is_active = (r as i32) == self.active_row;
            let row = self.rows[r];
            for i in row.start..row.end {
                let idx = i as usize;
                let raw = self.expanded_raw.get(idx).copied().unwrap_or_default();
                let c = &mut self.cells[idx];
                let row_h = c.all.height();
                let mut tx = c.all.l;

                c.label.clear();
                c.label_box = UiBox::default();
                c.ellipsize_text = false;
                c.ellipsize_comment = false;

                if is_active && (i - row.start) < EXPANDED_MAX_COLS {
                    c.label = format!("{}.", (i - row.start) + 1);
                    let lb = measure(&c.label, 0.0, 0.0);
                    let lx = c.all.l;
                    let ly = c.all.t + ((row_h - lb.height()) * 0.5).round();
                    c.label_box = UiBox::new(lx, ly, lx + lb.width(), ly + lb.height());
                    tx = c.label_box.r + self.expanded_space;
                }

                let avail = (c.all.r - tx).max(0.0);
                let ty = c.all.t + ((row_h - raw.text_h) * 0.5).round();
                if raw.text_w <= avail + 0.01 {
                    c.text_box = UiBox::new(tx, ty, tx + raw.text_w, ty + raw.text_h);
                    if !c.comment.is_empty() && c.text_box.r + self.expanded_space < c.all.r {
                        let comm_left = c.text_box.r + self.expanded_space;
                        let comm_avail = (c.all.r - comm_left).max(0.0);
                        let cy = c.all.t + ((row_h - raw.comment_h) * 0.5).round();
                        c.comment_box = UiBox::new(
                            comm_left,
                            cy,
                            (comm_left + raw.comment_w).min(c.all.r),
                            cy + raw.comment_h,
                        );
                        if raw.comment_w > comm_avail + 0.01 {
                            c.ellipsize_comment = true;
                        }
                    } else {
                        c.comment_box = UiBox::default();
                    }
                } else {
                    c.text_box = UiBox::new(tx, ty, tx + avail, ty + raw.text_h);
                    c.comment_box = UiBox::default();
                    c.ellipsize_text = true;
                }
            }
        }
    }

    pub fn highlight_box(&self, index: usize) -> UiBox {
        let Some(c) = self.cells.get(index) else {
            return UiBox::default();
        };
        if !self.expanded || self.vertical {
            return c.all;
        }
        let mut right = c.all.r;
        if !c.comment_box.is_empty() {
            right = c.comment_box.r;
        } else if !c.text_box.is_empty() {
            right = c.text_box.r;
        } else if !c.label_box.is_empty() {
            right = c.label_box.r;
        }
        right = right.clamp(c.all.l, c.all.r);
        UiBox::new(c.all.l, c.all.t, right, c.all.b)
    }

    pub fn expanded_metrics(&self) -> ExpandedGridMetrics {
        ExpandedGridMetrics {
            visible_count: self.cells.len() as i32,
            grid_cols: self.grid_cols,
            rows: self.rows.clone(),
            cell_center_x: self
                .cells
                .iter()
                .map(|c| (c.all.l + c.all.r) * 0.5)
                .collect(),
        }
    }

    pub fn hit(&self, x: f32, y: f32) -> i32 {
        if !self.expand_box.is_empty() && self.expand_box.contains(x, y) {
            return Self::HIT_EXPAND;
        }
        if self.has_prev && self.prev_box.contains(x, y) {
            return Self::HIT_PREV;
        }
        if self.has_next && self.next_box.contains(x, y) {
            return Self::HIT_NEXT;
        }
        for (i, c) in self.cells.iter().enumerate() {
            if c.all.contains(x, y) {
                return i as i32;
            }
        }
        Self::HIT_NONE
    }
}

pub fn page_word(segments: &[String], highlight: i32, pinyin: bool) -> String {
    let mut key = String::new();
    for (i, seg) in segments.iter().enumerate() {
        if pinyin {
            for c in seg.chars() {
                if c != ' ' {
                    key.push(c);
                }
            }
        } else {
            if (i as i32) == highlight {
                key.push('\x01');
            } else {
                key.push_str(seg);
            }
            key.push('\x02');
        }
    }
    key
}

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq)]
pub struct Palette {
    pub text: u32,
    pub back: u32,
    pub border: u32,
    pub shadow: u32,
    pub has_shadow: bool,
    pub hilite_text: u32,
    pub hilite_back: u32,
    pub cand_text: u32,
    pub comment: u32,
    pub cand_hilite_text: u32,
    pub cand_hilite_back: u32,
    pub faint: u32,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct KdeColors {
    pub dark: bool,
    pub window_back: u32,
    pub window_text: u32,
    pub selection_back: u32,
    pub selection_text: u32,
    pub decoration_focus: u32,
    pub inactive_text: u32,
    pub has_window_back: bool,
    pub has_window_text: bool,
    pub has_selection_back: bool,
    pub has_selection_text: bool,
    pub has_decoration_focus: bool,
    pub has_inactive_text: bool,
}

pub fn breeze_light_colors() -> KdeColors {
    KdeColors {
        dark: false,
        window_back: 0xeff0f1,
        window_text: 0x232629,
        selection_back: 0x3daee9,
        selection_text: 0xfcfcfc,
        decoration_focus: 0x3daee9,
        inactive_text: 0x7f8c8d,
        has_window_back: false,
        has_window_text: false,
        has_selection_back: false,
        has_selection_text: false,
        has_decoration_focus: false,
        has_inactive_text: false,
    }
}

pub fn breeze_dark_colors() -> KdeColors {
    KdeColors {
        dark: true,
        window_back: 0x2a2e32,
        window_text: 0xfcfcfc,
        selection_back: 0x3daee9,
        selection_text: 0xfcfcfc,
        decoration_focus: 0x3daee9,
        inactive_text: 0xa1a9b1,
        has_window_back: false,
        has_window_text: false,
        has_selection_back: false,
        has_selection_text: false,
        has_decoration_focus: false,
        has_inactive_text: false,
    }
}

fn parse_rgb_triplet(s: &str) -> Option<u32> {
    let mut parts = s.split(',');
    let mut rgb = [0u32; 3];
    for slot in &mut rgb {
        let p = parts.next()?.trim();
        let v = p.parse::<i32>().ok()?;
        if !(0..=255).contains(&v) {
            return None;
        }
        *slot = v as u32;
    }
    if parts.next().is_some() {
        return None;
    }
    Some((rgb[0] << 16) | (rgb[1] << 8) | rgb[2])
}

pub fn parse_kde_globals(ini: &str, fallback_dark: bool) -> KdeColors {
    let mut c = if fallback_dark {
        breeze_dark_colors()
    } else {
        breeze_light_colors()
    };
    let mut section = String::new();
    for raw_line in ini.lines() {
        let line = raw_line.trim_end_matches('\r').trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.len() > 1 && line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].to_string();
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        match section.as_str() {
            "Colors:Window" => match key {
                "BackgroundNormal" => {
                    if let Some(rgb) = parse_rgb_triplet(val) {
                        c.window_back = rgb;
                        c.has_window_back = true;
                    }
                }
                "ForegroundNormal" => {
                    if let Some(rgb) = parse_rgb_triplet(val) {
                        c.window_text = rgb;
                        c.has_window_text = true;
                    }
                }
                "ForegroundInactive" => {
                    if let Some(rgb) = parse_rgb_triplet(val) {
                        c.inactive_text = rgb;
                        c.has_inactive_text = true;
                    }
                }
                _ => {}
            },
            "Colors:Selection" => match key {
                "BackgroundNormal" => {
                    if let Some(rgb) = parse_rgb_triplet(val) {
                        c.selection_back = rgb;
                        c.has_selection_back = true;
                    }
                }
                "ForegroundNormal" => {
                    if let Some(rgb) = parse_rgb_triplet(val) {
                        c.selection_text = rgb;
                        c.has_selection_text = true;
                    }
                }
                _ => {}
            },
            "Colors:View" => match key {
                "DecorationFocus" => {
                    if let Some(rgb) = parse_rgb_triplet(val) {
                        c.decoration_focus = rgb;
                        c.has_decoration_focus = true;
                    }
                }
                "ForegroundInactive" if !c.has_inactive_text => {
                    if let Some(rgb) = parse_rgb_triplet(val) {
                        c.inactive_text = rgb;
                        c.has_inactive_text = true;
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }

    if c.has_window_back {
        c.dark = luminance(c.window_back) < 0.2;
    }
    if !c.has_window_text {
        c.window_text = if c.dark { 0xfcfcfc } else { 0x232629 };
    }
    if !c.has_inactive_text {
        c.inactive_text = mix_color(c.window_text, c.window_back, 0.65);
    }
    c
}

pub fn mix_color(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let mut out = 0u32;
    for shift in [16, 8, 0] {
        let ca = ((a >> shift) & 0xff) as f32;
        let cb = ((b >> shift) & 0xff) as f32;
        out |= ((ca * t + cb * (1.0 - t)).round() as u32) << shift;
    }
    out
}

pub fn luminance(c: u32) -> f64 {
    let mut l = 0.0;
    for (shift, weight) in [(16, 0.2126), (8, 0.7152), (0, 0.0722)] {
        let v = (((c >> shift) & 0xff) as f64) / 255.0;
        l += weight
            * if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            };
    }
    l
}

pub fn contrast(a: u32, b: u32) -> f64 {
    let la = luminance(a);
    let lb = luminance(b);
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

pub fn picnic_palette() -> Palette {
    let text = 0x4a2f22;
    let back = 0xfff7e8;
    Palette {
        text,
        back,
        border: 0x5b331c,
        shadow: 0xe7c9a4,
        has_shadow: true,
        hilite_text: 0x4a2f22,
        hilite_back: 0xfde0e6,
        cand_text: 0x4a2f22,
        comment: 0x73533f,
        cand_hilite_text: 0xffffff,
        cand_hilite_back: 0xc2506a,
        faint: mix_color(text, back, 0.25),
    }
}

pub fn kde_system_palette(colors: &KdeColors) -> Palette {
    let cand_hilite_back = if colors.has_selection_back {
        colors.selection_back
    } else {
        colors.decoration_focus
    };
    let cand_hilite_text =
        if colors.has_selection_text && contrast(colors.selection_text, cand_hilite_back) >= 4.5 {
            colors.selection_text
        } else if contrast(0xffffff, cand_hilite_back) >= contrast(0x000000, cand_hilite_back) {
            0xffffff
        } else {
            0x000000
        };
    Palette {
        back: colors.window_back,
        text: colors.window_text,
        border: mix_color(
            colors.window_text,
            colors.window_back,
            if colors.dark { 0.24 } else { 0.20 },
        ),
        shadow: 0,
        has_shadow: false,
        hilite_text: colors.window_text,
        hilite_back: mix_color(
            colors.selection_back,
            colors.window_back,
            if colors.dark { 0.28 } else { 0.18 },
        ),
        cand_text: colors.window_text,
        comment: if colors.has_inactive_text {
            colors.inactive_text
        } else {
            mix_color(colors.window_text, colors.window_back, 0.65)
        },
        cand_hilite_text,
        cand_hilite_back,
        faint: mix_color(colors.window_text, colors.window_back, 0.45),
    }
}
