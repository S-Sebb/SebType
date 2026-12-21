// SebType core: shared state machine for the PC expanded multi-row candidate box (#849).
// Pure C++20 header-only helper shared by Linux (PopupController) and Windows (CandidateWindow).
// Apache-2.0, SebType.
#pragma once

#include <sebtype/types.h>

#include <algorithm>
#include <cmath>
#include <limits>
#include <vector>

namespace sebtype {

inline constexpr int kExpandedRows = 5;
inline constexpr int kExpandedMaxCols = 9;
inline constexpr int kExpandedFetchCount = 80;

struct ExpandedRow {
  int start = 0;  // inclusive local cell index on the current expanded page
  int end = 0;    // exclusive local cell index on the current expanded page
};

struct ExpandedGridCell {
  int row = 0;         // 0-based row index
  int col = 0;         // 0-based starting column in [0, cols)
  int span = 1;        // columns spanned in [1, cols - col]
  float left = 0.0f;   // cell left edge within [0, contentWidth]
  float right = 0.0f;  // cell right edge within [0, contentWidth]
};

struct ExpandedGridLayout {
  int cols = 1;
  std::vector<float> colLeft;
  std::vector<float> colRight;
  std::vector<ExpandedRow> rows;
  std::vector<ExpandedGridCell> cells;
};

// Packs candidates with natural content widths `itemWidths` (text + optional comment, excluding digit label)
// into a uniform base-column grid with multi-column spanning within `[0, contentWidth]`.
// - `digitSlot`: horizontal width reserved in each cell's span budget so any row can show `1.`..`9.` when active
//   without reflowing columns or shifting cell rectangles (#864).
// - `emWidth`: width of one full-width CJK character, establishing a crisp typographic base-column floor.
// - `colGap`: horizontal gap between adjacent columns (integer logical/scaled pixels).
// - `maxRows`: maximum rows per expanded page (<= 0 means unlimited).
// - `forcedCols`: if > 0, locks the column count (clamped to `[1, kExpandedMaxCols]`) so backward paging
//   through history reproduces the exact original page columns and boundary (#864).
inline ExpandedGridLayout packExpandedGrid(const std::vector<float> &itemWidths, float contentWidth, float digitSlot,
                                           float emWidth, float colGap, int maxRows, int forcedCols = 0) {
  ExpandedGridLayout empty;
  const float cw = std::max(1.0f, contentWidth);
  const float gap = std::max(0.0f, std::round(colGap));
  const float slot = std::max(0.0f, digitSlot);
  const float em = std::max(1.0f, emWidth);
  empty.cols = 1;
  empty.colLeft = {0.0f};
  empty.colRight = {cw};
  if (itemWidths.empty()) return empty;

  // Use 1-char dense base columns only when >= 80% of the top candidates are single-character (e.g. Chinese `shi`);
  // otherwise keep at least 2 CJK characters + digitSlot per column so 2-char words never spill into awkward 2-col spans.
  const size_t sampleN = std::min<size_t>(itemWidths.size(), 12);
  size_t singleCharCount = 0;
  for (size_t i = 0; i < sampleN; ++i) {
    if (itemWidths[i] <= em * 1.15f) ++singleCharCount;
  }
  const bool mostlySingleChar = (singleCharCount * 5 >= sampleN * 4);
  const float minColW = slot + (mostlySingleChar ? em : 2.0f * em);
  const int maxCols = std::clamp(static_cast<int>(std::floor((cw + gap) / (minColW + gap) + 1e-4f)), 1, kExpandedMaxCols);
  const int maxFitCols = std::clamp(static_cast<int>(std::floor((cw + gap) / (1.0f + gap))), 1, kExpandedMaxCols);
  const int minTryCols = forcedCols > 0 ? std::clamp(forcedCols, 1, maxFitCols) : 1;
  const int maxTryCols = forcedCols > 0 ? minTryCols : maxCols;

  auto makeColumns = [&](int cols, std::vector<float> &cLeft, std::vector<float> &cRight) {
    cLeft.resize(static_cast<size_t>(cols));
    cRight.resize(static_cast<size_t>(cols));
    const float totalGap = static_cast<float>(cols - 1) * gap;
    const float avail = std::max(1.0f, cw - totalGap);
    const float baseW = std::floor(avail / static_cast<float>(cols));
    const int rem = std::max(0, static_cast<int>(std::floor(avail - baseW * static_cast<float>(cols))));
    float x = 0.0f;
    for (int k = 0; k < cols; ++k) {
      cLeft[static_cast<size_t>(k)] = x;
      const float w =
          (k == cols - 1) ? std::max(1.0f, cw - x) : (baseW + (k < rem ? 1.0f : 0.0f));
      cRight[static_cast<size_t>(k)] = x + w;
      x += w + gap;
    }
  };

  auto simulate = [&](int cols) {
    ExpandedGridLayout out;
    out.cols = cols;
    makeColumns(cols, out.colLeft, out.colRight);
    int curRow = 0;
    int curCol = 0;
    int rowStart = 0;
    int multiSpan = 0;

    auto spanAt = [&](int startCol, float needW) {
      const int maxS = cols - startCol;
      for (int s = 1; s <= maxS; ++s) {
        const float cellW =
            out.colRight[static_cast<size_t>(startCol + s - 1)] - out.colLeft[static_cast<size_t>(startCol)];
        if (needW <= cellW + 0.01f) return s;
      }
      return maxS + 1;
    };

    for (size_t i = 0; i < itemWidths.size(); ++i) {
      const float needW = slot + std::max(0.0f, itemWidths[i]);
      int span = spanAt(curCol, needW);
      if (curCol > 0 && curCol + span > cols) {
        out.rows.push_back({rowStart, static_cast<int>(i)});
        ++curRow;
        if (maxRows > 0 && curRow >= maxRows) {
          return std::pair{std::move(out), multiSpan};
        }
        curCol = 0;
        rowStart = static_cast<int>(i);
        span = spanAt(0, needW);
      }
      if (span > cols - curCol) span = cols - curCol;
      if (span > 1) ++multiSpan;

      ExpandedGridCell cell;
      cell.row = curRow;
      cell.col = curCol;
      cell.span = span;
      cell.left = out.colLeft[static_cast<size_t>(curCol)];
      cell.right = out.colRight[static_cast<size_t>(curCol + span - 1)];
      out.cells.push_back(cell);
      curCol += span;
    }
    if (static_cast<int>(out.cells.size()) > rowStart) {
      out.rows.push_back({rowStart, static_cast<int>(out.cells.size())});
    }
    return std::pair{std::move(out), multiSpan};
  };

  ExpandedGridLayout best;
  int bestMultiSpan = std::numeric_limits<int>::max();
  bool hasBest = false;
  for (int c = minTryCols; c <= maxTryCols; ++c) {
    auto [cand, multiSpan] = simulate(c);
    bool better = !hasBest;
    if (!better) {
      if (cand.cells.size() != best.cells.size()) {
        better = cand.cells.size() > best.cells.size();
      } else if (cand.rows.size() != best.rows.size()) {
        better = cand.rows.size() < best.rows.size();
      } else if (multiSpan != bestMultiSpan) {
        better = multiSpan < bestMultiSpan;
      } else {
        better = cand.cols > best.cols;
      }
    }
    if (better) {
      best = std::move(cand);
      bestMultiSpan = multiSpan;
      hasBest = true;
    }
  }
  return best;
}

struct ExpandedGridMetrics {
  int visibleCount = 0;
  int gridCols = 0;  // column count used on the current expanded page (saved in pageHistory_ on PageDown)
  std::vector<ExpandedRow> rows;
  std::vector<float> cellCenterX;  // horizontal center for each visible cell [0..visibleCount)
};

enum class ExpandedPlacement {
  Keep,
  First,
  Last,
  TopRowNearestX,
  BottomRowNearestX,
};

struct ExpandedKeyResult {
  enum class Kind {
    PassThrough,   // Not an expanded-mode navigation key; caller collapses on non-modifier press and forwards to Core
    Swallow,       // Consumed (key-up of handled key, boundary clamp, etc.) with no redraw needed
    Redraw,        // Highlight moved within the current expanded page
    FetchPage,     // Paged to a new pageStart; caller fetches candidateWindow(pageStart, ...) and redraws
    SelectGlobal,  // Commit/select candidate at globalIndex and collapse
    Collapse,      // Esc: collapse back to single-row view, syncing highlight to globalIndex
  };
  Kind kind = Kind::PassThrough;
  int globalIndex = -1;
};

class ExpandedGridState {
 public:
  bool active() const { return active_; }
  bool hasSwallowed() const { return !swallow_.empty(); }
  int pageStart() const { return pageStart_; }
  int fetchCount() const { return pageLimit_ > 0 ? std::min(pageLimit_, kExpandedFetchCount) : kExpandedFetchCount; }
  int cursor() const { return cursor_; }
  int globalCursor() const { return pageStart_ + cursor_; }
  float lockedWidth() const { return lockedWidth_; }
  int forcedCols() const { return forcedCols_; }
  ExpandedPlacement placement() const { return placement_; }

