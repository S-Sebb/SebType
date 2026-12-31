//! Portable Windows candidate window layout math: viewport-proportional scaling,
//! page arrows, wrapping, expanded multi-row grid, and system/Picnic themes.

use sebtype_core::{pack_expanded_grid, EXPANDED_MAX_COLS};

/// Windows default candidate font size in points (matches Windows 11 native IME proportions; #871).
pub const DEFAULT_FONT_SIZE: i32 = 12;
/// Legibility floor when compacting for low-resolution screens (9 pt = 12 DIP, matching Windows 11 UI font).
pub const MIN_LEGIBLE_FONT_PT: f32 = 9.0;

// Compact Windows layout metrics, in pixels at 100 % (shared by candidate_window.rs and tests; #871).
const LEARNED_DOT_SIZE: f32 = 4.0;
pub const LAYOUT_MARGIN: f32 = 9.0;
pub const LAYOUT_SPACING: f32 = 6.0;
pub const LAYOUT_CANDIDATE_SPACING: f32 = 7.0;
pub const LAYOUT_VERT_CANDIDATE_SPACING: f32 = 4.0;
pub const LAYOUT_HILITE_SPACING: f32 = 3.0;
pub const LAYOUT_HILITE_PADDING: f32 = 2.0;
pub const LAYOUT_MIN_WIDTH: f32 = 120.0;
pub const LAYOUT_EXPANDED_COL_SPACING: f32 = 8.0;
pub const LAYOUT_EXPANDED_ROW_SPACING: f32 = 5.0;
pub const LAYOUT_EXPANDED_RIGHT_INSET: f32 = 4.0;

// The pig: its picture's aspect ratio (158x160), height ratio relative to a row + margin, minimum
// recognizable height/inset for single-row PinyinRow=0 cards, and gap to text (#162, #871).
const K_PIG_WIDTH: f32 = 158.0;
const K_PIG_HEIGHT: f32 = 160.0;
const K_PIG_HEIGHT_RATIO: f32 = 1.35;
const K_PIG_GAP: f32 = 8.0;
const K_PIG_SINGLE_ROW_MIN_HEIGHT: f32 = 28.0;
const K_PIG_SINGLE_ROW_MIN_INSET: f32 = 4.0;
// The page arrows and expand/collapse toggle chevron (#276, #849).
const K_ARROW_WIDTH: f32 = 0.8;
const K_ARROW_GAP: f32 = 4.0;
const K_EXPAND_WIDTH: f32 = 0.95;
const K_EXPAND_GAP: f32 = 4.0;

/// Vertical/horizontal inflation (in physical pixels) applied to preedit and candidate highlight pills.
#[inline]
pub fn hilite_padding(layout_scale: f32) -> f32 {
    (LAYOUT_HILITE_PADDING * layout_scale).round().max(1.0)
}

/// Integer pixel rectangle (platform-neutral mirror of Win32 `RECT` for testable scale math).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RectI {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl RectI {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub const fn is_zero(&self) -> bool {
        self.left == 0 && self.top == 0 && self.right == 0 && self.bottom == 0
    }
}

/// Resolved per-monitor DPI and viewport-proportional scaling for `CandidateWindow` (#871).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResolvedScale {
    pub dpi_scale: f32,
    pub compact_scale: f32,
    pub layout_scale: f32,
    pub effective_pt: f32,
    pub font_px: f32,
}

/// Smooth viewport-proportional compact factor in `[0.75, 1.0]` from logical work-area DIPs
/// (`work_px / dpi_scale`). Returns `1.0` on spacious monitors (`>= 1080 x 1220` logical DIP:
/// 1440p@100%, 4K@150%, portrait 1080x1920@100%), gently compacts 1080p@100% (`~0.92x`), and
/// smoothly scales down on compact / low-res screens (1366x768@100%, 1280x720@100%, 1920x1080@150%).
pub fn viewport_compact_scale(logical_work_width: f32, logical_work_height: f32) -> f32 {
    if logical_work_width.is_nan()
        || logical_work_width <= 0.0
        || logical_work_height.is_nan()
        || logical_work_height <= 0.0
    {
        return 1.0;
    }
    const MIN_H: f32 = 640.0;
    const FULL_H: f32 = 1220.0;
    const FLOOR_H: f32 = 0.75;
    const MIN_W: f32 = 800.0;
    const FULL_W: f32 = 1080.0;
    const FLOOR_W: f32 = 0.80;
    let th = ((logical_work_height - MIN_H) / (FULL_H - MIN_H)).clamp(0.0, 1.0);
    let tw = ((logical_work_width - MIN_W) / (FULL_W - MIN_W)).clamp(0.0, 1.0);
    (FLOOR_H + (1.0 - FLOOR_H) * th).min(FLOOR_W + (1.0 - FLOOR_W) * tw)
}

