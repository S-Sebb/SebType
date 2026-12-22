// SebType C++20 RAII adapter over crates/sebtype-capi/include/sebtype_capi.h (#870).
// Preserves the sebtype:: API surface used by linux/src/daemon/ while executing all core,
// Pinyin, Wubi 86, Japanese, and LM logic in pure Rust. Apache-2.0, SebType.
#pragma once

#include <sebtype_capi.h>

#include <chrono>
#include <cstddef>
#include <cstdint>
#include <functional>
#include <memory>
#include <optional>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

namespace sebtype {

namespace mod {
constexpr uint32_t Shift = SEBTYPE_MOD_SHIFT;
constexpr uint32_t Lock = SEBTYPE_MOD_LOCK;
constexpr uint32_t Ctrl = SEBTYPE_MOD_CTRL;
constexpr uint32_t Alt = SEBTYPE_MOD_ALT;
constexpr uint32_t Super = SEBTYPE_MOD_SUPER;
constexpr uint32_t NoTap = SEBTYPE_MOD_NO_TAP;
}  // namespace mod

namespace fuzzy {
constexpr uint16_t Z_ZH = SEBTYPE_FUZZY_Z_ZH;
constexpr uint16_t C_CH = SEBTYPE_FUZZY_C_CH;
constexpr uint16_t S_SH = SEBTYPE_FUZZY_S_SH;
constexpr uint16_t L_N = SEBTYPE_FUZZY_L_N;
constexpr uint16_t F_H = SEBTYPE_FUZZY_F_H;
constexpr uint16_t R_L = SEBTYPE_FUZZY_R_L;
constexpr uint16_t K_G = SEBTYPE_FUZZY_K_G;
constexpr uint16_t AN_ANG = SEBTYPE_FUZZY_AN_ANG;
constexpr uint16_t EN_ENG = SEBTYPE_FUZZY_EN_ENG;
constexpr uint16_t IN_ING = SEBTYPE_FUZZY_IN_ING;
constexpr uint16_t IAN_IANG = SEBTYPE_FUZZY_IAN_IANG;
constexpr uint16_t UAN_UANG = SEBTYPE_FUZZY_UAN_UANG;
constexpr uint16_t ALL = SEBTYPE_FUZZY_ALL;
}  // namespace fuzzy

inline constexpr std::chrono::milliseconds kListWait{SEBTYPE_LIST_WAIT_MS};
inline constexpr int kExpandedRows = SEBTYPE_EXPANDED_ROWS;
inline constexpr int kExpandedMaxCols = SEBTYPE_EXPANDED_MAX_COLS;
inline constexpr int kExpandedFetchCount = SEBTYPE_EXPANDED_FETCH_COUNT;

struct Key {
  uint32_t sym = 0;
  uint32_t mods = 0;
  bool release = false;
  int x = -1, y = -1;
  bool repeat = false;
};

constexpr uint32_t charSym(char32_t c) { return c < 0x100 ? c : 0x1000000 + c; }
constexpr bool isModifier(uint32_t sym) { return (sym >= 0xffe1 && sym <= 0xffee) || sym == 0xfe03; }
constexpr bool typesText(const Key &k) {
  return !k.release && !isModifier(k.sym) && !(k.mods & (mod::Ctrl | mod::Alt | mod::Super));
}

enum class Lang { English, Chinese, Japanese };
enum class Field { Text, Plain, Number, Phone, Password };
enum class Keys { Kana, Letters, Symbols, NineKey };
enum class Readiness { Ready, Preparing, Unavailable };
enum class ChineseScheme { Pinyin, Wubi86 };

struct Edit {
  int deleteBefore = 0, deleteAfter = 0;
  int cursor = 0;
  bool recompose = false;
  int composeBefore = 0, composeAfter = 0;
};

struct Segment {
  std::string text;
  bool underline = false, highlight = false;
};

struct Preedit {
  std::vector<Segment> segments;
  int cursor = -1;
  bool empty() const { return segments.empty(); }
  std::string text() const {
    std::string out;
    for (const auto &seg : segments) out += seg.text;
    return out;
  }
};

struct Candidate {
  std::string text, comment;
  bool learned = false;
  bool sentence = false;
  bool partial = false;
};

struct Page {
  std::vector<Candidate> items;
  std::vector<std::string> labels;
  int cursor = -1;
  bool hasPrev = false, hasNext = false;
  bool empty() const { return items.empty(); }
};

struct MenuItem {
  enum Kind { Language, Switch, Separator };
  Kind kind = Separator;
  std::string label;
  std::string icon;
  bool checked = false;
  Lang lang = Lang::English;
};

namespace detail {

inline SebtypeLang toC(Lang l) {
  switch (l) {
    case Lang::Chinese: return SEBTYPE_LANG_CHINESE;
    case Lang::Japanese: return SEBTYPE_LANG_JAPANESE;
    case Lang::English: return SEBTYPE_LANG_ENGLISH;
  }
  return SEBTYPE_LANG_ENGLISH;
}

inline Lang fromC(SebtypeLang l) {
  switch (l) {
    case SEBTYPE_LANG_CHINESE: return Lang::Chinese;
    case SEBTYPE_LANG_JAPANESE: return Lang::Japanese;
    case SEBTYPE_LANG_ENGLISH: return Lang::English;
  }
  return Lang::English;
}

inline SebtypeField toC(Field f) {
  switch (f) {
    case Field::Plain: return SEBTYPE_FIELD_PLAIN;
    case Field::Number: return SEBTYPE_FIELD_NUMBER;
    case Field::Phone: return SEBTYPE_FIELD_PHONE;
    case Field::Password: return SEBTYPE_FIELD_PASSWORD;
    case Field::Text: return SEBTYPE_FIELD_TEXT;
  }
  return SEBTYPE_FIELD_TEXT;
}

inline Field fromC(SebtypeField f) {
  switch (f) {
    case SEBTYPE_FIELD_PLAIN: return Field::Plain;
    case SEBTYPE_FIELD_NUMBER: return Field::Number;
    case SEBTYPE_FIELD_PHONE: return Field::Phone;
    case SEBTYPE_FIELD_PASSWORD: return Field::Password;
    case SEBTYPE_FIELD_TEXT: return Field::Text;
  }
  return Field::Text;
}

inline SebtypeKeys toC(Keys k) {
  switch (k) {
    case Keys::Letters: return SEBTYPE_KEYS_LETTERS;
    case Keys::Symbols: return SEBTYPE_KEYS_SYMBOLS;
    case Keys::NineKey: return SEBTYPE_KEYS_NINE_KEY;
    case Keys::Kana: return SEBTYPE_KEYS_KANA;
  }
  return SEBTYPE_KEYS_KANA;
}

inline Readiness fromC(SebtypeReadiness r) {
  switch (r) {
    case SEBTYPE_READINESS_PREPARING: return Readiness::Preparing;
    case SEBTYPE_READINESS_UNAVAILABLE: return Readiness::Unavailable;
    case SEBTYPE_READINESS_READY: return Readiness::Ready;
  }
  return Readiness::Ready;
}

inline SebtypeChineseScheme toC(ChineseScheme s) {
  return s == ChineseScheme::Wubi86 ? SEBTYPE_SCHEME_WUBI86 : SEBTYPE_SCHEME_PINYIN;
}

inline ChineseScheme fromC(SebtypeChineseScheme s) {
  return s == SEBTYPE_SCHEME_WUBI86 ? ChineseScheme::Wubi86 : ChineseScheme::Pinyin;
}

inline SebtypeKey toC(const Key &k) {
  return SebtypeKey{k.sym, k.mods, k.release, k.x, k.y, k.repeat};
}

inline std::string takeString(SebtypeString s) {
  std::string out;
  if (s.data && s.len > 0) out.assign(s.data, s.len);
  sebtype_string_free(s);
  return out;
}

inline std::string copyString(const SebtypeString &s) {
  return (s.data && s.len > 0) ? std::string(s.data, s.len) : std::string{};
}

inline Edit fromC(const SebtypeEdit &e) {
  return Edit{e.delete_before, e.delete_after, e.cursor, e.recompose, e.compose_before, e.compose_after};
}

inline Preedit takePreedit(SebtypePreedit p) {
  Preedit out;
  out.cursor = p.cursor;
  out.segments.reserve(p.len);
  for (size_t i = 0; i < p.len; ++i) {
    out.segments.push_back(Segment{copyString(p.segments[i].text), p.segments[i].underline, p.segments[i].highlight});
  }
  sebtype_preedit_free(p);
  return out;
}

inline std::vector<Candidate> takeCandidateList(SebtypeCandidateList list) {
  std::vector<Candidate> out;
  out.reserve(list.len);
  for (size_t i = 0; i < list.len; ++i) {
    out.push_back(Candidate{copyString(list.items[i].text), copyString(list.items[i].comment), list.items[i].learned,
                            list.items[i].sentence, list.items[i].partial});
  }
  sebtype_candidate_list_free(list);
  return out;
}

inline Page takePage(SebtypePage p) {
  Page out;
  out.cursor = p.cursor;
  out.hasPrev = p.has_prev;
  out.hasNext = p.has_next;
  out.items.reserve(p.items_len);
  for (size_t i = 0; i < p.items_len; ++i) {
    out.items.push_back(Candidate{copyString(p.items[i].text), copyString(p.items[i].comment), p.items[i].learned,
                                  p.items[i].sentence, p.items[i].partial});
  }
  out.labels.reserve(p.labels_len);
  for (size_t i = 0; i < p.labels_len; ++i) {
    out.labels.push_back(copyString(p.labels[i]));
  }
  sebtype_page_free(p);
  return out;
}

inline std::vector<MenuItem> takeMenu(SebtypeMenu m) {
  std::vector<MenuItem> out;
  out.reserve(m.len);
  for (size_t i = 0; i < m.len; ++i) {
    MenuItem item;
    switch (m.items[i].kind) {
      case SEBTYPE_MENU_LANGUAGE: item.kind = MenuItem::Language; break;
      case SEBTYPE_MENU_SWITCH: item.kind = MenuItem::Switch; break;
      case SEBTYPE_MENU_SEPARATOR: item.kind = MenuItem::Separator; break;
    }
    item.label = copyString(m.items[i].label);
    item.icon = copyString(m.items[i].icon);
    item.checked = m.items[i].checked;
    item.lang = fromC(m.items[i].lang);
    out.push_back(std::move(item));
  }
  sebtype_menu_free(m);
  return out;
}

inline int8_t optBoolToC(const std::optional<bool> &v) {
  if (!v.has_value()) return -1;
  return *v ? 1 : 0;
}

inline std::optional<bool> optBoolFromC(int8_t v) {
  if (v < 0) return std::nullopt;
  return v != 0;
}

inline void invokeReady(void *ud) noexcept {
  try {
    if (auto *fn = static_cast<std::function<void()> *>(ud)) (*fn)();
  } catch (...) {
  }
}

inline void dropReady(void *ud) noexcept {
  try {
    delete static_cast<std::function<void()> *>(ud);
  } catch (...) {
  }
}

inline void invokeChore(void *ud) noexcept {
  try {
    if (auto *fn = static_cast<std::function<void()> *>(ud)) (*fn)();
  } catch (...) {
  }
}

inline void dropChore(void *ud) noexcept {
  try {
    delete static_cast<std::function<void()> *>(ud);
  } catch (...) {
  }
}

}  // namespace detail

inline const char *langId(Lang lang) { return sebtype_lang_id(detail::toC(lang)); }
inline std::string langName(Lang lang) { return sebtype_lang_name(detail::toC(lang)); }
inline const char *chineseSchemeId(ChineseScheme scheme) { return sebtype_chinese_scheme_id(detail::toC(scheme)); }
inline Lang systemLanguage() { return detail::fromC(sebtype_system_language()); }

namespace keycap {
inline uint32_t base(std::string_view icon) { return sebtype_keycap_base(icon.data(), icon.size()); }
}  // namespace keycap

struct RecentContext {
  static std::string utf8Tail(std::string_view text, size_t maxBytes) {
    return detail::takeString(sebtype_utf8_tail(text.data(), text.size(), maxBytes));
  }
};

struct Settings {
  std::vector<Lang> languages{Lang::English, Lang::Chinese, Lang::Japanese};
  std::optional<bool> traditional, fullWidthPunctuation, emoji;
  uint16_t fuzzyPinyin = 0;
  ChineseScheme chineseScheme = ChineseScheme::Pinyin;
  std::optional<bool> halfWidthSpace;
  bool pinyinRow = true;
  int pageSize = 6;
  bool learning = true;
  bool commitOnSwitch = true;
  bool autocorrect = true;
  bool doubleSpacePeriod = false;

