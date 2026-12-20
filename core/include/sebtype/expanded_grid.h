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
inline constexpr int kExpandedFetchCount = 80;

struct ExpandedRow {
  int start = 0;  // inclusive local cell index on the current expanded page
  int end = 0;    // exclusive local cell index on the current expanded page
};

struct ExpandedGridMetrics {
  int visibleCount = 0;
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

  bool pageNext(int visibleCount) {
    if (!active_ || visibleCount <= 0 || !hasNext(visibleCount)) return false;
    pageHistory_.push_back(pageStart_);
    pageStart_ += visibleCount;
    pageLimit_ = 0;
    alignEnd_ = 0;
    cursor_ = 0;
    placement_ = ExpandedPlacement::First;
    return true;
  }

  bool pagePrev(int visibleCount, int fallbackStep) {
    if (!active_ || !hasPrev()) return false;
    const int prevStart = pageStart_;
    if (!pageHistory_.empty()) {
      pageStart_ = pageHistory_.back();
      pageHistory_.pop_back();
    } else {
      const int step = std::max({visibleCount, fallbackStep, 1});
      pageStart_ = std::max(0, pageStart_ - step);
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
      if (pageNext(m.visibleCount)) {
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
      if (pageNext(m.visibleCount)) {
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
      if (pageNext(m.visibleCount)) return {ExpandedKeyResult::Kind::FetchPage, -1};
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

  bool active_ = false;
  int pageStart_ = 0;
  int pageLimit_ = 0;
  int alignEnd_ = 0;
  int cursor_ = 0;
  float lockedWidth_ = 0.0f;
  std::vector<int> pageHistory_;
  int fetchedCount_ = 0;
  bool hasMoreAfterFetch_ = false;
  ExpandedPlacement placement_ = ExpandedPlacement::Keep;
  float targetX_ = 0.0f;
  std::vector<uint32_t> swallow_;
};

}  // namespace sebtype