  bool hasPrev() const { return pageStart_ > 0; }
  bool hasNext(int visibleCount) const {
    return (visibleCount >= 0 && visibleCount < fetchedCount_) || hasMoreAfterFetch_;
  }

  void enter(int collapsedPageStart, int collapsedHighlighted, float collapsedWidth) {
    active_ = true;
    pageStart_ = std::max(0, collapsedPageStart);
    pageLimit_ = 0;
    alignEnd_ = 0;
    cursor_ = std::max(0, collapsedHighlighted - pageStart_);
    lockedWidth_ = std::max(0.0f, collapsedWidth);
    forcedCols_ = 0;
    pageHistory_.clear();
    fetchedCount_ = 0;
    hasMoreAfterFetch_ = false;
    placement_ = ExpandedPlacement::Keep;
    targetX_ = 0.0f;
    swallow_.clear();
  }

  void collapse(bool keepSwallow = true) {
    active_ = false;
    pageStart_ = 0;
    pageLimit_ = 0;
    alignEnd_ = 0;
    cursor_ = 0;
    lockedWidth_ = 0.0f;
    forcedCols_ = 0;
    pageHistory_.clear();
    fetchedCount_ = 0;
    hasMoreAfterFetch_ = false;
    placement_ = ExpandedPlacement::Keep;
    targetX_ = 0.0f;
    if (!keepSwallow) swallow_.clear();
  }