  SebtypeSettings toC() const {
    SebtypeSettings s = sebtype_settings_default();
    s.languages_len = languages.size() < 3 ? languages.size() : 3;
    for (size_t i = 0; i < s.languages_len; ++i) s.languages[i] = detail::toC(languages[i]);
    s.traditional = detail::optBoolToC(traditional);
    s.full_width_punctuation = detail::optBoolToC(fullWidthPunctuation);
    s.emoji = detail::optBoolToC(emoji);
    s.fuzzy_pinyin = fuzzyPinyin;
    s.chinese_scheme = detail::toC(chineseScheme);
    s.half_width_space = detail::optBoolToC(halfWidthSpace);
    s.pinyin_row = pinyinRow;
    s.page_size = pageSize;
    s.learning = learning;
    s.commit_on_switch = commitOnSwitch;
    s.autocorrect = autocorrect;
    s.double_space_period = doubleSpacePeriod;
    return s;
  }

  static Settings fromC(const SebtypeSettings &c) {
    Settings s;
    s.languages.clear();
    const size_t n = c.languages_len < 3 ? c.languages_len : 3;
    for (size_t i = 0; i < n; ++i) s.languages.push_back(detail::fromC(c.languages[i]));
    if (s.languages.empty()) s.languages.push_back(Lang::English);
    s.traditional = detail::optBoolFromC(c.traditional);
    s.fullWidthPunctuation = detail::optBoolFromC(c.full_width_punctuation);
    s.emoji = detail::optBoolFromC(c.emoji);
    s.fuzzyPinyin = c.fuzzy_pinyin;
    s.chineseScheme = detail::fromC(c.chinese_scheme);
    s.halfWidthSpace = detail::optBoolFromC(c.half_width_space);
    s.pinyinRow = c.pinyin_row;
    s.pageSize = c.page_size;
    s.learning = c.learning;
    s.commitOnSwitch = c.commit_on_switch;
    s.autocorrect = c.autocorrect;
    s.doubleSpacePeriod = c.double_space_period;
    return s;
  }

