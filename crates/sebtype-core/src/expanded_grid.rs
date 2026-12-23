// SebType core: shared state machine for the PC expanded multi-row candidate box (#849).
// Apache-2.0, SebType.

use crate::types::{is_modifier, keysym, modifier, Key};

pub const EXPANDED_ROWS: i32 = 5;
pub const EXPANDED_MAX_COLS: i32 = 9;
pub const EXPANDED_FETCH_COUNT: i32 = 80;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExpandedRow {
    /// Inclusive local cell index on the current expanded page.
    pub start: i32,
    /// Exclusive local cell index on the current expanded page.
    pub end: i32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExpandedGridCell {
    /// 0-based row index.
    pub row: i32,
    /// 0-based starting column in `[0, cols)`.
    pub col: i32,
    /// Columns spanned in `[1, cols - col]`.
    pub span: i32,
    /// Cell left edge within `[0, content_width]`.
    pub left: f32,
    /// Cell right edge within `[0, content_width]`.
    pub right: f32,
}

impl Default for ExpandedGridCell {
    fn default() -> Self {
        Self {
            row: 0,
            col: 0,
            span: 1,
            left: 0.0,
            right: 0.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExpandedGridLayout {
    pub cols: i32,
    pub col_left: Vec<f32>,
    pub col_right: Vec<f32>,
    pub rows: Vec<ExpandedRow>,
    pub cells: Vec<ExpandedGridCell>,
}

impl Default for ExpandedGridLayout {
    fn default() -> Self {
        Self {
            cols: 1,
            col_left: Vec::new(),
            col_right: Vec::new(),
            rows: Vec::new(),
            cells: Vec::new(),
        }
    }
}

/// Packs candidates with natural content widths `item_widths` (text + optional comment, excluding
/// digit label) into a uniform base-column grid with multi-column spanning within `[0, content_width]`.
///
/// - `digit_slot`: horizontal width reserved in each cell's span budget so any row can show
///   `1.`..`9.` when active without reflowing columns or shifting cell rectangles (#864).
/// - `em_width`: width of one full-width CJK character, establishing a crisp typographic base-column floor.
/// - `col_gap`: horizontal gap between adjacent columns (integer logical/scaled pixels).
/// - `max_rows`: maximum rows per expanded page (`<= 0` means unlimited).
/// - `forced_cols`: if `> 0`, locks the column count (clamped to `[1, EXPANDED_MAX_COLS]`) so backward
///   paging through history reproduces the exact original page columns and boundary (#864).
pub fn pack_expanded_grid(
    item_widths: &[f32],
    content_width: f32,
    digit_slot: f32,
    em_width: f32,
    col_gap: f32,
    max_rows: i32,
    forced_cols: i32,
) -> ExpandedGridLayout {
    let cw = content_width.max(1.0);
    let gap = col_gap.round().max(0.0);
    let slot = digit_slot.max(0.0);
    let em = em_width.max(1.0);
    if item_widths.is_empty() {
        return ExpandedGridLayout {
            cols: 1,
            col_left: vec![0.0],
            col_right: vec![cw],
            rows: Vec::new(),
            cells: Vec::new(),
        };
    }

    // Use 1-char dense base columns only when >= 80% of the top candidates are single-character (e.g. Chinese `shi`);
    // otherwise keep at least 2 CJK characters + digit_slot per column so 2-char words never spill into awkward 2-col spans.
    let sample_n = item_widths.len().min(12);
    let single_char_count = item_widths[..sample_n]
        .iter()
        .filter(|&&w| w <= em * 1.15)
        .count();
    let mostly_single_char = single_char_count * 5 >= sample_n * 4;
    let min_col_w = slot + if mostly_single_char { em } else { 2.0 * em };
    let max_cols =
        (((cw + gap) / (min_col_w + gap) + 1e-4_f32).floor() as i32).clamp(1, EXPANDED_MAX_COLS);
    let max_fit_cols = (((cw + gap) / (1.0 + gap)).floor() as i32).clamp(1, EXPANDED_MAX_COLS);
    let min_try_cols = if forced_cols > 0 {
        forced_cols.clamp(1, max_fit_cols)
    } else {
        1
    };
    let max_try_cols = if forced_cols > 0 {
        min_try_cols
    } else {
        max_cols
    };

    let make_columns = |cols: i32| -> (Vec<f32>, Vec<f32>) {
        let mut c_left = vec![0.0f32; cols as usize];
        let mut c_right = vec![0.0f32; cols as usize];
        let total_gap = (cols - 1) as f32 * gap;
        let avail = (cw - total_gap).max(1.0);
        let base_w = (avail / cols as f32).floor();
        let rem = ((avail - base_w * cols as f32).floor() as i32).max(0);
        let mut x = 0.0f32;
        for k in 0..cols {
            c_left[k as usize] = x;
            let w = if k == cols - 1 {
                (cw - x).max(1.0)
            } else {
                base_w + if k < rem { 1.0 } else { 0.0 }
            };
            c_right[k as usize] = x + w;
            x += w + gap;
        }
        (c_left, c_right)
    };

    let simulate = |cols: i32| -> (ExpandedGridLayout, i32) {
        let (col_left, col_right) = make_columns(cols);
        let mut out = ExpandedGridLayout {
            cols,
            col_left,
            col_right,
            rows: Vec::new(),
            cells: Vec::new(),
        };
        let mut cur_row = 0i32;
        let mut cur_col = 0i32;
        let mut row_start = 0i32;
        let mut multi_span = 0i32;

        let span_at = |start_col: i32, need_w: f32, col_left: &[f32], col_right: &[f32]| -> i32 {
            let max_s = cols - start_col;
            for s in 1..=max_s {
                let cell_w = col_right[(start_col + s - 1) as usize] - col_left[start_col as usize];
                if need_w <= cell_w + 0.01 {
                    return s;
                }
            }
            max_s + 1
        };

        for (i, &w) in item_widths.iter().enumerate() {
            let need_w = slot + w.max(0.0);
            let mut span = span_at(cur_col, need_w, &out.col_left, &out.col_right);
            if cur_col > 0 && cur_col + span > cols {
                out.rows.push(ExpandedRow {
                    start: row_start,
                    end: i as i32,
                });
                cur_row += 1;
                if max_rows > 0 && cur_row >= max_rows {
                    return (out, multi_span);
                }
                cur_col = 0;
                row_start = i as i32;
                span = span_at(0, need_w, &out.col_left, &out.col_right);
            }
            if span > cols - cur_col {
                span = cols - cur_col;
            }
            if span > 1 {
                multi_span += 1;
            }

            let cell = ExpandedGridCell {
                row: cur_row,
                col: cur_col,
                span,
                left: out.col_left[cur_col as usize],
                right: out.col_right[(cur_col + span - 1) as usize],
            };
            out.cells.push(cell);
            cur_col += span;
        }
        if (out.cells.len() as i32) > row_start {
            out.rows.push(ExpandedRow {
                start: row_start,
                end: out.cells.len() as i32,
            });
        }
        (out, multi_span)
    };

    let mut best: Option<ExpandedGridLayout> = None;
    let mut best_multi_span = i32::MAX;
    for c in min_try_cols..=max_try_cols {
        let (cand, multi_span) = simulate(c);
        let better = match &best {
            None => true,
            Some(b) => {
                if cand.cells.len() != b.cells.len() {
                    cand.cells.len() > b.cells.len()
                } else if cand.rows.len() != b.rows.len() {
                    cand.rows.len() < b.rows.len()
                } else if multi_span != best_multi_span {
                    multi_span < best_multi_span
                } else {
                    cand.cols > b.cols
                }
            }
        };
        if better {
            best = Some(cand);
            best_multi_span = multi_span;
        }
    }
    best.unwrap_or_default()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExpandedGridMetrics {
    pub visible_count: i32,
    /// Column count used on the current expanded page (saved in `page_history` on PageDown).
    pub grid_cols: i32,
    pub rows: Vec<ExpandedRow>,
    /// Horizontal center for each visible cell `[0..visible_count)`.
    pub cell_center_x: Vec<f32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExpandedPlacement {
    #[default]
    Keep,
    First,
    Last,
    TopRowNearestX,
    BottomRowNearestX,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExpandedKeyKind {
    /// Not an expanded-mode navigation key; caller collapses on non-modifier press and forwards to Core.
    #[default]
    PassThrough,
    /// Consumed (key-up of handled key, boundary clamp, etc.) with no redraw needed.
    Swallow,
    /// Highlight moved within the current expanded page.
    Redraw,
    /// Paged to a new `page_start`; caller fetches `candidate_window(page_start, ...)` and redraws.
    FetchPage,
    /// Commit/select candidate at `global_index` and collapse.
    SelectGlobal,
    /// Esc: collapse back to single-row view, syncing highlight to `global_index`.
    Collapse,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExpandedKeyResult {
    pub kind: ExpandedKeyKind,
    pub global_index: i32,
}

impl Default for ExpandedKeyResult {
    fn default() -> Self {
        Self {
            kind: ExpandedKeyKind::PassThrough,
            global_index: -1,
        }
    }
}

impl ExpandedKeyResult {
    const fn new(kind: ExpandedKeyKind, global_index: i32) -> Self {
        Self { kind, global_index }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct PageHistoryEntry {
    page_start: i32,
    cols: i32,
}

#[derive(Clone, Debug, Default)]
pub struct ExpandedGridState {
    active: bool,
    page_start: i32,
    page_limit: i32,
    align_end: i32,
    cursor: i32,
    locked_width: f32,
    forced_cols: i32,
    page_history: Vec<PageHistoryEntry>,
    fetched_count: i32,
    has_more_after_fetch: bool,
    placement: ExpandedPlacement,
    target_x: f32,
    swallow: Vec<u32>,
}

impl ExpandedGridState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn active(&self) -> bool {
        self.active
    }

    pub fn has_swallowed(&self) -> bool {
        !self.swallow.is_empty()
    }

    pub fn page_start(&self) -> i32 {
        self.page_start
    }

    pub fn fetch_count(&self) -> i32 {
        if self.page_limit > 0 {
            self.page_limit.min(EXPANDED_FETCH_COUNT)
        } else {
            EXPANDED_FETCH_COUNT
        }
    }

    pub fn cursor(&self) -> i32 {
        self.cursor
    }

    pub fn global_cursor(&self) -> i32 {
        self.page_start + self.cursor
    }

    pub fn locked_width(&self) -> f32 {
        self.locked_width
    }

    pub fn forced_cols(&self) -> i32 {
        self.forced_cols
    }

    pub fn placement(&self) -> ExpandedPlacement {
        self.placement
    }

    pub fn has_prev(&self) -> bool {
        self.page_start > 0
    }

    pub fn has_next(&self, visible_count: i32) -> bool {
        (visible_count >= 0 && visible_count < self.fetched_count) || self.has_more_after_fetch
    }

    pub fn enter(
        &mut self,
        collapsed_page_start: i32,
        collapsed_highlighted: i32,
        collapsed_width: f32,
    ) {
        self.active = true;
        self.page_start = collapsed_page_start.max(0);
        self.page_limit = 0;
        self.align_end = 0;
        self.cursor = (collapsed_highlighted - self.page_start).max(0);
        self.locked_width = collapsed_width.max(0.0);
        self.forced_cols = 0;
        self.page_history.clear();
        self.fetched_count = 0;
        self.has_more_after_fetch = false;
        self.placement = ExpandedPlacement::Keep;
        self.target_x = 0.0;
        self.swallow.clear();
    }

    pub fn collapse(&mut self, keep_swallow: bool) {
        self.active = false;
        self.page_start = 0;
        self.page_limit = 0;
        self.align_end = 0;
        self.cursor = 0;
        self.locked_width = 0.0;
        self.forced_cols = 0;
        self.page_history.clear();
        self.fetched_count = 0;
        self.has_more_after_fetch = false;
        self.placement = ExpandedPlacement::Keep;
        self.target_x = 0.0;
        if !keep_swallow {
            self.swallow.clear();
        }
    }

    pub fn clear_swallowed(&mut self) {
        self.swallow.clear();
    }

    pub fn set_locked_width(&mut self, width: f32) {
        self.locked_width = width.max(0.0);
    }

    pub fn set_fetch_result(&mut self, fetched_count: i32, has_more_after_fetch: bool) {
        self.fetched_count = fetched_count.max(0);
        self.has_more_after_fetch = has_more_after_fetch;
    }

    /// Applies pending cursor placement (after paging or refresh) using the laid-out rows and cell centers.
    /// Returns the resolved local cursor in `[0..visible_count - 1]` (or `-1` when empty).
    pub fn apply_metrics(&mut self, m: &ExpandedGridMetrics) -> i32 {
        if m.visible_count <= 0 || m.rows.is_empty() {
            self.cursor = 0;
            self.placement = ExpandedPlacement::Keep;
            return -1;
        }
        match self.placement {
            ExpandedPlacement::Keep => {
                self.cursor = self.cursor.clamp(0, m.visible_count - 1);
            }
            ExpandedPlacement::First => {
                self.cursor = 0;
            }
            ExpandedPlacement::Last => {
                self.cursor = m.visible_count - 1;
            }
            ExpandedPlacement::TopRowNearestX => {
                self.cursor = Self::nearest_in_row(m, 0, self.target_x, 0);
            }
            ExpandedPlacement::BottomRowNearestX => {
                self.cursor = Self::nearest_in_row(m, m.rows.len() as i32 - 1, self.target_x, 0);
            }
        }
        self.placement = ExpandedPlacement::Keep;
        self.cursor
    }

    /// True when a backward page without history did not fit all candidates up to `align_end - 1`,
    /// so the caller should trim from the front and re-layout before calling `apply_metrics()`.
    pub fn needs_backward_align(&self, visible_count: i32) -> bool {
        self.align_end > 0
            && visible_count > 0
            && self.page_start + visible_count < self.align_end
            && self.fetched_count > 1
    }

    /// Advances `page_start` within the already-fetched backward slice so the displayed page ends
    /// cleanly at `align_end - 1` (no skipped candidates between the backward page and the previous page).
    /// Returns the number of leading items to trim from the fetched vector (`> 0` means re-layout; `0` means aligned).
    pub fn align_backward_trim(&mut self, visible_count: i32) -> i32 {
        if self.align_end <= 0 || visible_count <= 0 {
            self.align_end = 0;
            return 0;
        }
        let gap = self.align_end - (self.page_start + visible_count);
        if gap <= 0 {
            self.align_end = 0;
            return 0;
        }
        let trim = gap.min((self.fetched_count - 1).max(0));
        if trim <= 0 {
            self.align_end = 0;
            return 0;
        }
        self.page_start += trim;
        self.page_limit = (self.align_end - self.page_start).max(0);
        self.fetched_count = (self.fetched_count - trim).max(0);
        trim
    }

    pub fn page_next(&mut self, visible_count: i32, current_cols: i32) -> bool {
        if !self.active || visible_count <= 0 || !self.has_next(visible_count) {
            return false;
        }
        self.page_history.push(PageHistoryEntry {
            page_start: self.page_start,
            cols: current_cols,
        });
        self.page_start += visible_count;
        self.page_limit = 0;
        self.align_end = 0;
        self.forced_cols = 0;
        self.cursor = 0;
        self.placement = ExpandedPlacement::First;
        true
    }

    pub fn page_prev(&mut self, visible_count: i32, fallback_step: i32) -> bool {
        if !self.active || !self.has_prev() {
            return false;
        }
        let prev_start = self.page_start;
        if let Some(entry) = self.page_history.pop() {
            self.page_start = entry.page_start;
            self.forced_cols = entry.cols;
        } else {
            let step = visible_count.max(fallback_step).max(1);
            self.page_start = (self.page_start - step).max(0);
            self.forced_cols = 0;
        }
        self.page_limit = (prev_start - self.page_start).max(0);
        self.align_end = prev_start;
        self.cursor = 0;
        self.placement = ExpandedPlacement::First;
        true
    }

    pub fn handle_key(
        &mut self,
        k: &Key,
        m: &ExpandedGridMetrics,
        fallback_step: i32,
    ) -> ExpandedKeyResult {
        if k.release {
            if let Some(pos) = self.swallow.iter().position(|&s| s == k.sym) {
                self.swallow.remove(pos);
                return ExpandedKeyResult::new(ExpandedKeyKind::Swallow, -1);
            }
            return ExpandedKeyResult::new(ExpandedKeyKind::PassThrough, -1);
        }

        if !self.active {
            return ExpandedKeyResult::new(ExpandedKeyKind::PassThrough, -1);
        }

        if is_modifier(k.sym) {
            return ExpandedKeyResult::new(ExpandedKeyKind::PassThrough, -1);
        }
        if (k.mods & (modifier::CTRL | modifier::ALT | modifier::SUPER)) != 0 {
            return ExpandedKeyResult::new(ExpandedKeyKind::PassThrough, -1);
        }

        let has_shift = (k.mods & modifier::SHIFT) != 0;

        // Escape collapses expanded mode back to the single-row box without losing composition.
        if k.sym == keysym::ESCAPE {
            self.consume_sym(k.sym);
            return ExpandedKeyResult::new(
                ExpandedKeyKind::Collapse,
                if m.visible_count > 0 {
                    self.global_cursor()
                } else {
                    -1
                },
            );
        }

        // Space / Enter commits the currently highlighted candidate.
        if !has_shift
            && matches!(
                k.sym,
                keysym::SPACE | keysym::KP_SPACE | keysym::RETURN | keysym::KP_ENTER
            )
        {
            self.consume_sym(k.sym);
            if m.visible_count <= 0 {
                return ExpandedKeyResult::new(ExpandedKeyKind::Collapse, -1);
            }
            let clamped = self.cursor.clamp(0, m.visible_count - 1);
            return ExpandedKeyResult::new(
                ExpandedKeyKind::SelectGlobal,
                self.page_start + clamped,
            );
        }

        // Digits 1..9 select from the active row; 0 is swallowed cleanly while expanded.
        if !has_shift {
            let digit = if (b'0' as u32..=b'9' as u32).contains(&k.sym) {
                Some((k.sym - b'0' as u32) as i32)
            } else if (keysym::KP_0..=keysym::KP_9).contains(&k.sym) {
                Some((k.sym - keysym::KP_0) as i32)
            } else {
                None
            };
            if let Some(digit) = digit {
                self.consume_sym(k.sym);
                if digit == 0 || m.visible_count <= 0 || m.rows.is_empty() {
                    return ExpandedKeyResult::new(ExpandedKeyKind::Swallow, -1);
                }
                let clamped = self.cursor.clamp(0, m.visible_count - 1);
                let r = Self::find_row(m, clamped);
                if r < 0 {
                    return ExpandedKeyResult::new(ExpandedKeyKind::Swallow, -1);
                }
                let row = m.rows[r as usize];
                let slot = digit - 1;
                if row.start + slot < row.end {
                    return ExpandedKeyResult::new(
                        ExpandedKeyKind::SelectGlobal,
                        self.page_start + row.start + slot,
                    );
                }
                return ExpandedKeyResult::new(ExpandedKeyKind::Swallow, -1);
            }
        }

        // Left / Right move sequentially across items, wrapping across rows and paging at page boundaries.
        if !has_shift && matches!(k.sym, keysym::LEFT | keysym::KP_LEFT) {
            self.consume_sym(k.sym);
            if m.visible_count <= 0 {
                return ExpandedKeyResult::new(ExpandedKeyKind::Swallow, -1);
            }
            if self.cursor > 0 {
                self.cursor -= 1;
                return ExpandedKeyResult::new(ExpandedKeyKind::Redraw, -1);
            }
            if self.page_prev(m.visible_count, fallback_step) {
                self.placement = ExpandedPlacement::Last;
                return ExpandedKeyResult::new(ExpandedKeyKind::FetchPage, -1);
            }
            return ExpandedKeyResult::new(ExpandedKeyKind::Swallow, -1);
        }
        if !has_shift && matches!(k.sym, keysym::RIGHT | keysym::KP_RIGHT) {
            self.consume_sym(k.sym);
            if m.visible_count <= 0 {
                return ExpandedKeyResult::new(ExpandedKeyKind::Swallow, -1);
            }
            if self.cursor + 1 < m.visible_count {
                self.cursor += 1;
                return ExpandedKeyResult::new(ExpandedKeyKind::Redraw, -1);
            }
            if self.page_next(m.visible_count, m.grid_cols) {
                self.placement = ExpandedPlacement::First;
                return ExpandedKeyResult::new(ExpandedKeyKind::FetchPage, -1);
            }
            return ExpandedKeyResult::new(ExpandedKeyKind::Swallow, -1);
        }

        // Up / Down move vertically between rows to the nearest candidate horizontally, paging at top/bottom.
        if !has_shift && matches!(k.sym, keysym::UP | keysym::KP_UP) {
            self.consume_sym(k.sym);
            if m.visible_count <= 0 || m.rows.is_empty() {
                return ExpandedKeyResult::new(ExpandedKeyKind::Swallow, -1);
            }
            let clamped = self.cursor.clamp(0, m.visible_count - 1);
            let r = Self::find_row(m, clamped);
            let cx = Self::center_x(m, clamped);
            let col = if r >= 0 {
                clamped - m.rows[r as usize].start
            } else {
                0
            };
            if r > 0 {
                self.cursor = Self::nearest_in_row(m, r - 1, cx, col);
                return ExpandedKeyResult::new(ExpandedKeyKind::Redraw, -1);
            }
            if self.page_prev(m.visible_count, fallback_step) {
                self.placement = ExpandedPlacement::BottomRowNearestX;
                self.target_x = cx;
                return ExpandedKeyResult::new(ExpandedKeyKind::FetchPage, -1);
            }
            return ExpandedKeyResult::new(ExpandedKeyKind::Swallow, -1);
        }
        if !has_shift && matches!(k.sym, keysym::DOWN | keysym::KP_DOWN) {
            self.consume_sym(k.sym);
            if m.visible_count <= 0 || m.rows.is_empty() {
                return ExpandedKeyResult::new(ExpandedKeyKind::Swallow, -1);
            }
            let clamped = self.cursor.clamp(0, m.visible_count - 1);
            let r = Self::find_row(m, clamped);
            let cx = Self::center_x(m, clamped);
            let col = if r >= 0 {
                clamped - m.rows[r as usize].start
            } else {
                0
            };
            if r >= 0 && r + 1 < m.rows.len() as i32 {
                self.cursor = Self::nearest_in_row(m, r + 1, cx, col);
                return ExpandedKeyResult::new(ExpandedKeyKind::Redraw, -1);
            }
            if self.page_next(m.visible_count, m.grid_cols) {
                self.placement = ExpandedPlacement::TopRowNearestX;
                self.target_x = cx;
                return ExpandedKeyResult::new(ExpandedKeyKind::FetchPage, -1);
            }
            return ExpandedKeyResult::new(ExpandedKeyKind::Swallow, -1);
        }

        // PageUp / - and PageDown / = page by an entire expanded multi-row page.
        if !has_shift
            && (k.sym == keysym::PAGE_UP || k.sym == keysym::KP_PAGE_UP || k.sym == b'-' as u32)
        {
            self.consume_sym(k.sym);
            if self.page_prev(m.visible_count, fallback_step) {
                return ExpandedKeyResult::new(ExpandedKeyKind::FetchPage, -1);
            }
            return ExpandedKeyResult::new(ExpandedKeyKind::Swallow, -1);
        }
        if !has_shift
            && (k.sym == keysym::PAGE_DOWN || k.sym == keysym::KP_PAGE_DOWN || k.sym == b'=' as u32)
        {
            self.consume_sym(k.sym);
            if self.page_next(m.visible_count, m.grid_cols) {
                return ExpandedKeyResult::new(ExpandedKeyKind::FetchPage, -1);
            }
            return ExpandedKeyResult::new(ExpandedKeyKind::Swallow, -1);
        }

        ExpandedKeyResult::new(ExpandedKeyKind::PassThrough, -1)
    }

    fn consume_sym(&mut self, sym: u32) {
        if !self.swallow.contains(&sym) {
            self.swallow.push(sym);
        }
    }

    fn find_row(m: &ExpandedGridMetrics, idx: i32) -> i32 {
        for (r, row) in m.rows.iter().enumerate() {
            if idx >= row.start && idx < row.end {
                return r as i32;
            }
        }
        -1
    }

    fn center_x(m: &ExpandedGridMetrics, idx: i32) -> f32 {
        if idx >= 0 && (idx as usize) < m.cell_center_x.len() {
            m.cell_center_x[idx as usize]
        } else {
            0.0
        }
    }

    fn nearest_in_row(m: &ExpandedGridMetrics, row_idx: i32, cx: f32, fallback_col: i32) -> i32 {
        let row = m.rows[row_idx as usize];
        if row.end <= row.start {
            return 0;
        }
        if (m.cell_center_x.len() as i32) < row.end {
            return (row.start + fallback_col.max(0)).min(row.end - 1);
        }
        let mut best = row.start;
        let mut best_dist = f32::INFINITY;
        for i in row.start..row.end {
            let d = (m.cell_center_x[i as usize] - cx).abs();
            if d < best_dist {
                best_dist = d;
                best = i;
            }
        }
        best
    }
}