  void clearSwallowed() { swallow_.clear(); }

  void setLockedWidth(float width) { lockedWidth_ = std::max(0.0f, width); }

  void setFetchResult(int fetchedCount, bool hasMoreAfterFetch) {
    fetchedCount_ = std::max(0, fetchedCount);
    hasMoreAfterFetch_ = hasMoreAfterFetch;
  }

  // Applies pending cursor placement (after paging or refresh) using the laid-out rows and cell centers.
  // Returns the resolved local cursor in [0..visibleCount-1] (or -1 when empty).
  int applyMetrics(const ExpandedGridMetrics &m) {
    if (m.visibleCount <= 0 || m.rows.empty()) {
      cursor_ = 0;
      placement_ = ExpandedPlacement::Keep;
      return -1;
    }
    switch (placement_) {
      case ExpandedPlacement::Keep:
        cursor_ = std::clamp(cursor_, 0, m.visibleCount - 1);
        break;
      case ExpandedPlacement::First:
        cursor_ = 0;
        break;
      case ExpandedPlacement::Last:
        cursor_ = m.visibleCount - 1;
        break;
      case ExpandedPlacement::TopRowNearestX:
        cursor_ = nearestInRow(m, 0, targetX_, 0);
        break;
      case ExpandedPlacement::BottomRowNearestX:
        cursor_ = nearestInRow(m, static_cast<int>(m.rows.size()) - 1, targetX_, 0);
        break;
    }
    placement_ = ExpandedPlacement::Keep;
    return cursor_;
  }