  static Settings parse(std::string_view ini) {
    return fromC(sebtype_settings_parse(ini.data(), ini.size()));
  }

  std::string serialize() const {
    const SebtypeSettings c = toC();
    return detail::takeString(sebtype_settings_serialize(&c));
  }
};

// --- Expanded multi-row candidate grid ---

struct ExpandedRow {
  int start = 0;
  int end = 0;
};

struct ExpandedGridCell {
  int row = 0;
  int col = 0;
  int span = 1;
  float left = 0.0f;
  float right = 0.0f;
};

struct ExpandedGridLayout {
  int cols = 1;
  std::vector<float> colLeft;
  std::vector<float> colRight;
  std::vector<ExpandedRow> rows;
  std::vector<ExpandedGridCell> cells;
};

inline ExpandedGridLayout packExpandedGrid(const std::vector<float> &itemWidths, float contentWidth, float digitSlot,
                                           float emWidth, float colGap, int maxRows, int forcedCols = 0) {
  SebtypeExpandedGridLayout raw = sebtype_pack_expanded_grid(
      itemWidths.data(), itemWidths.size(), contentWidth, digitSlot, emWidth, colGap, maxRows, forcedCols);
  ExpandedGridLayout out;
  out.cols = raw.cols;
  if (raw.col_left && raw.cols_len > 0) out.colLeft.assign(raw.col_left, raw.col_left + raw.cols_len);
  if (raw.col_right && raw.cols_len > 0) out.colRight.assign(raw.col_right, raw.col_right + raw.cols_len);
  out.rows.reserve(raw.rows_len);
  for (size_t i = 0; i < raw.rows_len; ++i) out.rows.push_back(ExpandedRow{raw.rows[i].start, raw.rows[i].end});
  out.cells.reserve(raw.cells_len);
  for (size_t i = 0; i < raw.cells_len; ++i) {
    out.cells.push_back(ExpandedGridCell{raw.cells[i].row, raw.cells[i].col, raw.cells[i].span, raw.cells[i].left,
                                         raw.cells[i].right});
  }
  sebtype_expanded_grid_layout_free(raw);
  return out;
}

struct ExpandedGridMetrics {
  int visibleCount = 0;
  int gridCols = 0;
  std::vector<ExpandedRow> rows;
  std::vector<float> cellCenterX;
};

enum class ExpandedPlacement { Keep, First, Last, TopRowNearestX, BottomRowNearestX };

struct ExpandedKeyResult {
  enum class Kind { PassThrough, Swallow, Redraw, FetchPage, SelectGlobal, Collapse };
  Kind kind = Kind::PassThrough;
  int globalIndex = -1;
};

class ExpandedGridState {
 public:
  ExpandedGridState() : handle_(sebtype_expanded_grid_new()) {}
  ~ExpandedGridState() { sebtype_expanded_grid_free(handle_); }
  ExpandedGridState(const ExpandedGridState &) = delete;
  ExpandedGridState &operator=(const ExpandedGridState &) = delete;
  ExpandedGridState(ExpandedGridState &&other) noexcept : handle_(std::exchange(other.handle_, nullptr)) {}
  ExpandedGridState &operator=(ExpandedGridState &&other) noexcept {
    if (this != &other) {
      sebtype_expanded_grid_free(handle_);
      handle_ = std::exchange(other.handle_, nullptr);
    }
    return *this;
  }