/// Effective font size in points after viewport compaction, respecting a legible floor
/// (`>= MIN_LEGIBLE_FONT_PT`) unless the user explicitly configured a smaller size.
pub fn effective_font_pt(configured_font_pt: i32, compact_scale: f32) -> f32 {
    let base = configured_font_pt.clamp(8, 72) as f32;
    let scaled = base * compact_scale.clamp(0.5, 1.0);
    base.min(MIN_LEGIBLE_FONT_PT).max(scaled)
}

/// Computes effective layout scale and DirectWrite font size in physical pixels for a monitor's
/// DPI and work area. Guards invalid/zero DPI (`< 72 -> 96`) and empty work areas.
pub fn resolve_candidate_scale(configured_font_pt: i32, dpi: u32, work: RectI) -> ResolvedScale {
    let safe_dpi = if dpi >= 72 { dpi } else { 96 };
    let dpi_scale = safe_dpi as f32 / 96.0;
    let work_w = (work.right - work.left) as f32;
    let work_h = (work.bottom - work.top) as f32;
    let compact_scale = if work_w > 0.0 && work_h > 0.0 {
        viewport_compact_scale(work_w / dpi_scale, work_h / dpi_scale)
    } else {
        1.0
    };
    let layout_scale = dpi_scale * compact_scale;
    let effective_pt = effective_font_pt(configured_font_pt, compact_scale);
    let font_px = effective_pt * (96.0 / 72.0) * dpi_scale;
    ResolvedScale {
        dpi_scale,
        compact_scale,
        layout_scale,
        effective_pt,
        font_px,
    }
}

/// A rectangle in pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LayoutBox {
    pub l: f32,
    pub t: f32,
    pub r: f32,
    pub b: f32,
}

impl LayoutBox {
    pub const fn new(l: f32, t: f32, r: f32, b: f32) -> Self {
        Self { l, t, r, b }
    }

    pub fn is_empty(&self) -> bool {
        self.r <= self.l
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.l && x < self.r && y >= self.t && y < self.b
    }