  // True when a backward page without history did not fit all candidates up to alignEnd_ - 1,
  // so the caller should trim from the front and re-layout before calling applyMetrics().
  bool needsBackwardAlign(int visibleCount) const {
    return alignEnd_ > 0 && visibleCount > 0 && pageStart_ + visibleCount < alignEnd_ && fetchedCount_ > 1;
  }

  // Advances pageStart_ within the already-fetched backward slice so the displayed page ends cleanly
  // at alignEnd_ - 1 (no skipped candidates between the backward page and the previous page).
  // Returns the number of leading items to trim from the fetched vector (> 0 means re-layout; 0 means aligned).
  int alignBackwardTrim(int visibleCount) {
    if (alignEnd_ <= 0 || visibleCount <= 0) {
      alignEnd_ = 0;
      return 0;
    }
    const int gap = alignEnd_ - (pageStart_ + visibleCount);
    if (gap <= 0) {
      alignEnd_ = 0;
      return 0;
    }
    const int trim = std::min(gap, std::max(0, fetchedCount_ - 1));
    if (trim <= 0) {
      alignEnd_ = 0;
      return 0;
    }
    pageStart_ += trim;
    pageLimit_ = std::max(0, alignEnd_ - pageStart_);
    fetchedCount_ = std::max(0, fetchedCount_ - trim);
    return trim;
  }

  bool pageNext(int visibleCount, int currentCols = 0) {
    if (!active_ || visibleCount <= 0 || !hasNext(visibleCount)) return false;
    pageHistory_.push_back({pageStart_, currentCols});
    pageStart_ += visibleCount;
    pageLimit_ = 0;
    alignEnd_ = 0;
    forcedCols_ = 0;
    cursor_ = 0;
    placement_ = ExpandedPlacement::First;
    return true;
  }

  bool pagePrev(int visibleCount, int fallbackStep) {
    if (!active_ || !hasPrev()) return false;
    const int prevStart = pageStart_;
    if (!pageHistory_.empty()) {
      const PageHistoryEntry entry = pageHistory_.back();
      pageHistory_.pop_back();
      pageStart_ = entry.pageStart;
      forcedCols_ = entry.cols;
    } else {
      const int step = std::max({visibleCount, fallbackStep, 1});
      pageStart_ = std::max(0, pageStart_ - step);
      forcedCols_ = 0;
    }
    pageLimit_ = std::max(0, prevStart - pageStart_);
    alignEnd_ = prevStart;
    cursor_ = 0;
    placement_ = ExpandedPlacement::First;
    return true;
  }