  bool active() const { return sebtype_expanded_grid_active(handle_); }
  bool hasSwallowed() const { return sebtype_expanded_grid_has_swallowed(handle_); }
  int pageStart() const { return sebtype_expanded_grid_page_start(handle_); }
  int fetchCount() const { return sebtype_expanded_grid_fetch_count(handle_); }
  int cursor() const { return sebtype_expanded_grid_cursor(handle_); }
  int globalCursor() const { return sebtype_expanded_grid_global_cursor(handle_); }
  float lockedWidth() const { return sebtype_expanded_grid_locked_width(handle_); }
  int forcedCols() const { return sebtype_expanded_grid_forced_cols(handle_); }
  ExpandedPlacement placement() const {
    switch (sebtype_expanded_grid_placement(handle_)) {
      case SEBTYPE_EXPANDED_FIRST: return ExpandedPlacement::First;
      case SEBTYPE_EXPANDED_LAST: return ExpandedPlacement::Last;
      case SEBTYPE_EXPANDED_TOP_ROW_NEAREST_X: return ExpandedPlacement::TopRowNearestX;
      case SEBTYPE_EXPANDED_BOTTOM_ROW_NEAREST_X: return ExpandedPlacement::BottomRowNearestX;
      case SEBTYPE_EXPANDED_KEEP: return ExpandedPlacement::Keep;
    }
    return ExpandedPlacement::Keep;
  }
  bool hasPrev() const { return sebtype_expanded_grid_has_prev(handle_); }
  bool hasNext(int visibleCount) const { return sebtype_expanded_grid_has_next(handle_, visibleCount); }