    pub fn move_by(&mut self, x: f32, y: f32) {
        self.l += x;
        self.r += x;
        self.t += y;
        self.b += y;
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LayoutCell {
    pub label: String,
    pub text: String,
    pub comment: String,
    pub learned: bool,
    pub all: LayoutBox,
    pub label_box: LayoutBox,
    pub text_box: LayoutBox,
    pub comment_box: LayoutBox,
    pub ellipsize_text: bool,
    pub ellipsize_comment: bool,
}

impl LayoutCell {
    pub fn from_candidate(label: impl Into<String>, item: &sebtype_core::Candidate) -> Self {
        Self {
            learned: item.learned,
            ..Self::new(label, &item.text, &item.comment)
        }
    }

    fn marker_width(&self, scale: f32) -> f32 {
        if self.learned {
            (LAYOUT_HILITE_SPACING * scale).round() + (LEARNED_DOT_SIZE * scale).round()
        } else {
            0.0
        }
    }

    /// Reserve the dot immediately after the word, inside the selection pill.
    pub fn marker_box(&self, scale: f32) -> LayoutBox {
        let right = self.text_box.r + self.marker_width(scale);
        let size = (LEARNED_DOT_SIZE * scale).round();
        if !self.learned || self.text_box.is_empty() || right > self.all.r + 0.01 {
            return LayoutBox::default();
        }
        if self.all.b - self.text_box.t < size {
            return LayoutBox::default();
        }
        // Raise by one diameter so the marker reads as a superscript, not punctuation.
        let centered = ((self.text_box.t + self.text_box.b - size) * 0.5).round();
        let top = (centered - size).clamp(self.text_box.t, self.all.b - size);
        LayoutBox::new(right - size, top, right, top + size)
    }

    pub fn new(
        label: impl Into<String>,
        text: impl Into<String>,
        comment: impl Into<String>,
    ) -> Self {
        Self {
            label: label.into(),
            text: text.into(),
            comment: comment.into(),
            ..Self::default()
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LayoutRow {
    pub start: i32,
    pub end: i32,
}

#[derive(Clone, Copy, Debug, Default)]
struct ExpandedCellRaw {
    text_w: f32,
    text_h: f32,
    comment_w: f32,
    comment_h: f32,
}

/// What a click at `(x, y)` hits: candidate index on page (`>= 0`), `HIT_PREV`, `HIT_NEXT`,
/// `HIT_EXPAND`, or `HIT_NONE`.
pub const HIT_NONE: i32 = -1;
pub const HIT_PREV: i32 = -2;
pub const HIT_NEXT: i32 = -3;
pub const HIT_EXPAND: i32 = -4;

#[derive(Clone, Debug)]
pub struct CandidateLayout {
    // What to lay out.
    pub vertical: bool,
    pub picnic: bool,
    pub expanded: bool,
    /// When `expanded && !vertical && max_rows > 0`, packs at most `max_rows` rows.
    pub max_rows: i32,
    /// When `> 0` in expanded mode, preserves column count across backward page history (#864).
    pub forced_cols: i32,
    /// Highlighted cell index (used in expanded mode to label the active row 1..9).
    pub cursor: i32,
    pub scale: f32,
    /// Uncompressed monitor DPI scale (`dpi / 96.0`) used for minimum post-rounding pill and
    /// divider clearances so visual gaps stay `>= 3 DIP` / `>= 2 DIP` at every DPI (#871).
    pub dpi_scale: f32,
    /// The pinyin row's segments.
    pub preedit: Vec<String>,
    pub aux: String,
    pub cells: Vec<LayoutCell>,
    /// The page arrows show when either is true.
    pub has_prev: bool,
    pub has_next: bool,
    /// The width this word's pages had so far: the box keeps it and only grows taller (`0`: first page).
    pub keep_width: f32,
    /// The monitor's work-area bounds: horizontal candidates wrap within `max_width`; expanded grids
    /// cap rows to stay within `max_height` on tiny screens / large accessibility fonts (#871).
    pub max_width: f32,
    pub max_height: f32,

    // Where it went.
    pub width: f32,
    pub height: f32,
    pub preedit_boxes: Vec<LayoutBox>,
    pub aux_box: LayoutBox,
    pub pig_box: LayoutBox,
    pub prev_box: LayoutBox,
    pub next_box: LayoutBox,
    pub expand_box: LayoutBox,
    pub divider_box: LayoutBox,
    pub rows: Vec<LayoutRow>,
    pub grid_cols: i32,
    pub active_row: i32,
    pub visible_count: usize,

    digit_label_w: f32,
    expanded_space: f32,
    expanded_raw: Vec<ExpandedCellRaw>,
}

impl Default for CandidateLayout {
    fn default() -> Self {
        Self {
            vertical: false,
            picnic: false,
            expanded: false,
            max_rows: 0,
            forced_cols: 0,
            cursor: -1,
            scale: 1.0,
            dpi_scale: 1.0,
            preedit: Vec::new(),
            aux: String::new(),
            cells: Vec::new(),
            has_prev: false,
            has_next: false,
            keep_width: 0.0,
            max_width: f32::INFINITY,
            max_height: f32::INFINITY,
            width: 0.0,
            height: 0.0,
            preedit_boxes: Vec::new(),
            aux_box: LayoutBox::default(),
            pig_box: LayoutBox::default(),
            prev_box: LayoutBox::default(),
            next_box: LayoutBox::default(),
            expand_box: LayoutBox::default(),
            divider_box: LayoutBox::default(),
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
    pub fn run<F>(&mut self, mut measure: F)
    where
        F: FnMut(&str, f32, f32) -> LayoutBox,
    {
        let s = self.scale;
        let dpi_s = if self.dpi_scale > 0.0 {
            self.dpi_scale
        } else {
            s
        };
        let margin = (LAYOUT_MARGIN * s).round();
        let spacing = (LAYOUT_SPACING * s).round();
        let pad = hilite_padding(s);
        // Vertical gap from pinyin/aux row to candidate row: guarantees >= 3.0 DIP clear gap
        // between inflated pinyin and selected-candidate highlight pills at every DPI (#871).
        let header_row_gap = spacing.max(2.0 * pad + (3.0 * dpi_s).ceil());
        let cand_spacing = ((if self.vertical {
            LAYOUT_VERT_CANDIDATE_SPACING
        } else {
            LAYOUT_CANDIDATE_SPACING
        }) * s)
            .round();
        let expanded_col_gap = (LAYOUT_EXPANDED_COL_SPACING * s).round();
        let expanded_row_gap = (LAYOUT_EXPANDED_ROW_SPACING * s).round();
        let expanded_right_inset = (LAYOUT_EXPANDED_RIGHT_INSET * s).round();
        let space = (LAYOUT_HILITE_SPACING * s).round();
        let min_width = (LAYOUT_MIN_WIDTH * s).round();
        let expanded_grid = self.expanded && !self.vertical;
        let initial_has_next = self.has_next;
        let show_expand = !self.vertical
            && !self.cells.is_empty()
            && (self.expanded || self.has_prev || initial_has_next);
        let initial_arrows = self.has_prev || initial_has_next;

        let line = measure("‹›", 0.0, 0.0);
        let line_h = (line.b - line.t).max(1.0);
        let arrow_w = (line_h * K_ARROW_WIDTH).round();
        let arrow_gap = (K_ARROW_GAP * s).round();
        let arrows_w = 2.0 * arrow_w + arrow_gap;
        let expand_w = (line_h * K_EXPAND_WIDTH).round();
        let expand_gap = (K_EXPAND_GAP * s).round();

        let mut digit_h = 0.0f32;
        self.digit_label_w = 0.0;
        let mut em_width = line_h;
        if expanded_grid {
            for d in 1..=EXPANDED_MAX_COLS {
                let lbl = format!("{d}.");
                let db = measure(&lbl, 0.0, 0.0);
                self.digit_label_w = self.digit_label_w.max(db.r - db.l);
                digit_h = digit_h.max(db.b - db.t);
            }
            let em_box = measure("测", 0.0, 0.0);
            if em_box.r - em_box.l > 0.0 {
                em_width = em_box.r - em_box.l;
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
                c.label_box = LayoutBox::default();
                c.text_box = LayoutBox::default();
                c.comment_box = LayoutBox::default();
                c.ellipsize_text = false;
                c.ellipsize_comment = false;
                let tb = measure(&c.text, 0.0, 0.0);
                let cb = if c.comment.is_empty() {
                    LayoutBox::default()
                } else {
                    measure(&c.comment, 0.0, 0.0)
                };
                let tw = tb.r - tb.l;
                let th = tb.b - tb.t;
                let cw = if cb.is_empty() { 0.0 } else { cb.r - cb.l };
                let ch = if cb.is_empty() { 0.0 } else { cb.b - cb.t };
                self.expanded_raw.push(ExpandedCellRaw {
                    text_w: tw,
                    text_h: th,
                    comment_w: cw,
                    comment_h: ch,
                });
                expanded_item_widths.push(
                    tw + c.marker_width(s)
                        + if c.comment.is_empty() {
                            0.0
                        } else {
                            space + cw
                        },
                );
                expanded_item_heights.push(digit_h.max(th).max(ch));
            }
        }

        // The pig's room at the left, from the first candidate row's height and the window's (which
        // the wrapping can change: a first pass finds the room, a second lays out beside it).
        let mut shift = 0.0f32;
        let mut pig_w = 0.0f32;
        let mut pig_h = 0.0f32;
        let mut effective_has_next = initial_has_next;

        for pass in 0..2 {
            // Each cell's parts side by side from 0, 0; the across layout moves them into place.
            if !expanded_grid {
                for c in &mut self.cells {
                    let mut x = 0.0f32;
                    c.ellipsize_text = false;
                    c.ellipsize_comment = false;
                    c.label_box = measure(&c.label, x, 0.0);
                    if !c.label.is_empty() || !self.vertical {
                        x = c.label_box.r + space;
                    }
                    c.text_box = measure(&c.text, x, 0.0);
                    let word_right = c.text_box.r + c.marker_width(s);
                    c.comment_box = LayoutBox::default();
                    if !c.comment.is_empty() && !self.vertical {
                        c.comment_box = measure(&c.comment, word_right + space, 0.0);
                    }
                    c.all = LayoutBox::new(
                        0.0,
                        0.0,
                        if c.comment_box.is_empty() {
                            word_right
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
            let mut right = 0.0f32; // widest row's end, without the pig

            // Clear outputs (a popup with no cells ends early and must not keep the last page's, #348).
            self.preedit_boxes.clear();
            self.prev_box = LayoutBox::default();
            self.next_box = LayoutBox::default();
            self.expand_box = LayoutBox::default();
            self.divider_box = LayoutBox::default();
            self.pig_box = LayoutBox::default();
            self.rows.clear();
            self.grid_cols = 0;
            self.active_row = -1;
            self.visible_count = 0;

            let mut top_h = 0.0f32;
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
            self.aux_box = LayoutBox::default();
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
            let mut header_bottom = y;
            if !self.preedit.is_empty() || !self.aux.is_empty() {
                header_bottom = if self.aux.is_empty() {
                    y + top_h
                } else {
                    self.aux_box.b
                };
                y = header_bottom + header_row_gap;
            } else if header_controls && !self.cells.is_empty() {
                top_h = line_h;
                right = right.max(margin + header_controls_w);
                header_bottom = y + top_h;
                y = header_bottom + header_row_gap;
            }

            if self.cells.is_empty() {
                self.width = (right + margin).max(self.keep_width - shift);
                self.height = header_bottom + margin;
                break;
            }

            let mut divider_y = 0.0f32;
            if expanded_grid && has_header {
                // Keep >= 2.0 DIP clear gap above and below the 1 px divider from inflated pills (#871).
                let div_gap = (2.0 * dpi_s).ceil().max(2.0);
                divider_y = (header_bottom + spacing * 0.5)
                    .round()
                    .max(header_bottom + pad + div_gap);
                y = y.max(divider_y + 1.0 + div_gap + pad);
            }

            if expanded_grid {
                if self.keep_width > 0.0 {
                    self.width = (self.keep_width - shift)
                        .max(min_width)
                        .min(self.max_width - shift);
                } else {
                    let mut inner = 0.0f32;
                    let sample = expanded_item_widths.len().min(6);
                    for (i, &iw) in expanded_item_widths.iter().take(sample).enumerate() {
                        inner += (if i > 0 { expanded_col_gap } else { 0.0 }) + digit_slot + iw;
                    }
                    self.width = (margin + inner + margin)
                        .max(right + margin)
                        .max(min_width)
                        .min(self.max_width - shift);
                }
                let content_w = (self.width - 2.0 * margin - expanded_right_inset).max(1.0);
                let mut effective_max_rows = self.max_rows;
                if self.max_height.is_finite() {
                    let mut est_row_h = line_h.max(digit_h);
                    for &ih in &expanded_item_heights {
                        est_row_h = est_row_h.max(ih);
                    }
                    let avail_h = self.max_height - y - margin;
                    let fit_rows = (((avail_h + expanded_row_gap) / (est_row_h + expanded_row_gap)
                        + 1e-4)
                        .floor() as i32)
                        .max(1);
                    effective_max_rows = if effective_max_rows > 0 {
                        effective_max_rows.min(fit_rows)
                    } else {
                        fit_rows
                    };
                }
                let grid = pack_expanded_grid(
                    &expanded_item_widths,
                    content_w,
                    digit_slot,
                    em_width,
                    expanded_col_gap,
                    effective_max_rows,
                    self.forced_cols,
                );
                self.grid_cols = grid.cols;
                self.rows.reserve(grid.rows.len());
                for r in &grid.rows {
                    self.rows.push(LayoutRow {
                        start: r.start,
                        end: r.end,
                    });
                }
                self.visible_count = grid.cells.len();

                for (r_idx, row) in grid.rows.iter().enumerate() {
                    if r_idx > 0 {
                        y += expanded_row_gap;
                    }
                    let mut row_h = digit_h;
                    for i in row.start..row.end {
                        row_h = row_h.max(expanded_item_heights[i as usize]);
                    }
                    for i in row.start..row.end {
                        let gc = grid.cells[i as usize];
                        self.cells[i as usize].all =
                            LayoutBox::new(margin + gc.left, y, margin + gc.right, y + row_h);
                    }
                    y += row_h;
                }
            } else {
                let mut inner = 0.0f32;
                let mut widest = 0.0f32;
                for (i, c) in self.cells.iter().enumerate() {
                    let w = c.all.r;
                    widest = widest.max(w);
                    inner = if self.vertical {
                        0.0
                    } else {
                        inner + (if i > 0 { cand_spacing } else { 0.0 }) + w
                    };
                }
                let mut comment_left = 0.0f32;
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
                // Horizontal wrapping needs room for one whole cell. Vertical rows
                // can trim their contents, including when Picnic reserves its inset.
                let fit = if self.vertical {
                    (2.0 * margin + inner).min(self.max_width - shift)
                } else {
                    2.0 * margin + widest
                };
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
                    for (i, c) in self.cells.iter_mut().enumerate() {
                        if i > 0 {
                            y += cand_spacing;
                        }
                        c.label_box.move_by(margin, y);
                        c.text_box.move_by(margin, y);
                        c.all = LayoutBox::new(margin, y, self.width - margin, y + c.all.b);
                        let text_limit = (c.all.r - c.marker_width(s)).max(c.text_box.l);
                        if c.text_box.r > text_limit {
                            c.text_box.r = text_limit;
                            c.ellipsize_text = true;
                        }
                        if !c.comment.is_empty() {
                            c.comment_box =
                                measure(&c.comment, comment_left.min(c.all.r), c.text_box.t);
                            if c.comment_box.r > c.all.r {
                                c.comment_box.r = c.all.r;
                                c.ellipsize_comment = true;
                            }
                        }
                        y = c.all.b;
                    }
                } else {
                    // Left to right, wrapping before a candidate that would end past the margin.
                    let mut x = margin;
                    let mut h = 0.0f32;
                    let mut row_start = 0usize;
                    let cell_count = self.cells.len();
                    for i in 0..cell_count {
                        let cw = self.cells[i].all.r;
                        let ch = self.cells[i].all.b;
                        if i > 0 && x + cand_spacing + cw > self.width - margin {
                            for cell in &mut self.cells[row_start..i] {
                                cell.all.b = cell.all.t + h;
                            }
                            self.rows.push(LayoutRow {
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
                        self.cells[i].label_box.move_by(x, y);
                        self.cells[i].text_box.move_by(x, y);
                        self.cells[i].comment_box.move_by(x, y);
                        self.cells[i].all = LayoutBox::new(x, y, x + cw, y);
                        x += cw;
                        h = h.max(ch);
                    }
                    for cell in &mut self.cells[row_start..cell_count] {
                        cell.all.b = cell.all.t + h;
                    }
                    self.rows.push(LayoutRow {
                        start: row_start as i32,
                        end: cell_count as i32,
                    });
                    y += h;
                }
                self.visible_count = self.cells.len();
            }

            if expanded_grid && divider_y > 0.0 {
                self.divider_box =
                    LayoutBox::new(margin, divider_y, self.width - margin, divider_y + 1.0);
            }

            self.height = y + margin;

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

            // The controls: right on the top row, as tall as a text row and centred on it.
            if effective_controls {
                let t = arrow_top + ((top_h - line_h) / 2.0).round();
                let mut rx = self.width - margin;
                if show_expand {
                    self.expand_box = LayoutBox::new(rx - expand_w, t, rx, t + line_h);
                    rx = self.expand_box.l - if effective_arrows { expand_gap } else { 0.0 };
                }
                if effective_arrows {
                    self.next_box = LayoutBox::new(rx - arrow_w, t, rx, t + line_h);
                    self.prev_box = self.next_box;
                    self.prev_box.move_by(-(arrows_w - arrow_w), 0.0);
                }
            }
            // Clamp aux to the available width before the controls (or card margin) so long romaji never overlaps them.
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
            // The pig, left of the rows: compactly proportioned to the first candidate row and
            // strictly inside the card's vertical margins (with a relaxed border-safe inset on
            // single-row PinyinRow=0 cards so the pig stays clearly recognizable; #162, #871).
            let inner_h = (self.height - 2.0 * margin).max(1.0);
            let single_row_min_pig = (K_PIG_SINGLE_ROW_MIN_HEIGHT * s).round();
            let pig_inset = if inner_h >= single_row_min_pig {
                margin
            } else {
                margin.min((K_PIG_SINGLE_ROW_MIN_INSET * s).round().max(2.0))
            };
            if pass == 0 {
                let row_h = self.cells[0].all.b - self.cells[0].all.t;
                let max_pig_h = if inner_h >= single_row_min_pig {
                    inner_h
                } else {
                    inner_h.max(
                        (self.height - 2.0 * pig_inset)
                            .max(1.0)
                            .min(single_row_min_pig),
                    )
                };
                pig_h = ((row_h + margin) * K_PIG_HEIGHT_RATIO)
                    .min(max_pig_h)
                    .floor();
                pig_w = (pig_h * K_PIG_WIDTH / K_PIG_HEIGHT).floor();
                shift = pig_w + (K_PIG_GAP * s).round();
                continue;
            }
            let mut pig_top =
                if self.preedit.is_empty() && self.aux.is_empty() && !effective_controls {
                    pig_inset
                } else {
                    margin
                };
            if !self.vertical && !expanded_grid {
                // Vertically center the pig in compact horizontal bars so top/bottom margins look balanced (#871).
                pig_top = pig_inset.max(((self.height - pig_h) * 0.5).round());
            }
            pig_top = pig_top.min(pig_inset.max(self.height - pig_inset - pig_h));
            self.pig_box = LayoutBox::new(margin, pig_top, margin + pig_w, pig_top + pig_h);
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
                for b in [
                    &mut c.all,
                    &mut c.label_box,
                    &mut c.text_box,
                    &mut c.comment_box,
                ] {
                    if !b.is_empty() {
                        b.move_by(shift, 0.0);
                    }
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
            self.update_active_row(self.cursor, measure);
        }
    }

    /// Updates active-row 1..9 labels in-place without changing cell coordinates or row breaks.
    pub fn update_active_row<F>(&mut self, new_cursor: i32, mut measure: F)
    where
        F: FnMut(&str, f32, f32) -> LayoutBox,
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
            let is_active = r as i32 == self.active_row;
            let row = self.rows[r];
            for i in row.start..row.end {
                let idx = i as usize;
                let raw = self.expanded_raw.get(idx).copied().unwrap_or_default();
                let c = &mut self.cells[idx];
                let row_h = c.all.b - c.all.t;
                let mut tx = c.all.l;

                c.label.clear();
                c.label_box = LayoutBox::default();
                c.ellipsize_text = false;
                c.ellipsize_comment = false;

                if is_active && (i - row.start) < EXPANDED_MAX_COLS {
                    c.label = format!("{}.", (i - row.start) + 1);
                    let lb = measure(&c.label, 0.0, 0.0);
                    let lw = lb.r - lb.l;
                    let lh = lb.b - lb.t;
                    let lx = c.all.l;
                    let ly = c.all.t + ((row_h - lh) * 0.5).round();
                    c.label_box = LayoutBox::new(lx, ly, lx + lw, ly + lh);
                    tx = c.label_box.r + self.expanded_space;
                }

                let marker = c.marker_width(self.scale);
                let avail = (c.all.r - tx - marker).max(0.0);
                let ty = c.all.t + ((row_h - raw.text_h) * 0.5).round();
                if raw.text_w <= avail + 0.01 {
                    c.text_box = LayoutBox::new(tx, ty, tx + raw.text_w, ty + raw.text_h);
                    if !c.comment.is_empty()
                        && c.text_box.r + marker + self.expanded_space < c.all.r
                    {
                        let comm_left = c.text_box.r + marker + self.expanded_space;
                        let comm_avail = (c.all.r - comm_left).max(0.0);
                        let cy = c.all.t + ((row_h - raw.comment_h) * 0.5).round();
                        c.comment_box = LayoutBox::new(
                            comm_left,
                            cy,
                            (comm_left + raw.comment_w).min(c.all.r),
                            cy + raw.comment_h,
                        );
                        if raw.comment_w > comm_avail + 0.01 {
                            c.ellipsize_comment = true;
                        }
                    } else {
                        c.comment_box = LayoutBox::default();
                    }
                } else {
                    c.text_box = LayoutBox::new(tx, ty, tx + avail, ty + raw.text_h);
                    c.comment_box = LayoutBox::default();
                    c.ellipsize_text = true;
                }
            }
        }
    }

    /// Bounding box for the highlight pill of cell `index`: hugs content tightly in expanded mode (#864)
    /// while keeping `cells[index].all` as the full grid cell for column alignment and hit-testing.
    pub fn highlight_box(&self, index: usize) -> LayoutBox {
        let Some(c) = self.cells.get(index) else {
            return LayoutBox::default();
        };
        if !self.expanded || self.vertical {
            return c.all;
        }
        let right = if !c.comment_box.is_empty() {
            c.comment_box.r
        } else if !c.text_box.is_empty() {
            c.text_box.r + c.marker_width(self.scale)
        } else if !c.label_box.is_empty() {
            c.label_box.r
        } else {
            c.all.r
        };
        let right = right.clamp(c.all.l, c.all.r);
        LayoutBox::new(c.all.l, c.all.t, right, c.all.b)
    }

    pub fn hit(&self, x: f32, y: f32) -> i32 {
        if !self.expand_box.is_empty() && self.expand_box.contains(x, y) {
            return HIT_EXPAND;
        }
        if self.has_prev && self.prev_box.contains(x, y) {
            return HIT_PREV;
        }
        if self.has_next && self.next_box.contains(x, y) {
            return HIT_NEXT;
        }
        for (i, c) in self.cells.iter().enumerate() {
            if c.all.contains(x, y) {
                return i as i32;
            }
        }
        HIT_NONE
    }
}

/// What stays the same over a word's pages, so they keep its width.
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
            if i as i32 == highlight {
                key.push('\x01');
            } else {
                key.push_str(seg);
            }
            key.push('\x02');
        }
    }
    key
}

/// The window's colours (`0xRRGGBB`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Palette {
    pub text: u32,
    pub back: u32,
    pub border: u32,
    pub hilite_text: u32,
    pub hilite_back: u32,
    pub cand_text: u32,
    pub comment: u32,
    pub learned: u32,
    pub cand_hilite_text: u32,
    pub cand_hilite_back: u32,
    pub faint: u32,
}

/// What Windows' colour settings are, as the window read them (#279).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SystemColors {
    pub high_contrast: bool,
    pub dark: bool,
    pub accent_light2: u32,
    pub accent_dark1: u32,
    pub window: u32,
    pub window_text: u32,
    pub highlight: u32,
    pub highlight_text: u32,
    pub gray_text: u32,
}

fn mix(a: u32, b: u32, t: f32) -> u32 {
    let mut out = 0u32;
    for shift in [16u32, 8, 0] {
        let ca = ((a >> shift) & 0xff) as f32;
        let cb = ((b >> shift) & 0xff) as f32;
        let v = (ca * t + cb * (1.0 - t)).round() as u32;
        out |= (v & 0xff) << shift;
    }
    out
}

fn luminance(c: u32) -> f64 {
    let mut l = 0.0f64;
    for (shift, weight) in [(16u32, 0.2126), (8, 0.7152), (0, 0.0722)] {
        let v = ((c >> shift) & 0xff) as f64 / 255.0;
        let lin = if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        };
        l += weight * lin;
    }
    l
}

/// WCAG's contrast ratio of two colours, 1 to 21.
pub fn contrast(a: u32, b: u32) -> f64 {
    let la = luminance(a);
    let lb = luminance(b);
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// The Picnic candidate window palette aligned with SebChat `v0.10.2` / `sebtype-ui/src/theme.rs`
/// (`INK`, `SURFACE`, `OUTLINE`, `PINK`, `MUTED`, `WHITE`, `KEY`); its faint arrow is its text at
/// a quarter opacity over the surface.
pub fn picnic_palette() -> Palette {
    let mut p = Palette {
        text: 0x4a2f22,        // theme::palette::INK
        back: 0xfff7e8,        // theme::palette::SURFACE
        border: 0x5b331c,      // theme::palette::OUTLINE
        hilite_text: 0x4a2f22, // theme::palette::INK
        hilite_back: 0xfde0e6, // theme::palette::PINK
        cand_text: 0x4a2f22,   // theme::palette::INK
        learned: 0xad501d,
        comment: 0x73533f,          // theme::palette::MUTED
        cand_hilite_text: 0xffffff, // theme::palette::WHITE
        cand_hilite_back: 0xc2506a, // theme::palette::KEY
        faint: 0,
    };
    p.faint = mix(p.text, p.back, 0.25);
    p
}

/// The system look: Windows' light or dark mode with its accent, or the high-contrast theme's colours.
pub fn system_palette(c: &SystemColors) -> Palette {
    if c.high_contrast {
        return Palette {
            text: c.window_text,
            back: c.window,
            border: c.window_text,
            hilite_text: c.highlight_text,
            hilite_back: c.highlight,
            cand_text: c.window_text,
            learned: c.window_text,
            comment: c.window_text,
            cand_hilite_text: c.highlight_text,
            cand_hilite_back: c.highlight,
            faint: c.gray_text,
        };
    }
    let mut p = if c.dark {
        Palette {
            text: 0xffffff,
            back: 0x2c2c2c,
            border: 0x474747,
            hilite_text: 0xffffff,
            hilite_back: 0x484848,
            cand_text: 0xffffff,
            learned: 0xffb76b,
            comment: 0xc8c8c8,
            cand_hilite_text: 0,
            cand_hilite_back: 0,
            faint: 0,
        }
    } else {
        Palette {
            text: 0x1b1b1b,
            back: 0xf3f3f3,
            border: 0xd5d5d5,
            hilite_text: 0x1b1b1b,
            hilite_back: 0xd8d8d8,
            cand_text: 0x1b1b1b,
            learned: 0xad501d,
            comment: 0x5d5d5d,
            cand_hilite_text: 0,
            cand_hilite_back: 0,
            faint: 0,
        }
    };
    p.cand_hilite_back = if c.dark {
        c.accent_light2
    } else {
        c.accent_dark1
    };
    p.cand_hilite_text =
        if contrast(0xffffff, p.cand_hilite_back) >= contrast(0x000000, p.cand_hilite_back) {
            0xffffff
        } else {
            0x000000
        };
    p.faint = mix(p.text, p.back, 0.5);
    p
}