  ExpandedKeyResult handleKey(const Key &k, const ExpandedGridMetrics &m, int fallbackStep) {
    if (k.release) {
      auto it = std::ranges::find(swallow_, k.sym);
      if (it != swallow_.end()) {
        swallow_.erase(it);
        return {ExpandedKeyResult::Kind::Swallow, -1};
      }
      return {ExpandedKeyResult::Kind::PassThrough, -1};
    }

    if (!active_) return {ExpandedKeyResult::Kind::PassThrough, -1};

    if (isModifier(k.sym)) return {ExpandedKeyResult::Kind::PassThrough, -1};
    if (k.mods & (mod::Ctrl | mod::Alt | mod::Super)) return {ExpandedKeyResult::Kind::PassThrough, -1};

    auto consume = [&] {
      if (std::ranges::find(swallow_, k.sym) == swallow_.end()) swallow_.push_back(k.sym);
    };

    const bool hasShift = (k.mods & mod::Shift) != 0;

    // Escape collapses expanded mode back to the single-row box without losing composition.
    if (k.sym == 0xff1b) {  // XK_Escape
      consume();
      return {ExpandedKeyResult::Kind::Collapse, m.visibleCount > 0 ? globalCursor() : -1};
    }

    // Space / Enter commits the currently highlighted candidate.
    if (!hasShift && (k.sym == 0x0020 || k.sym == 0xff80 || k.sym == 0xff0d || k.sym == 0xff8d)) {
      consume();
      if (m.visibleCount <= 0) return {ExpandedKeyResult::Kind::Collapse, -1};
      const int clamped = std::clamp(cursor_, 0, m.visibleCount - 1);
      return {ExpandedKeyResult::Kind::SelectGlobal, pageStart_ + clamped};
    }

    // Digits 1..9 select from the active row; 0 is swallowed cleanly while expanded.
    if (!hasShift) {
      int digit = -1;
      if (k.sym >= '0' && k.sym <= '9') digit = static_cast<int>(k.sym - '0');
      else if (k.sym >= 0xffb0 && k.sym <= 0xffb9) digit = static_cast<int>(k.sym - 0xffb0);
      if (digit >= 0) {
        consume();
        if (digit == 0 || m.visibleCount <= 0 || m.rows.empty()) return {ExpandedKeyResult::Kind::Swallow, -1};
        const int clamped = std::clamp(cursor_, 0, m.visibleCount - 1);
        const int r = findRow(m, clamped);
        if (r < 0) return {ExpandedKeyResult::Kind::Swallow, -1};
        const auto &row = m.rows[static_cast<size_t>(r)];
        const int slot = digit - 1;
        if (row.start + slot < row.end) {
          return {ExpandedKeyResult::Kind::SelectGlobal, pageStart_ + row.start + slot};
        }
        return {ExpandedKeyResult::Kind::Swallow, -1};
      }
    }

    // Left / Right move sequentially across items, wrapping across rows and paging at page boundaries.
    if (!hasShift && (k.sym == 0xff51 || k.sym == 0xff96)) {  // Left / KP_Left
      consume();
      if (m.visibleCount <= 0) return {ExpandedKeyResult::Kind::Swallow, -1};
      if (cursor_ > 0) {
        --cursor_;
        return {ExpandedKeyResult::Kind::Redraw, -1};
      }
      if (pagePrev(m.visibleCount, fallbackStep)) {
        placement_ = ExpandedPlacement::Last;
        return {ExpandedKeyResult::Kind::FetchPage, -1};
      }
      return {ExpandedKeyResult::Kind::Swallow, -1};
    }
    if (!hasShift && (k.sym == 0xff53 || k.sym == 0xff98)) {  // Right / KP_Right
      consume();
      if (m.visibleCount <= 0) return {ExpandedKeyResult::Kind::Swallow, -1};
      if (cursor_ + 1 < m.visibleCount) {
        ++cursor_;
        return {ExpandedKeyResult::Kind::Redraw, -1};
      }
      if (pageNext(m.visibleCount, m.gridCols)) {
        placement_ = ExpandedPlacement::First;
        return {ExpandedKeyResult::Kind::FetchPage, -1};
      }
      return {ExpandedKeyResult::Kind::Swallow, -1};
    }

    // Up / Down move vertically between rows to the nearest candidate horizontally, paging at top/bottom.
    if (!hasShift && (k.sym == 0xff52 || k.sym == 0xff97)) {  // Up / KP_Up
      consume();
      if (m.visibleCount <= 0 || m.rows.empty()) return {ExpandedKeyResult::Kind::Swallow, -1};
      const int clamped = std::clamp(cursor_, 0, m.visibleCount - 1);
      const int r = findRow(m, clamped);
      const float cx = centerX(m, clamped);
      const int col = r >= 0 ? (clamped - m.rows[static_cast<size_t>(r)].start) : 0;
      if (r > 0) {
        cursor_ = nearestInRow(m, r - 1, cx, col);
        return {ExpandedKeyResult::Kind::Redraw, -1};
      }
      if (pagePrev(m.visibleCount, fallbackStep)) {
        placement_ = ExpandedPlacement::BottomRowNearestX;
        targetX_ = cx;
        return {ExpandedKeyResult::Kind::FetchPage, -1};
      }
      return {ExpandedKeyResult::Kind::Swallow, -1};
    }
    if (!hasShift && (k.sym == 0xff54 || k.sym == 0xff99)) {  // Down / KP_Down
      consume();
      if (m.visibleCount <= 0 || m.rows.empty()) return {ExpandedKeyResult::Kind::Swallow, -1};
      const int clamped = std::clamp(cursor_, 0, m.visibleCount - 1);
      const int r = findRow(m, clamped);
      const float cx = centerX(m, clamped);
      const int col = r >= 0 ? (clamped - m.rows[static_cast<size_t>(r)].start) : 0;
      if (r >= 0 && r + 1 < static_cast<int>(m.rows.size())) {
        cursor_ = nearestInRow(m, r + 1, cx, col);
        return {ExpandedKeyResult::Kind::Redraw, -1};
      }
      if (pageNext(m.visibleCount, m.gridCols)) {
        placement_ = ExpandedPlacement::TopRowNearestX;
        targetX_ = cx;
        return {ExpandedKeyResult::Kind::FetchPage, -1};
      }
      return {ExpandedKeyResult::Kind::Swallow, -1};
    }

    // PageUp / - and PageDown / = page by an entire expanded multi-row page.
    if (!hasShift && (k.sym == 0xff55 || k.sym == 0xff9a || k.sym == '-')) {
      consume();
      if (pagePrev(m.visibleCount, fallbackStep)) return {ExpandedKeyResult::Kind::FetchPage, -1};
      return {ExpandedKeyResult::Kind::Swallow, -1};
    }
    if (!hasShift && (k.sym == 0xff56 || k.sym == 0xff9b || k.sym == '=')) {
      consume();
      if (pageNext(m.visibleCount, m.gridCols)) return {ExpandedKeyResult::Kind::FetchPage, -1};
      return {ExpandedKeyResult::Kind::Swallow, -1};
    }

    return {ExpandedKeyResult::Kind::PassThrough, -1};
  }