  void enter(int collapsedPageStart, int collapsedHighlighted, float collapsedWidth) {
    sebtype_expanded_grid_enter(handle_, collapsedPageStart, collapsedHighlighted, collapsedWidth);
  }
  void collapse(bool keepSwallow = true) { sebtype_expanded_grid_collapse(handle_, keepSwallow); }
  void clearSwallowed() { sebtype_expanded_grid_clear_swallowed(handle_); }
  void setLockedWidth(float width) { sebtype_expanded_grid_set_locked_width(handle_, width); }
  void setFetchResult(int fetchedCount, bool hasMoreAfterFetch) {
    sebtype_expanded_grid_set_fetch_result(handle_, fetchedCount, hasMoreAfterFetch);
  }

  int applyMetrics(const ExpandedGridMetrics &m) {
    std::vector<SebtypeExpandedRow> rows;
    rows.reserve(m.rows.size());
    for (const auto &r : m.rows) rows.push_back(SebtypeExpandedRow{r.start, r.end});
    const SebtypeExpandedGridMetricsView view{m.visibleCount, m.gridCols, rows.data(), rows.size(),
                                              m.cellCenterX.data(), m.cellCenterX.size()};
    return sebtype_expanded_grid_apply_metrics(handle_, &view);
  }

  bool needsBackwardAlign(int visibleCount) const {
    return sebtype_expanded_grid_needs_backward_align(handle_, visibleCount);
  }
  int alignBackwardTrim(int visibleCount) { return sebtype_expanded_grid_align_backward_trim(handle_, visibleCount); }
  bool pageNext(int visibleCount, int currentCols = 0) {
    return sebtype_expanded_grid_page_next(handle_, visibleCount, currentCols);
  }
  bool pagePrev(int visibleCount, int fallbackStep) {
    return sebtype_expanded_grid_page_prev(handle_, visibleCount, fallbackStep);
  }

  ExpandedKeyResult handleKey(const Key &k, const ExpandedGridMetrics &m, int fallbackStep) {
    std::vector<SebtypeExpandedRow> rows;
    rows.reserve(m.rows.size());
    for (const auto &r : m.rows) rows.push_back(SebtypeExpandedRow{r.start, r.end});
    const SebtypeExpandedGridMetricsView view{m.visibleCount, m.gridCols, rows.data(), rows.size(),
                                              m.cellCenterX.data(), m.cellCenterX.size()};
    const SebtypeExpandedKeyResult res = sebtype_expanded_grid_handle_key(handle_, detail::toC(k), &view, fallbackStep);
    ExpandedKeyResult out;
    out.globalIndex = res.global_index;
    switch (res.kind) {
      case SEBTYPE_EXPANDED_KEY_SWALLOW: out.kind = ExpandedKeyResult::Kind::Swallow; break;
      case SEBTYPE_EXPANDED_KEY_REDRAW: out.kind = ExpandedKeyResult::Kind::Redraw; break;
      case SEBTYPE_EXPANDED_KEY_FETCH_PAGE: out.kind = ExpandedKeyResult::Kind::FetchPage; break;
      case SEBTYPE_EXPANDED_KEY_SELECT_GLOBAL: out.kind = ExpandedKeyResult::Kind::SelectGlobal; break;
      case SEBTYPE_EXPANDED_KEY_COLLAPSE: out.kind = ExpandedKeyResult::Kind::Collapse; break;
      case SEBTYPE_EXPANDED_KEY_PASS_THROUGH: out.kind = ExpandedKeyResult::Kind::PassThrough; break;
    }
    return out;
  }

 private:
  SebtypeExpandedGrid *handle_ = nullptr;
};

// --- Engine construction & handles ---

class EngineHandle {
 public:
  EngineHandle() = default;
  explicit EngineHandle(SebtypeEngine *raw) : raw_(raw) {}
  EngineHandle(std::nullptr_t) : raw_(nullptr) {}
  ~EngineHandle() { sebtype_engine_free(raw_); }

  EngineHandle(const EngineHandle &) = delete;
  EngineHandle &operator=(const EngineHandle &) = delete;
  EngineHandle(EngineHandle &&other) noexcept : raw_(std::exchange(other.raw_, nullptr)) {}
  EngineHandle &operator=(EngineHandle &&other) noexcept {
    if (this != &other) {
      sebtype_engine_free(raw_);
      raw_ = std::exchange(other.raw_, nullptr);
    }
    return *this;
  }

  explicit operator bool() const { return raw_ != nullptr; }
  SebtypeEngine *get() const { return raw_; }
  SebtypeEngine *release() { return std::exchange(raw_, nullptr); }

  void forget() { sebtype_engine_forget(raw_); }
  std::string forgetError() const { return detail::takeString(sebtype_engine_forget_error(raw_)); }

 private:
  SebtypeEngine *raw_ = nullptr;
};

struct PinyinPaths {
  std::string dictFile;
  int64_t dictOffset = 0;
  int64_t dictLength = 0;
  std::string userDir;
  bool touch = false;
};

struct ChineseModelPaths {
  std::string model;
  int threads = 1;
  std::chrono::milliseconds rankDelay{0};
  bool synchronous = false;
  int beam = 0;
  std::string readings;
  bool nextWords = true;
  bool fieldText = true;
  bool polling = true;
  int scoreCount = 0;
  int maxGenSyllables = 0;
  int64_t modelOffset = 0;
  int64_t modelLength = 0;
};

struct WubiPaths {
  std::string dictFile;
  int64_t dictOffset = 0;
  int64_t dictLength = 0;
  std::string userDir;
  EngineHandle pinyinFallback;
  std::string lmModelPath;
  int lmThreads = 1;
  bool lmPolling = false;
  int64_t lmModelOffset = 0;
  int64_t lmModelLength = 0;
};

struct JapanesePaths {
  std::string dictFile;
  int64_t dictOffset = 0;
  int64_t dictLength = 0;
  std::string userDir;
  std::string legacyMozcDir;
  bool touch = false;
};

struct JapaneseModelPaths {
  std::string model;
  int threads = 1;
  std::chrono::milliseconds rankDelay{0};
  bool synchronous = false;
  bool requireModel = false;
  bool nextWords = true;
  bool fieldText = true;
  bool polling = true;
  int beam = 0;
  int scoreCount = 0;
  int64_t modelOffset = 0;
  int64_t modelLength = 0;
};

inline EngineHandle makePinyin(const PinyinPaths &paths) {
  const SebtypePinyinConfig cfg{paths.dictFile.c_str(), paths.dictOffset, paths.dictLength, paths.userDir.c_str(),
                                paths.touch};
  return EngineHandle(sebtype_engine_new_pinyin(&cfg));
}

inline EngineHandle withChineseModel(EngineHandle base, const ChineseModelPaths &paths, std::function<void()> ready) {
  const SebtypeChineseModelConfig cfg{
      paths.model.c_str(),
      paths.threads,
      static_cast<uint32_t>(paths.rankDelay.count() > 0 ? paths.rankDelay.count() : 0),
      paths.synchronous,
      paths.beam,
      paths.readings.c_str(),
      paths.nextWords,
      paths.fieldText,
      paths.polling,
      paths.scoreCount,
      paths.maxGenSyllables,
      paths.modelOffset,
      paths.modelLength,
  };
  auto *cb = ready ? new std::function<void()>(std::move(ready)) : nullptr;
  return EngineHandle(sebtype_engine_with_chinese_model(
      base.release(), &cfg, cb ? &detail::invokeReady : nullptr, cb, cb ? &detail::dropReady : nullptr));
}

inline EngineHandle makeWubi(WubiPaths paths) {
  const SebtypeWubiConfig cfg{
      paths.dictFile.c_str(),
      paths.dictOffset,
      paths.dictLength,
      paths.userDir.c_str(),
      paths.lmModelPath.c_str(),
      paths.lmThreads,
      paths.lmPolling,
      paths.lmModelOffset,
      paths.lmModelLength,
  };
  return EngineHandle(sebtype_engine_new_wubi(&cfg, paths.pinyinFallback.release()));
}

inline EngineHandle makeJapanese(const JapanesePaths &paths) {
  const SebtypeJapaneseConfig cfg{paths.dictFile.c_str(), paths.dictOffset, paths.dictLength, paths.userDir.c_str(),
                                  paths.legacyMozcDir.c_str(), paths.touch};
  return EngineHandle(sebtype_engine_new_japanese(&cfg));
}

inline EngineHandle withJapaneseModel(EngineHandle base, const JapaneseModelPaths &paths, std::function<void()> ready) {
  const SebtypeJapaneseModelConfig cfg{
      paths.model.c_str(),
      paths.threads,
      static_cast<uint32_t>(paths.rankDelay.count() > 0 ? paths.rankDelay.count() : 0),
      paths.synchronous,
      paths.requireModel,
      paths.nextWords,
      paths.fieldText,
      paths.polling,
      paths.beam,
      paths.scoreCount,
      paths.modelOffset,
      paths.modelLength,
  };
  auto *cb = ready ? new std::function<void()>(std::move(ready)) : nullptr;
  return EngineHandle(sebtype_engine_with_japanese_model(
      base.release(), &cfg, cb ? &detail::invokeReady : nullptr, cb, cb ? &detail::dropReady : nullptr));
}

inline EngineHandle makeStubEngine() { return EngineHandle(sebtype_engine_new_stub()); }

// Non-owning proxy to an engine owned by Core (no raw Rust borrows across FFI).
class Engine {
 public:
  Engine(SebtypeCore *core, Lang lang) : core_(core), lang_(detail::toC(lang)) {}

  bool composing() { return sebtype_core_engine_composing(core_, lang_); }
  Preedit preedit() { return detail::takePreedit(sebtype_core_engine_preedit(core_, lang_)); }
  Page page() { return detail::takePage(sebtype_core_engine_page(core_, lang_)); }
  std::string aux() { return detail::takeString(sebtype_core_engine_aux(core_, lang_)); }
  std::string unfinished() { return detail::takeString(sebtype_core_engine_unfinished(core_, lang_)); }
  bool listComing() { return sebtype_core_engine_list_coming(core_, lang_); }
  bool busy() { return sebtype_core_engine_busy(core_, lang_); }
  bool available() { return sebtype_core_engine_available(core_, lang_); }
  bool latin() { return sebtype_core_engine_latin(core_, lang_); }
  bool alternate() { return sebtype_core_engine_alternate(core_, lang_); }
  void save() { sebtype_core_engine_save(core_, lang_); }
  void deploy() { sebtype_core_engine_deploy(core_, lang_); }
  void forget() { sebtype_core_engine_forget(core_, lang_); }
  std::string forgetError() const { return detail::takeString(sebtype_core_engine_forget_error(core_, lang_)); }