 private:
  static int findRow(const ExpandedGridMetrics &m, int idx) {
    for (size_t r = 0; r < m.rows.size(); ++r) {
      if (idx >= m.rows[r].start && idx < m.rows[r].end) return static_cast<int>(r);
    }
    return -1;
  }

  static float centerX(const ExpandedGridMetrics &m, int idx) {
    if (idx >= 0 && static_cast<size_t>(idx) < m.cellCenterX.size()) return m.cellCenterX[static_cast<size_t>(idx)];
    return 0.0f;
  }

  static int nearestInRow(const ExpandedGridMetrics &m, int rowIdx, float cx, int fallbackCol) {
    const auto &row = m.rows[static_cast<size_t>(rowIdx)];
    if (row.end <= row.start) return 0;
    if (static_cast<int>(m.cellCenterX.size()) < row.end) {
      return std::min(row.start + std::max(0, fallbackCol), row.end - 1);
    }
    int best = row.start;
    float bestDist = std::numeric_limits<float>::infinity();
    for (int i = row.start; i < row.end; ++i) {
      const float d = std::abs(m.cellCenterX[static_cast<size_t>(i)] - cx);
      if (d < bestDist) {
        bestDist = d;
        best = i;
      }
    }
    return best;
  }

  struct PageHistoryEntry {
    int pageStart = 0;
    int cols = 0;
  };

  bool active_ = false;
  int pageStart_ = 0;
  int pageLimit_ = 0;
  int alignEnd_ = 0;
  int cursor_ = 0;
  float lockedWidth_ = 0.0f;
  int forcedCols_ = 0;
  std::vector<PageHistoryEntry> pageHistory_;
  int fetchedCount_ = 0;
  bool hasMoreAfterFetch_ = false;
  ExpandedPlacement placement_ = ExpandedPlacement::Keep;
  float targetX_ = 0.0f;
  std::vector<uint32_t> swallow_;
};

}  // namespace sebtype