 private:
  SebtypeCore *core_;
  SebtypeLang lang_;
};

class Core {
 public:
  using EngineFactory = std::function<EngineHandle(Lang)>;

  enum class Chore { Deploy, ReloadJapanese, Save };
  static constexpr std::chrono::seconds kIdle{5};

  explicit Core(EngineFactory factory, Settings settings = {}) {
    auto *fn = factory ? new EngineFactory(std::move(factory)) : nullptr;
    const SebtypeSettings cSettings = settings.toC();
    handle_ = sebtype_core_new(fn ? &invokeFactory : nullptr, fn, fn ? &dropFactory : nullptr, &cSettings);
    cachedSettings_ = Settings::fromC(sebtype_core_settings(handle_));
    initProxies();
  }

  ~Core() { sebtype_core_free(handle_); }

  Core(const Core &) = delete;
  Core &operator=(const Core &) = delete;

  bool key(const Key &k) { return sebtype_core_key(handle_, detail::toC(k)); }

  Lang language() const { return detail::fromC(sebtype_core_language(handle_)); }
  void selectLanguage(Lang lang) { sebtype_core_select_language(handle_, detail::toC(lang)); }
  void toggleLanguage() { sebtype_core_toggle_language(handle_); }

  void focusApp(const std::string &app, bool preserveShift = false) {
    sebtype_core_focus_app(handle_, app.data(), app.size(), preserveShift);
  }
  void rebindApp(const std::string &app) { sebtype_core_rebind_app(handle_, app.data(), app.size()); }
  void forgetApp(const std::string &app) { sebtype_core_forget_app(handle_, app.data(), app.size()); }

  void setScope(const std::string &scope, bool named = true) {
    sebtype_core_set_scope(handle_, scope.data(), scope.size(), named);
  }
  std::string activeScope() const { return detail::takeString(sebtype_core_active_scope(handle_)); }
  void clearRecentContext() { sebtype_core_clear_recent_context(handle_); }
  void forget() { sebtype_core_forget(handle_); }
  void forget(Lang lang) { sebtype_core_forget_lang(handle_, detail::toC(lang)); }

  void endLatin(Lang lang) { sebtype_core_end_latin(handle_, detail::toC(lang)); }
  void cancelShift() { sebtype_core_cancel_shift(handle_); }
  void setCapsLock(bool on) { sebtype_core_set_caps_lock(handle_, on); }
  bool capsLock() const { return sebtype_core_caps_lock(handle_); }

  const Settings &settings() const { return cachedSettings_; }
  void setSettings(Settings settings) {
    const SebtypeSettings c = settings.toC();
    sebtype_core_set_settings(handle_, &c);
    cachedSettings_ = Settings::fromC(sebtype_core_settings(handle_));
  }

  std::string takeCommit() { return detail::takeString(sebtype_core_take_commit(handle_)); }
  Preedit preedit() { return detail::takePreedit(sebtype_core_preedit(handle_)); }
  Page page() { return detail::takePage(sebtype_core_page(handle_)); }
  std::string aux() { return detail::takeString(sebtype_core_aux(handle_)); }
  void select(int indexOnPage) { sebtype_core_select(handle_, indexOnPage); }
  void changePage(bool next) { sebtype_core_change_page(handle_, next); }

  void focusOut() { sebtype_core_focus_out(handle_); }
  void clear() { sebtype_core_clear(handle_); }
  std::string unfinished() { return detail::takeString(sebtype_core_unfinished(handle_)); }
  void flush() { sebtype_core_flush(handle_); }
  void flushInput() { sebtype_core_flush_input(handle_); }

  std::vector<Candidate> candidates(int max) {
    return detail::takeCandidateList(sebtype_core_candidates(handle_, max));
  }
  std::vector<Candidate> candidateWindow(int offset, int maxCount, bool &hasMore) {
    bool more = false;
    auto list = detail::takeCandidateList(sebtype_core_candidate_window(handle_, offset, maxCount, &more));
    hasMore = more;
    return list;
  }
  int pageSize() { return sebtype_core_page_size(handle_); }
  int highlighted() { return sebtype_core_highlighted(handle_); }
  bool settle() { return sebtype_core_settle(handle_); }
  void selectCandidate(int index) { sebtype_core_select_candidate(handle_, index); }
  void selectExpandedCandidate(int index) { sebtype_core_select_expanded_candidate(handle_, index); }
  void highlightCandidate(int index) { sebtype_core_highlight_candidate(handle_, index); }

  void setField(Field field, bool learning) { sebtype_core_set_field(handle_, detail::toC(field), learning); }
  Field field() const { return detail::fromC(sebtype_core_field(handle_)); }
  bool fieldLearning() const { return sebtype_core_field_learning(handle_); }
  Edit takeEdit() { return detail::fromC(sebtype_core_take_edit(handle_)); }
  void moveCursor(int chars) { sebtype_core_move_cursor(handle_, chars); }
  void setKeys(Keys keys, bool landscape) { sebtype_core_set_keys(handle_, detail::toC(keys), landscape); }
  void setContext(const std::string &before, const std::string &after = {}, bool selection = false) {
    sebtype_core_set_context(handle_, before.data(), before.size(), after.data(), after.size(), selection);
  }
  bool undo() { return sebtype_core_undo(handle_); }

  void stop(Lang lang) { sebtype_core_stop(handle_, detail::toC(lang)); }
  void trim() { sebtype_core_trim(handle_); }

  void whenIdle(Chore chore, std::function<void()> work) {
    SebtypeChore cChore = SEBTYPE_CHORE_SAVE;
    switch (chore) {
      case Chore::Deploy: cChore = SEBTYPE_CHORE_DEPLOY; break;
      case Chore::ReloadJapanese: cChore = SEBTYPE_CHORE_RELOAD_JAPANESE; break;
      case Chore::Save: cChore = SEBTYPE_CHORE_SAVE; break;
    }
    auto *cb = work ? new std::function<void()>(std::move(work)) : nullptr;
    sebtype_core_when_idle(handle_, cChore, cb ? &detail::invokeChore : nullptr, cb, cb ? &detail::dropChore : nullptr);
  }
  bool runChores() { return sebtype_core_run_chores(handle_); }
  bool choresWait() const { return sebtype_core_chores_wait(handle_); }

  bool latin() { return sebtype_core_latin(handle_); }
  bool alternate() { return sebtype_core_alternate(handle_); }
  void setAlternate(bool on) { sebtype_core_set_alternate(handle_, on); }

  std::string icon() { return detail::takeString(sebtype_core_icon(handle_)); }
  std::string icon(Lang lang) { return detail::takeString(sebtype_core_icon_for(handle_, detail::toC(lang))); }
  Readiness readiness() { return detail::fromC(sebtype_core_readiness(handle_)); }

  std::vector<MenuItem> menu() { return detail::takeMenu(sebtype_core_menu(handle_)); }
  void activate(const MenuItem &item) {
    SebtypeMenuItemKind kind = SEBTYPE_MENU_SEPARATOR;
    switch (item.kind) {
      case MenuItem::Language: kind = SEBTYPE_MENU_LANGUAGE; break;
      case MenuItem::Switch: kind = SEBTYPE_MENU_SWITCH; break;
      case MenuItem::Separator: kind = SEBTYPE_MENU_SEPARATOR; break;
    }
    sebtype_core_activate(handle_, kind, detail::toC(item.lang));
  }

  std::string takeNotice(bool compact) { return detail::takeString(sebtype_core_take_notice(handle_, compact)); }
  void announce() { sebtype_core_announce(handle_); }
  void setUiLanguage(Lang lang) { sebtype_core_set_ui_language(handle_, detail::toC(lang)); }

  Engine *engine(Lang lang) {
    if (!sebtype_core_ensure_engine(handle_, detail::toC(lang))) return nullptr;
    return &proxies_[static_cast<size_t>(lang)];
  }

  Engine *running(Lang lang) {
    if (!sebtype_core_has_running_engine(handle_, detail::toC(lang))) return nullptr;
    return &proxies_[static_cast<size_t>(lang)];
  }

  void forEachEngine(const std::function<void(Engine &)> &fn) {
    if (!fn) return;
    for (Lang l : {Lang::English, Lang::Chinese, Lang::Japanese}) {
      if (Engine *e = running(l)) fn(*e);
    }
  }

  void saveAll() { sebtype_core_save_all(handle_); }
  void deployAll() { sebtype_core_deploy_all(handle_); }

 private:
  void initProxies() {
    proxies_[0] = Engine(handle_, Lang::English);
    proxies_[1] = Engine(handle_, Lang::Chinese);
    proxies_[2] = Engine(handle_, Lang::Japanese);
  }

  static SebtypeEngine *invokeFactory(SebtypeLang lang, void *ud) noexcept {
    try {
      if (auto *fn = static_cast<EngineFactory *>(ud)) {
        return (*fn)(detail::fromC(lang)).release();
      }
    } catch (...) {
    }
    return nullptr;
  }

  static void dropFactory(void *ud) noexcept {
    try {
      delete static_cast<EngineFactory *>(ud);
    } catch (...) {
    }
  }

  SebtypeCore *handle_ = nullptr;
  Settings cachedSettings_;
  Engine proxies_[3] = {
      Engine(nullptr, Lang::English),
      Engine(nullptr, Lang::Chinese),
      Engine(nullptr, Lang::Japanese),
  };
};

}  // namespace sebtype
