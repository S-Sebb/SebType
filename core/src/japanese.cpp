// SebType core: 日本語 KanaKanjiEngine implementation (makeJapanese). Pure C++20 STL, zero external deps. Apache-2.0, SebType.
#include <sebtype/hosts.h>

#include "ja_dict.h"
#include "ja_internal.h"
#include "ja_lattice.h"
#include "ja_romaji.h"
#include "ja_store.h"

#include <algorithm>
#include <memory>
#include <optional>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

namespace sebtype {

namespace {

using namespace sebtype::ja;

namespace ks {
constexpr uint32_t space = 0x0020;
constexpr uint32_t BackSpace = 0xff08;
constexpr uint32_t Tab = 0xff09;
constexpr uint32_t Return = 0xff0d;
constexpr uint32_t Escape = 0xff1b;
constexpr uint32_t Muhenkan = 0xff22;
constexpr uint32_t Henkan = 0xff23;
constexpr uint32_t Hiragana = 0xff25;
constexpr uint32_t Katakana = 0xff26;
constexpr uint32_t Hiragana_Katakana = 0xff27;
constexpr uint32_t Zenkaku = 0xff28;
constexpr uint32_t Hankaku = 0xff29;
constexpr uint32_t Zenkaku_Hankaku = 0xff2a;
constexpr uint32_t Eisu_toggle = 0xff30;
constexpr uint32_t Kanji_On = 0xff31;
constexpr uint32_t Kanji_Off = 0xff34;
constexpr uint32_t Home = 0xff50;
constexpr uint32_t Left = 0xff51;
constexpr uint32_t Up = 0xff52;
constexpr uint32_t Right = 0xff53;
constexpr uint32_t Down = 0xff54;
constexpr uint32_t Page_Up = 0xff55;
constexpr uint32_t Page_Down = 0xff56;
constexpr uint32_t End = 0xff57;
constexpr uint32_t ISO_Left_Tab = 0xfe20;
constexpr uint32_t KP_Space = 0xff80;
constexpr uint32_t KP_Tab = 0xff89;
constexpr uint32_t KP_Enter = 0xff8d;
constexpr uint32_t KP_Home = 0xff95;
constexpr uint32_t KP_Left = 0xff96;
constexpr uint32_t KP_Up = 0xff97;
constexpr uint32_t KP_Right = 0xff98;
constexpr uint32_t KP_Down = 0xff99;
constexpr uint32_t KP_Page_Up = 0xff9a;
constexpr uint32_t KP_Page_Down = 0xff9b;
constexpr uint32_t KP_End = 0xff9c;
constexpr uint32_t KP_Delete = 0xff9f;
constexpr uint32_t KP_0 = 0xffb0;
constexpr uint32_t KP_9 = 0xffb9;
constexpr uint32_t F2 = 0xffbf;
constexpr uint32_t F6 = 0xffc3;
constexpr uint32_t F7 = 0xffc4;
constexpr uint32_t F8 = 0xffc5;
constexpr uint32_t F9 = 0xffc6;
constexpr uint32_t F10 = 0xffc7;
constexpr uint32_t Delete = 0xffff;
}  // namespace ks

bool isCtrlChar(const Key &k, char lower) {
  if (!(k.mods & mod::Ctrl) || (k.mods & (mod::Alt | mod::Super))) return false;
  return k.sym == static_cast<uint32_t>(lower) || k.sym == static_cast<uint32_t>(lower - 'a' + 'A');
}

bool isPrintableAscii(uint32_t sym) { return sym > 0x20 && sym <= 0x7E; }

int digitOf(uint32_t sym) {
  if (sym >= '0' && sym <= '9') return static_cast<int>(sym - '0');
  if (sym >= ks::KP_0 && sym <= ks::KP_9) return static_cast<int>(sym - ks::KP_0);
  return -1;
}

class JapaneseEngine final : public Engine, public ja::ModelBridge {
 public:
  explicit JapaneseEngine(const JapanesePaths &paths) : touch_(paths.touch) {
    if (!paths.dictFile.empty()) {
      dict_.openFile(paths.dictFile, paths.dictOffset, paths.dictLength);
    }
    store_.init(paths.userDir, paths.legacyMozcDir, &dict_);
    if (auto hw = store_.migratedHalfWidthSpace(); hw.has_value()) {
      halfWidthSpace_ = *hw;
    }
    romajiTable_.loadFromDict(&dict_, touch_);
    romaji_.init(&romajiTable_, touch_);
    lattice_.init(&dict_, touch_);
  }

  ~JapaneseEngine() override { store_.save(); }

  bool available() override { return dict_.valid(); }

  void warm() override { dict_.warm(); }

  bool key(const Key &k) override {
    if (k.release || !dict_.valid()) return false;
    if (k.mods & mod::Super) return false;

    const std::string before = std::exchange(before_, {});
    const bool hadSelection = std::exchange(selection_, false);

    if (touch_) return handleTouchKey(k);
    return handlePcKey(k, hadSelection ? std::string{} : before);
  }

  std::string takeCommit() override { return std::exchange(commit_, {}); }
  Edit takeEdit() override { return std::exchange(edit_, {}); }

  Preedit preedit() override {
    Preedit p;
    if (state_ == State::Precomposition) return p;
    if (state_ == State::Composition || state_ == State::Prediction) {
      int curByte = 0;
      std::string text = romaji_.displayText(&curByte);
      if (state_ == State::Prediction && predCursor_ >= 0 &&
          static_cast<size_t>(predCursor_) < suggestions_.size()) {
        text = suggestions_[static_cast<size_t>(predCursor_)].text;
        curByte = static_cast<int>(text.size());
      }
      if (!text.empty()) {
        p.segments.push_back({std::move(text), /*underline=*/true, /*highlight=*/false});
        p.cursor = curByte;
      }
      return p;
    }
    // Conversion state: multi-segment preedit with focused segment highlighted.
    int curByte = 0;
    for (size_t i = 0; i < segments_.size(); ++i) {
      const bool hi = (i == focusedSeg_);
      if (hi) curByte = static_cast<int>(p.text().size());
      p.segments.push_back({segments_[i].surface, /*underline=*/!hi, /*highlight=*/hi});
    }
    p.cursor = curByte;
    return p;
  }

  std::string aux() override {
    if (touch_) return {};
    if (state_ == State::Conversion && windowVisible_ && focusedSeg_ < segments_.size()) {
      ensureSegmentCandidates(focusedSeg_);
      const auto &seg = segments_[focusedSeg_];
      if (!seg.candidates.empty()) {
        const int idx = std::clamp(seg.selectedIndex, 0, static_cast<int>(seg.candidates.size()) - 1);
        const std::string count = std::to_string(idx + 1) + "/" + std::to_string(seg.candidates.size());
        return seg.raw.empty() ? count : seg.raw + "  " + count;
      }
    }
    if (state_ == State::Prediction && !suggestions_.empty()) {
      const int idx = std::clamp(predCursor_, 0, static_cast<int>(suggestions_.size()) - 1);
      const std::string count = std::to_string(idx + 1) + "/" + std::to_string(suggestions_.size());
      const std::string raw = romaji_.rawAscii();
      return raw.empty() ? count : raw + "  " + count;
    }
    if (state_ == State::Composition && !suggestions_.empty()) {
      return romaji_.rawAscii();
    }
    return {};
  }

  bool composing() override { return state_ != State::Precomposition; }

  std::string input() override { return romaji_.reading(true); }

  void flush() override {
    if (state_ == State::Conversion) {
      commitConversion();
    } else if (state_ == State::Prediction && predCursor_ >= 0 &&
               static_cast<size_t>(predCursor_) < suggestions_.size()) {
      commitCandidate(suggestions_[static_cast<size_t>(predCursor_)]);
    } else if (state_ == State::Composition) {
      romaji_.finalizePending();
      const std::string text = romaji_.displayText();
      if (!text.empty()) commitPlain(text, romaji_.reading(true));
      resetComposition();
    }
  }

  void flushInput() override {
    if (state_ == State::Precomposition) return;
    const std::string raw = romaji_.rawAscii();
    if (!raw.empty()) commit_ += raw;
    resetComposition();
    undoSnapshot_.reset();
  }

  void clear() override {
    resetComposition();
    undoSnapshot_.reset();
    lastCommittedSurface_.clear();
    lastCommittedRid_ = 0;
    lastCommittedEntryId_ = UINT32_MAX;
    lastCommittedFromOwnCommit_ = false;
    lastSyncedBefore_.clear();
    hasSyncedBefore_ = false;
    if (touch_) touchList_.clear();
  }

  int pageSize() override { return pageSize_; }

  std::string label(int indexOnPage) override {
    return std::to_string((indexOnPage + 1) % 10) + ". ";
  }

  Page page() override {
    Page p;
    if (touch_) return p;
    const std::vector<JaCandidate> *list = nullptr;
    int selected = -1;
    bool showNumbers = false;

    if (state_ == State::Conversion && windowVisible_ && focusedSeg_ < segments_.size()) {
      ensureSegmentCandidates(focusedSeg_);
      list = &segments_[focusedSeg_].candidates;
      selected = segments_[focusedSeg_].selectedIndex;
      showNumbers = true;
    } else if ((state_ == State::Prediction || state_ == State::Composition) && !suggestions_.empty()) {
      list = &suggestions_;
      selected = std::clamp(predCursor_, 0, static_cast<int>(suggestions_.size()) - 1);
      showNumbers = (state_ == State::Prediction) ||
                    (romaji_.mode() != InputMode::HalfAlnum && romaji_.mode() != InputMode::FullAlnum &&
                     !romaji_.inLatinRun());
    }

    if (!list || list->empty()) return p;
    const int ps = std::max(pageSize_, 1);
    const int cur = selected >= 0 ? std::min(selected, static_cast<int>(list->size()) - 1) : 0;
    const int pageStart = (cur / ps) * ps;
    const int pageEnd = std::min<int>(pageStart + ps, static_cast<int>(list->size()));
    p.hasPrev = pageStart > 0;
    p.hasNext = pageEnd < static_cast<int>(list->size());
    p.cursor = selected >= 0 ? (cur - pageStart) : -1;

    for (int i = pageStart; i < pageEnd; ++i) {
      const auto &c = (*list)[static_cast<size_t>(i)];
      Candidate item;
      item.text = c.text;
      if (!c.description.empty()) item.comment = "[" + c.description + "]";
      item.learned = c.learned || c.myWord;
      p.items.push_back(std::move(item));
      if (showNumbers) p.labels.push_back(label(i - pageStart));
    }
    return p;
  }

  void select(int indexOnPage) override {
    if (touch_ || indexOnPage < 0) return;
    const int ps = std::max(pageSize_, 1);
    if (state_ == State::Conversion && focusedSeg_ < segments_.size()) {
      ensureSegmentCandidates(focusedSeg_);
      auto &seg = segments_[focusedSeg_];
      const int pageStart = (seg.selectedIndex / ps) * ps;
      const int idx = pageStart + indexOnPage;
      if (idx >= 0 && idx < static_cast<int>(seg.candidates.size())) {
        seg.selectedIndex = idx;
        applySelectedCandidateToSegment(focusedSeg_);
        if (segments_.size() == 1) {
          const int8_t coff = touch_ ? seg.candidates[static_cast<size_t>(idx)].cursorOffset : 0;
          commitConversion(coff);
        }
      }
      return;
    }
    if ((state_ == State::Prediction || state_ == State::Composition) && !suggestions_.empty()) {
      const int cur = std::max(predCursor_, 0);
      const int pageStart = (cur / ps) * ps;
      const int idx = pageStart + indexOnPage;
      if (idx >= 0 && idx < static_cast<int>(suggestions_.size())) {
        commitCandidate(suggestions_[static_cast<size_t>(idx)]);
      }
    }
  }

  void changePage(bool next) override {
    if (touch_) return;
    const int ps = std::max(pageSize_, 1);
    if (state_ == State::Conversion && focusedSeg_ < segments_.size()) {
      ensureSegmentCandidates(focusedSeg_);
      auto &seg = segments_[focusedSeg_];
      if (seg.candidates.empty()) return;
      windowVisible_ = true;
      const int n = static_cast<int>(seg.candidates.size());
      const int curPage = seg.selectedIndex / ps;
      const int maxPage = (n - 1) / ps;
      const int nextPage = next ? (curPage < maxPage ? curPage + 1 : 0) : (curPage > 0 ? curPage - 1 : maxPage);
      seg.selectedIndex = std::min(nextPage * ps, n - 1);
      applySelectedCandidateToSegment(focusedSeg_);
    } else if ((state_ == State::Prediction || state_ == State::Composition) && !suggestions_.empty()) {
      const int n = static_cast<int>(suggestions_.size());
      const int cur = std::max(predCursor_, 0);
      const int curPage = cur / ps;
      const int maxPage = (n - 1) / ps;
      const int nextPage = next ? (curPage < maxPage ? curPage + 1 : 0) : (curPage > 0 ? curPage - 1 : maxPage);
      predCursor_ = std::min(nextPage * ps, n - 1);
    }
  }

  std::vector<Candidate> candidates(int max) override {
    std::vector<Candidate> out;
    if (max <= 0) return out;
    const auto &src = touch_ ? touchList_
                             : (state_ == State::Conversion && focusedSeg_ < segments_.size()
                                    ? (ensureSegmentCandidates(focusedSeg_), segments_[focusedSeg_].candidates)
                                    : suggestions_);
    const size_t n = std::min<size_t>(src.size(), static_cast<size_t>(max));
    out.reserve(n);
    for (size_t i = 0; i < n; ++i) {
      Candidate c;
      c.text = src[i].text;
      c.comment = src[i].description;
      c.learned = src[i].learned || src[i].myWord;
      out.push_back(std::move(c));
    }
    return out;
  }

  int highlighted() override {
    if (touch_) {
      if (state_ == State::Conversion && focusedSeg_ < segments_.size()) return segments_[focusedSeg_].selectedIndex;
      return -1;
    }
    if (state_ == State::Conversion && windowVisible_ && focusedSeg_ < segments_.size())
      return segments_[focusedSeg_].selectedIndex;
    if (state_ == State::Prediction) return predCursor_;
    if (state_ == State::Composition && !suggestions_.empty())
      return std::clamp(predCursor_, 0, static_cast<int>(suggestions_.size()) - 1);
    return -1;
  }

  void selectAt(int index) override {
    if (index < 0) return;
    if (touch_) {
      if (state_ == State::Conversion && focusedSeg_ < segments_.size()) {
        ensureSegmentCandidates(focusedSeg_);
        auto &seg = segments_[focusedSeg_];
        if (static_cast<size_t>(index) >= seg.candidates.size()) return;
        seg.selectedIndex = index;
        applySelectedCandidateToSegment(focusedSeg_);
        if (segments_.size() == 1) {
          const int8_t coff = seg.candidates[static_cast<size_t>(index)].cursorOffset;
          commitConversion(coff);
          touchList_ = lattice_.nextWords(lastCommittedSurface_, lastCommittedRid_, &store_, 20, lastCommittedEntryId_);
        } else if (focusedSeg_ == 0) {
          commitFirstSegmentOnly();
          refreshTouchConversionList();
        } else {
          commitConversion();
          touchList_ = lattice_.nextWords(lastCommittedSurface_, lastCommittedRid_, &store_, 20, lastCommittedEntryId_);
        }
        return;
      }
      if (static_cast<size_t>(index) >= touchList_.size()) return;
      const JaCandidate chosen = touchList_[static_cast<size_t>(index)];
      commitTouchCandidate(chosen);
      return;
    }
    if (state_ == State::Conversion && focusedSeg_ < segments_.size()) {
      ensureSegmentCandidates(focusedSeg_);
      auto &seg = segments_[focusedSeg_];
      if (static_cast<size_t>(index) < seg.candidates.size()) {
        seg.selectedIndex = index;
        applySelectedCandidateToSegment(focusedSeg_);
      }
    } else if (static_cast<size_t>(index) < suggestions_.size()) {
      commitCandidate(suggestions_[static_cast<size_t>(index)]);
    }
  }

  void selectExpanded(int index) override {
    if (touch_ || index < 0) return;
    if (state_ == State::Conversion && focusedSeg_ < segments_.size()) {
      ensureSegmentCandidates(focusedSeg_);
      auto &seg = segments_[focusedSeg_];
      if (static_cast<size_t>(index) >= seg.candidates.size()) return;
      seg.selectedIndex = index;
      applySelectedCandidateToSegment(focusedSeg_);
      if (segments_.size() == 1) {
        commitConversion(0);
      }
      return;
    }
    if ((state_ == State::Prediction || state_ == State::Composition) &&
        static_cast<size_t>(index) < suggestions_.size()) {
      commitCandidate(suggestions_[static_cast<size_t>(index)]);
    }
  }

  void highlightAt(int index) override {
    if (touch_ || index < 0) return;
    if (state_ == State::Conversion && focusedSeg_ < segments_.size()) {
      ensureSegmentCandidates(focusedSeg_);
      auto &seg = segments_[focusedSeg_];
      if (static_cast<size_t>(index) < seg.candidates.size()) {
        windowVisible_ = true;
        seg.selectedIndex = index;
        applySelectedCandidateToSegment(focusedSeg_);
      }
    } else if ((state_ == State::Prediction || state_ == State::Composition) &&
               static_cast<size_t>(index) < suggestions_.size()) {
      predCursor_ = index;
    }
  }

  bool latin() override { return direct_; }
  void setLatin(bool on) override {
    if (direct_ == on) return;
    if (on && state_ != State::Precomposition) flush();
    direct_ = on;
  }

  bool alternate() override { return isKatakanaMode(); }
  void setAlternate(bool on) override {
    const bool prevAlt = alternate();
    if (touch_) {
      katakanaMode_ = on;
      if (keys_ == Keys::Kana) {
        romaji_.setMode(on ? InputMode::FullKatakana : InputMode::Hiragana);
      }
    } else {
      direct_ = false;
      romaji_.setMode(on ? InputMode::FullKatakana : InputMode::Hiragana);
    }
    if (prevAlt != alternate()) refreshAfterModeChange();
  }

  void setField(Field field) override {
    field_ = field;
    if (field == Field::Password) {
      before_.clear();
      clear();
    }
  }
  void setKeys(Keys keys, bool /*landscape*/) override {
    keys_ = keys;
    if (touch_) {
      if (keys_ == Keys::Kana) {
        romaji_.setMode(katakanaMode_ ? InputMode::FullKatakana : InputMode::Hiragana);
      } else {
        romaji_.setMode(InputMode::HalfAlnum);
      }
    }
  }

  void setContext(const std::string &before, const std::string & /*after*/, bool selection) override {
    before_ = (field_ == Field::Password) ? std::string{} : before;
    selection_ = (field_ != Field::Password) && selection;
    syncPrevContextFromBefore();
  }

  void moveCursor(int chars) override {
    if (state_ == State::Composition) {
      romaji_.moveCursorTo(chars > 0 ? static_cast<size_t>(chars) : 0);
      refreshSuggestions();
    }
  }

  bool undo() override { return performUndo(/*checkContext=*/false, ""); }

  void applySettings(const Settings &s, bool learning) override {
    learning_ = learning;
    pageSize_ = std::clamp(s.pageSize, 1, 10);
    if (s.halfWidthSpace.has_value()) halfWidthSpace_ = *s.halfWidthSpace;
  }

  void forget() override {
    clear();
    before_.clear();
    store_.forget();
  }
  std::string forgetError() const override { return store_.forgetError(); }

  void reload() override {
    clear();
    store_.reload();
  }

  void deploy() override { store_.reload(); }
  void save() override { store_.save(); }

  void learn(const std::string &code, const std::string &text) override {
    if (!learning_ || noHistory_ || code.empty() || text.empty()) return;
    store_.learn(code, text, true);
  }

  // --- ja::ModelBridge implementation ---
  bool isTouch() const override { return touch_; }
  bool inConversion() const override { return state_ == State::Conversion; }
  bool inPrediction() const override { return state_ == State::Prediction; }
  bool isNoHistory() const override { return noHistory_; }
  bool isForcedModeTransform() const override { return forcedModeTransform_; }
  bool hasPendingRomaji() const override { return !romaji_.pending().empty(); }
  std::string pendingRomaji() const override { return romaji_.pending(); }

  std::string lmTypedInput() const override {
    // Trailing single 'n' finalizes to 'ん' (matching reading(true) & pack.py); other pending ASCII
    // consonants stay as trailing ASCII (matching pack.py's partial-romaji-tail format: にほんg -> 日本語).
    if (romaji_.pending() == "n") return romaji_.reading(true);
    std::string out = romaji_.reading(false);
    if (!romaji_.pending().empty()) out += romaji_.pending();
    return out;
  }

  std::string fullReading() const override { return romaji_.reading(true); }
  std::string rawAscii() const override { return romaji_.rawAscii(); }
  std::string lastCommittedSurface() const override { return lastCommittedSurface_; }

  std::vector<RankedConversion> nBestConversions(int k) const override {
    const std::string read = romaji_.reading(true);
    if (read.empty() || k <= 0) return {};
    const bool kata = isKatakanaMode();
    const ja::PrevContext prev = prevCtx();
    const bool useCache = (read == lastNBestReading_ && noHistory_ == lastNBestNoHistory_ &&
                           kata == lastNBestKatakana_ && prev.rid == lastNBestPrevRid_ &&
                           prev.entryId == lastNBestPrevEntryId_ && prev.surface == lastNBestPrevSurface_ &&
                           !lastNBest_.empty() && k <= lastNBestK_);
    auto nbest = useCache ? lastNBest_ : lattice_.convertNBest(read, &store_, !noHistory_, k, kata, prev);
    std::vector<RankedConversion> out;
    out.reserve(std::min<size_t>(nbest.size(), static_cast<size_t>(k)));
    for (size_t i = 0; i < nbest.size() && static_cast<int>(i) < k; ++i) {
      auto &cr = nbest[i];
      RankedConversion rc;
      for (const auto &seg : cr.segments) rc.text += seg.surface;
      rc.segments = std::move(cr.segments);
      rc.totalCost = cr.totalCost;
      rc.learned = cr.learned;
      rc.myWord = cr.myWord;
      rc.hasFallback = cr.hasFallback;
      out.push_back(std::move(rc));
    }
    return out;
  }

  std::vector<JaCandidate> currentBaseList(int max) const override {
    if (max <= 0) return {};
    const auto &src = touch_ ? touchList_ : suggestions_;
    const size_t n = std::min<size_t>(src.size(), static_cast<size_t>(max));
    return std::vector<JaCandidate>(src.begin(), src.begin() + static_cast<ptrdiff_t>(n));
  }

  void applyConversionResult(std::vector<BunsetsuSegment> segments,
                             std::vector<std::string> firstSegBoost) override {
    if (state_ != State::Conversion || segments.empty()) return;
    segments_ = std::move(segments);
    for (auto &seg : segments_) {
      seg.raw = romaji_.rawSlice(seg.startChar, seg.endChar);
      seg.candidatesBuilt = false;
      seg.selectedIndex = 0;
    }
    focusedSeg_ = 0;
    firstSegBoost_ = std::move(firstSegBoost);
    f9Cycle_ = 0;
    f10Cycle_ = 0;
    if (windowVisible_ && !segments_.empty()) ensureSegmentCandidates(focusedSeg_);
  }

  void applyGeneratedConversion(std::string surface, std::vector<std::string> firstSegBoost) override {
    if (state_ != State::Conversion || surface.empty()) return;
    const std::string read = romaji_.reading(true);
    BunsetsuSegment seg;
    seg.startChar = 0;
    seg.endChar = romaji_.atomCount();
    seg.reading = read;
    seg.raw = romaji_.rawAscii();
    seg.surface = std::move(surface);
    seg.lid = dict_.valid() ? dict_.lookupUserPos(kPosNoun).lid : 1;
    seg.rid = seg.lid;
    segments_.clear();
    segments_.push_back(std::move(seg));
    focusedSeg_ = 0;
    firstSegBoost_ = std::move(firstSegBoost);
    f9Cycle_ = 0;
    f10Cycle_ = 0;
    if (windowVisible_ && !segments_.empty()) ensureSegmentCandidates(focusedSeg_);
  }

  void commitLmCandidate(const std::string &reading, const std::string &surface, bool recordLearn) override {
    JaCandidate cand;
    cand.text = surface;
    cand.reading = reading;
    const bool savedNoHistory = noHistory_;
    if (!recordLearn) noHistory_ = true;
    if (touch_) {
      commitTouchCandidate(cand);
    } else {
      commitCandidate(cand);
    }
    noHistory_ = savedNoHistory;
  }

 private:
  enum class State { Precomposition, Composition, Conversion, Prediction };

  struct UndoSnapshot {
    std::string committedText;
    int deleteBefore = 0;
    int deleteAfter = 0;
    RomajiBuffer::Snapshot romaji;
    std::vector<BunsetsuSegment> segments;
    size_t focusedSeg = 0;
    int predCursor = -1;
    State prevState = State::Composition;
    bool katakanaMode = false;
    std::string prevLastCommittedSurface;
    uint16_t prevLastCommittedRid = 0;
    uint32_t prevLastCommittedEntryId = UINT32_MAX;
    bool prevLastCommittedFromOwnCommit = false;
    std::vector<JaStore::LearnUndoRecord> learnedRecords;
    std::vector<JaStore::TransitionUndoRecord> transitionRecords;
  };

  // --- Helpers ---

  bool isKatakanaMode() const {
    if (touch_) return katakanaMode_;
    return romaji_.mode() == InputMode::FullKatakana || romaji_.mode() == InputMode::HalfKatakana;
  }

  void resetComposition() {
    romaji_.clear();
    segments_.clear();
    suggestions_.clear();
    focusedSeg_ = 0;
    predCursor_ = -1;
    windowVisible_ = false;
    noHistory_ = false;
    forcedModeTransform_ = false;
    firstSegBoost_.clear();
    lastNBestReading_.clear();
    lastNBestNoHistory_ = false;
    lastNBestKatakana_ = false;
    lastNBestPrevRid_ = 0;
    lastNBestPrevEntryId_ = UINT32_MAX;
    lastNBestPrevSurface_.clear();
    lastNBest_.clear();
    lastNBestK_ = 0;
    f9Cycle_ = 0;
    f10Cycle_ = 0;
    state_ = State::Precomposition;
  }

  bool performUndo(bool checkContext, std::string_view before) {
    if (!undoSnapshot_.has_value()) return false;
    if (checkContext && !before.ends_with(undoSnapshot_->committedText)) return false;
    const UndoSnapshot snap = std::move(*undoSnapshot_);
    undoSnapshot_.reset();

    // Roll back any history entries learned by the undone commit before refreshing suggestions/candidates.
    store_.rollbackLearn(snap.learnedRecords, snap.transitionRecords);
    lastCommittedSurface_ = snap.prevLastCommittedSurface;
    lastCommittedRid_ = snap.prevLastCommittedRid;
    lastCommittedEntryId_ = snap.prevLastCommittedEntryId;
    lastCommittedFromOwnCommit_ = snap.prevLastCommittedFromOwnCommit;
    hasSyncedBefore_ = false;

    edit_.deleteBefore = snap.deleteBefore;
    edit_.deleteAfter = snap.deleteAfter;
    romaji_.restore(snap.romaji);
    segments_ = snap.segments;
    for (auto &seg : segments_) seg.candidatesBuilt = false;
    focusedSeg_ = snap.focusedSeg;
    state_ = snap.prevState;
    windowVisible_ = (!touch_ && state_ == State::Conversion);
    const bool modeChanged = (snap.katakanaMode != isKatakanaMode());
    if (state_ == State::Conversion && modeChanged) {
      lastNBestReading_.clear();
      lastNBest_.clear();
      lastNBestK_ = 0;
      enterConversion(noHistory_);
    } else if (state_ == State::Composition || state_ == State::Prediction) {
      refreshSuggestions();
      if (state_ == State::Prediction) {
        if (suggestions_.empty()) {
          state_ = State::Composition;
          predCursor_ = -1;
        } else {
          predCursor_ = modeChanged ? 0
                                    : std::clamp(snap.predCursor >= 0 ? snap.predCursor : 0, 0,
                                                 static_cast<int>(suggestions_.size()) - 1);
        }
      }
    }
    if (touch_) {
      if (state_ == State::Conversion) refreshTouchConversionList();
      else refreshTouchList();
    }
    return true;
  }

  UndoSnapshot makeUndoSnapshot(const std::string &committedText, State prevState, int8_t cursorOffset = 0) const {
    UndoSnapshot snap;
    snap.committedText = committedText;
    const int totalChars = static_cast<int>(utf8CharCount(committedText));
    const int afterChars = cursorOffset < 0 ? std::clamp(static_cast<int>(-cursorOffset), 0, totalChars) : 0;
    snap.deleteBefore = totalChars - afterChars;
    snap.deleteAfter = afterChars;
    snap.romaji = romaji_.snapshot();
    snap.segments = segments_;
    snap.focusedSeg = focusedSeg_;
    snap.predCursor = predCursor_;
    snap.prevState = prevState;
    snap.katakanaMode = isKatakanaMode();
    snap.prevLastCommittedSurface = lastCommittedSurface_;
    snap.prevLastCommittedRid = lastCommittedRid_;
    snap.prevLastCommittedEntryId = lastCommittedEntryId_;
    snap.prevLastCommittedFromOwnCommit = lastCommittedFromOwnCommit_;
    return snap;
  }

  void commitPlain(const std::string &text, const std::string &reading) {
    UndoSnapshot snap = makeUndoSnapshot(text, state_);
    commit_ += text;
    if (!noHistory_ && !reading.empty() && text != reading && learning_) {
      JaStore::LearnUndoRecord lr;
      store_.learn(reading, text, true, &lr);
      snap.learnedRecords.push_back(std::move(lr));
    }
    if (!noHistory_ && !lastCommittedSurface_.empty() && learning_ &&
        !endsWithSentencePunct(lastCommittedSurface_) && !endsWithSentencePunct(text)) {
      JaStore::TransitionUndoRecord tr;
      store_.learnTransition(lastCommittedSurface_, text, true, &tr);
      snap.transitionRecords.push_back(std::move(tr));
    }
    if (!text.empty()) undoSnapshot_ = std::move(snap);
    if (endsWithSentencePunct(text)) {
      lastCommittedSurface_.clear();
      lastCommittedFromOwnCommit_ = false;
    } else {
      lastCommittedSurface_ = text;
      lastCommittedFromOwnCommit_ = !text.empty();
    }
    lastCommittedRid_ = 0;
    lastCommittedEntryId_ = UINT32_MAX;
    hasSyncedBefore_ = false;
  }

  void commitCandidate(const JaCandidate &cand) {
    UndoSnapshot snap = makeUndoSnapshot(cand.text, state_, touch_ ? cand.cursorOffset : 0);
    commit_ += cand.text;
    if (!noHistory_ && learning_) {
      const std::string r = !cand.reading.empty() ? cand.reading : romaji_.reading(true);
      if (!r.empty()) {
        JaStore::LearnUndoRecord lr;
        store_.learn(r, cand.text, true, &lr);
        snap.learnedRecords.push_back(std::move(lr));
      }
      if (!lastCommittedSurface_.empty()) {
        JaStore::TransitionUndoRecord tr;
        store_.learnTransition(lastCommittedSurface_, cand.text, true, &tr);
        snap.transitionRecords.push_back(std::move(tr));
      }
    }
    if (!cand.text.empty()) undoSnapshot_ = std::move(snap);
    lastCommittedSurface_ = cand.text;
    lastCommittedRid_ = cand.rid;
    lastCommittedEntryId_ = cand.entryId;
    lastCommittedFromOwnCommit_ = !cand.text.empty();
    hasSyncedBefore_ = false;
    resetComposition();
  }

  void commitTouchCandidate(const JaCandidate &cand) {
    const bool hadComposition = !romaji_.empty();
    UndoSnapshot snap =
        makeUndoSnapshot(cand.text, hadComposition ? State::Composition : State::Precomposition, cand.cursorOffset);
    commit_ += cand.text;
    if (cand.cursorOffset != 0) edit_.cursor = cand.cursorOffset;

    if (!noHistory_ && learning_) {
      const std::string r = !cand.reading.empty() ? cand.reading : romaji_.reading(true);
      if (!r.empty()) {
        JaStore::LearnUndoRecord lr;
        store_.learn(r, cand.text, true, &lr);
        snap.learnedRecords.push_back(std::move(lr));
      }
      if (!lastCommittedSurface_.empty()) {
        JaStore::TransitionUndoRecord tr;
        store_.learnTransition(lastCommittedSurface_, cand.text, true, &tr);
        snap.transitionRecords.push_back(std::move(tr));
      }
    }
    if (!cand.text.empty()) undoSnapshot_ = std::move(snap);
    lastCommittedSurface_ = cand.text;
    lastCommittedRid_ = cand.rid;
    lastCommittedEntryId_ = cand.entryId;
    lastCommittedFromOwnCommit_ = !cand.text.empty();
    hasSyncedBefore_ = false;
    resetComposition();
    // Immediately populate zero-query next-word suggestions!
    touchList_ = lattice_.nextWords(lastCommittedSurface_, lastCommittedRid_, &store_, 20, lastCommittedEntryId_);
  }

  void commitConversion(int8_t cursorOffset = 0) {
    const int8_t effCursorOffset = touch_ ? cursorOffset : 0;
    std::string fullText;
    std::string fullReading;
    for (const auto &seg : segments_) {
      fullText += seg.surface;
      fullReading += seg.reading;
    }
    UndoSnapshot snap = makeUndoSnapshot(fullText, State::Conversion, effCursorOffset);
    commit_ += fullText;
    if (effCursorOffset != 0) edit_.cursor = effCursorOffset;
    if (!noHistory_ && learning_) {
      std::string prevSurf = lastCommittedSurface_;
      for (const auto &seg : segments_) {
        if (!seg.reading.empty() && !seg.surface.empty()) {
          JaStore::LearnUndoRecord lr;
          store_.learn(seg.reading, seg.surface, true, &lr);
          snap.learnedRecords.push_back(std::move(lr));
        }
        if (!prevSurf.empty() && !seg.surface.empty()) {
          JaStore::TransitionUndoRecord tr;
          store_.learnTransition(prevSurf, seg.surface, true, &tr);
          snap.transitionRecords.push_back(std::move(tr));
        }
        prevSurf = seg.surface;
      }
      if (segments_.size() > 1 && !fullReading.empty()) {
        JaStore::LearnUndoRecord lr;
        store_.learn(fullReading, fullText, true, &lr);
        snap.learnedRecords.push_back(std::move(lr));
      }
    }
    if (!fullText.empty()) undoSnapshot_ = std::move(snap);
    if (!segments_.empty()) {
      lastCommittedSurface_ = segments_.back().surface;
      lastCommittedRid_ = segments_.back().rid;
      lastCommittedEntryId_ = segments_.back().entryId;
      lastCommittedFromOwnCommit_ = !lastCommittedSurface_.empty();
      hasSyncedBefore_ = false;
    }
    resetComposition();
  }

  void commitFirstSegmentOnly() {
    if (segments_.empty()) return;
    if (segments_.size() == 1) {
      commitConversion();
      return;
    }
    const BunsetsuSegment seg0 = segments_.front();
    // Preserve pre-commit undo snapshot before mutating romaji_ and segments_.
    UndoSnapshot snap = makeUndoSnapshot(seg0.surface, State::Conversion);
    commit_ += seg0.surface;
    if (!noHistory_ && learning_) {
      if (!seg0.reading.empty()) {
        JaStore::LearnUndoRecord lr;
        store_.learn(seg0.reading, seg0.surface, true, &lr);
        snap.learnedRecords.push_back(std::move(lr));
      }
      if (!lastCommittedSurface_.empty()) {
        JaStore::TransitionUndoRecord tr;
        store_.learnTransition(lastCommittedSurface_, seg0.surface, true, &tr);
        snap.transitionRecords.push_back(std::move(tr));
      }
    }
    if (!seg0.surface.empty()) undoSnapshot_ = std::move(snap);
    lastCommittedSurface_ = seg0.surface;
    lastCommittedRid_ = seg0.rid;
    lastCommittedEntryId_ = seg0.entryId;
    lastCommittedFromOwnCommit_ = !seg0.surface.empty();
    hasSyncedBefore_ = false;

    const size_t dropChars = seg0.endChar - seg0.startChar;
    romaji_.dropPrefixAtoms(dropChars);
    segments_.erase(segments_.begin());
    for (auto &s : segments_) {
      s.startChar -= dropChars;
      s.endChar -= dropChars;
    }
    focusedSeg_ = focusedSeg_ > 0 ? focusedSeg_ - 1 : 0;
    if (focusedSeg_ >= segments_.size()) focusedSeg_ = 0;
    windowVisible_ = !touch_;
  }

  static bool isSentenceEndCp(char32_t cp) {
    return cp == 0x3002 || cp == 0xFF01 || cp == 0xFF1F || cp == '!' || cp == '?' || cp == '.' || cp == ',' ||
           cp == '\n' || cp == '\r';
  }

  static bool endsWithSentencePunct(std::string_view s) {
    if (s.empty()) return true;
    char32_t last = 0;
    for (size_t pos = 0; pos < s.size();) last = ja::nextCodepoint(s, pos);
    return isSentenceEndCp(last);
  }

  ja::PrevContext prevCtx() const {
    if (field_ == Field::Password) return {};
    if (lastCommittedSurface_.empty() && lastCommittedRid_ == 0 && lastCommittedEntryId_ == UINT32_MAX) return {};
    if (!lastCommittedSurface_.empty() && endsWithSentencePunct(lastCommittedSurface_)) return {};
    return {lastCommittedRid_, lastCommittedEntryId_, lastCommittedSurface_};
  }

  void clearLastNBest() {
    lastNBestReading_.clear();
    lastNBestPrevRid_ = 0;
    lastNBestPrevEntryId_ = UINT32_MAX;
    lastNBestPrevSurface_.clear();
    lastNBest_.clear();
    lastNBestK_ = 0;
  }

  static bool isKanjiCp(char32_t cp) {
    return (cp >= 0x4E00 && cp <= 0x9FFF) || (cp >= 0x3400 && cp <= 0x4DBF) ||
           (cp >= 0xF900 && cp <= 0xFAFF) || cp == 0x3005;
  }

  static bool isStandaloneParticle(char32_t cp) {
    return cp == U'は' || cp == U'が' || cp == U'を' || cp == U'に' || cp == U'で' || cp == U'と' ||
           cp == U'へ' || cp == U'の' || cp == U'も' || cp == U'や' || cp == U'か';
  }

  void refreshForContextChange() {
    clearLastNBest();
    if (state_ == State::Conversion && !segments_.empty()) {
      segments_[0].candidatesBuilt = false;
    }
    if (touch_) {
      if (state_ == State::Conversion) {
        refreshTouchConversionList();
      } else if (state_ == State::Precomposition || state_ == State::Composition) {
        refreshTouchList();
      }
    } else if (state_ == State::Composition || state_ == State::Prediction) {
      const bool wasPrediction = (state_ == State::Prediction);
      refreshSuggestions();
      if (wasPrediction) {
        if (suggestions_.empty()) {
          state_ = State::Composition;
          predCursor_ = -1;
        } else {
          state_ = State::Prediction;
          predCursor_ = 0;
        }
      }
    }
  }

  void syncPrevContextFromBefore() {
    const std::string oldSurface = lastCommittedSurface_;
    const uint16_t oldRid = lastCommittedRid_;
    const uint32_t oldEntryId = lastCommittedEntryId_;

    auto finish = [&]() {
      if (lastCommittedSurface_ != oldSurface || lastCommittedRid_ != oldRid ||
          lastCommittedEntryId_ != oldEntryId) {
        refreshForContextChange();
      }
    };

    const bool sameBefore = hasSyncedBefore_ && (before_ == lastSyncedBefore_);
    lastSyncedBefore_ = before_;
    hasSyncedBefore_ = true;

    if (before_.empty() || endsWithSentencePunct(before_)) {
      lastCommittedSurface_.clear();
      lastCommittedRid_ = 0;
      lastCommittedEntryId_ = UINT32_MAX;
      lastCommittedFromOwnCommit_ = false;
      finish();
      return;
    }
    if (sameBefore) {
      return;
    }
    if (lastCommittedFromOwnCommit_ && !lastCommittedSurface_.empty() && before_.ends_with(lastCommittedSurface_)) {
      bool attachedToStem = false;
      if (before_.size() > lastCommittedSurface_.size()) {
        size_t prevStart = before_.size() - lastCommittedSurface_.size() - 1;
        while (prevStart > 0 && (static_cast<unsigned char>(before_[prevStart]) & 0xC0u) == 0x80u) --prevStart;
        size_t p = prevStart;
        const char32_t prevCp = ja::nextCodepoint(before_, p);
        size_t s = 0;
        const char32_t firstSurfCp = ja::nextCodepoint(lastCommittedSurface_, s);
        const bool singleCharHira = (s == lastCommittedSurface_.size()) && ja::isHiragana(firstSurfCp);
        if (singleCharHira && (isKanjiCp(prevCp) || ja::isKatakana(prevCp)) && !isStandaloneParticle(firstSurfCp)) {
          attachedToStem = true;
        }
      }
      if (!attachedToStem) return;
    }
    lastCommittedSurface_.clear();
    lastCommittedRid_ = 0;
    lastCommittedEntryId_ = UINT32_MAX;
    lastCommittedFromOwnCommit_ = false;

    // Extract up to 4 trailing non-punctuation/non-whitespace codepoints from before_ for O(1) lookup.
    size_t tailStart = before_.size() > 32 ? (before_.size() - 32) : 0;
    while (tailStart < before_.size() && (static_cast<unsigned char>(before_[tailStart]) & 0xC0u) == 0x80u) {
      ++tailStart;
    }
    const std::string_view tail = std::string_view(before_).substr(tailStart);
    std::vector<size_t> charOffs;
    std::vector<char32_t> cps;
    for (size_t pos = 0; pos < tail.size();) {
      charOffs.push_back(pos);
      cps.push_back(ja::nextCodepoint(tail, pos));
    }
    charOffs.push_back(tail.size());
    if (cps.empty()) {
      finish();
      return;
    }

    auto isSep = [](char32_t cp) {
      return isSentenceEndCp(cp) || cp == ' ' || cp == '\t' || cp == 0x3000 || cp == 0x3001;
    };

    // 1. Check JaStore transitions for longest trailing 1..4 char suffix (works for both Kanji and Kana).
    size_t tokenCount = 0;
    while (tokenCount < 4 && tokenCount < cps.size() && !isSep(cps[cps.size() - 1 - tokenCount])) ++tokenCount;
    for (size_t len = tokenCount; len >= 1; --len) {
      const size_t startIdx = cps.size() - len;
      const std::string_view cand = tail.substr(charOffs[startIdx]);
      if (!store_.lookupNext(cand, 1).empty()) {
        lastCommittedSurface_.assign(cand);
        break;
      }
    }

    // 2. Resolve trailing 1..4 hiragana particle/word via ja.dict TRIE for POS rid + BIGR entryId.
    // Avoid slicing Katakana loanwords (e.g. スカイツリー -> リー) or Kanji okurigana (e.g. 好き -> き).
    if (!dict_.valid()) {
      finish();
      return;
    }
    size_t hiraCount = 0;
    while (hiraCount < cps.size() && ja::isHiragana(cps[cps.size() - 1 - hiraCount])) ++hiraCount;
    const size_t maxLen = std::min<size_t>(hiraCount, 4);
    for (size_t len = maxLen; len >= 1; --len) {
      const size_t startIdx = cps.size() - len;
      const bool hasBefore = startIdx > 0;
      const char32_t beforeCp = hasBefore ? cps[startIdx - 1] : 0;
      // When taking a proper suffix of a longer hiragana run, or a 1-char hiragana attached to Kanji,
      // only accept standalone postpositional particles so verb/adj okurigana (e.g. 好き -> き) or
      // adverb tails (e.g. まったく -> く) are never misread as independent words.
      if (len == 1) {
        if (hasBefore && (isKanjiCp(beforeCp) || ja::isHiragana(beforeCp)) && !isStandaloneParticle(cps.back())) {
          continue;
        }
      } else if (len < hiraCount) {
        // Don't arbitrarily chop 2..4 chars off the middle of a longer hiragana span.
        continue;
      }
      const std::string_view suf = tail.substr(charOffs[startIdx]);
      std::vector<uint8_t> ids;
      if (!ja::encodeReading(suf, ids) || ids.empty()) continue;
      uint32_t cur = 0;
      bool ok = true;
      for (uint8_t kid : ids) {
        if (cur & ja::kTrieLeafBit) {
          ok = false;
          break;
        }
        uint32_t nxt = 0;
        if (!dict_.trieStep(cur, kid, nxt)) {
          ok = false;
          break;
        }
        cur = nxt;
      }
      if (!ok) continue;
      uint32_t scratch = 0;
      const auto posts = dict_.postingsFor(cur, scratch);
      const uint16_t nounLid = dict_.lookupUserPos(ja::kPosNoun).lid;
      uint32_t bestRidEid = UINT32_MAX;
      int32_t bestRidScore = 1000000000;
      int32_t bestEntryCost = 1000000000;
      uint32_t bestBigrEid = UINT32_MAX;
      int32_t bestBigrCost = 1000000000;
      for (uint32_t eid : posts) {
        if (dict_.entrySurface(eid, suf) != suf) continue;
        const ja::JaEntry &e = dict_.entry(eid);
        if (e.cost < bestEntryCost) bestEntryCost = e.cost;
        // Ambiguous kana particles (e.g. の/や/て/で/が) share cost=0 across sentence-final and
        // mid-sentence POS IDs; rank by e.cost + conn(rid, noun) so continuation POS wins.
        const int32_t ridScore = e.cost + dict_.connCost(e.rid, nounLid);
        if (ridScore < bestRidScore) {
          bestRidScore = ridScore;
          bestRidEid = eid;
        }
        if (!dict_.bigramsForEntry(eid).empty() && e.cost < bestBigrCost) {
          bestBigrCost = e.cost;
          bestBigrEid = eid;
        }
      }
      if (bestRidEid != UINT32_MAX && bestEntryCost <= 2500) {
        const ja::JaEntry &e = dict_.entry(bestRidEid);
        lastCommittedRid_ = e.rid;
        // ja.dict attaches a surface's bigrams to its first low-cost posting, even when a sibling
        // same-cost entry has the continuation-friendly rid.
        if (bestBigrEid != UINT32_MAX && bestBigrCost <= bestEntryCost + 500) {
          lastCommittedEntryId_ = bestBigrEid;
        } else {
          lastCommittedEntryId_ = bestRidEid;
        }
        if (lastCommittedSurface_.empty()) lastCommittedSurface_.assign(suf);
        break;
      }
    }
    finish();
  }

  void ensureSegmentCandidates(size_t segIdx) {
    if (segIdx >= segments_.size()) return;
    auto &seg = segments_[segIdx];
    if (seg.candidatesBuilt) return;
    const ja::PrevContext prev = segIdx == 0 ? prevCtx() : ja::PrevContext{};
    const uint16_t prevRid = segIdx > 0 ? segments_[segIdx - 1].rid : prev.rid;
    const uint16_t nextLid = segIdx + 1 < segments_.size() ? segments_[segIdx + 1].lid : 0;
    const std::string segRaw = romaji_.rawSlice(seg.startChar, seg.endChar);
    seg.raw = segRaw;
    seg.candidates = lattice_.segmentCandidates(seg.reading, segRaw, prevRid, nextLid, &store_, !noHistory_, 40,
                                                alternate(), prev.entryId, prev.surface, /*capBoundary=*/segIdx == 0);
    // Ensure seg.surface is at index 0 (or find its existing index)
    int found = -1;
    for (int i = 0; i < static_cast<int>(seg.candidates.size()); ++i) {
      if (seg.candidates[static_cast<size_t>(i)].text == seg.surface) {
        found = i;
        break;
      }
    }
    if (found < 0 && !seg.surface.empty()) {
      JaCandidate top;
      top.text = seg.surface;
      top.reading = seg.reading;
      top.entryId = seg.entryId;
      top.lid = seg.lid;
      top.rid = seg.rid;
      seg.candidates.insert(seg.candidates.begin(), std::move(top));
      seg.selectedIndex = 0;
    } else if (found >= 0) {
      // Keep the 1-best surface at index 0 so first Space -> second Space advances cleanly to alternative #2
      if (found > 0) {
        JaCandidate chosen = std::move(seg.candidates[static_cast<size_t>(found)]);
        seg.candidates.erase(seg.candidates.begin() + found);
        seg.candidates.insert(seg.candidates.begin(), std::move(chosen));
      }
      seg.selectedIndex = 0;
    }
    // If withJapaneseModel supplied LM-ranked alternatives for segment 0 (from other high-scoring
    // full-sentence paths sharing the tail, or single-segment LM order), promote them right after index 0.
    if (segIdx == 0 && !firstSegBoost_.empty()) {
      size_t insertPos = 1;
      for (const std::string &alt : firstSegBoost_) {
        if (alt.empty() || alt == seg.surface) continue;
        auto it = std::find_if(seg.candidates.begin() + static_cast<ptrdiff_t>(std::min(insertPos, seg.candidates.size())),
                               seg.candidates.end(),
                               [&](const JaCandidate &c) { return c.text == alt; });
        if (it != seg.candidates.end()) {
          JaCandidate moved = std::move(*it);
          seg.candidates.erase(it);
          seg.candidates.insert(seg.candidates.begin() + static_cast<ptrdiff_t>(insertPos), std::move(moved));
          ++insertPos;
        } else if (insertPos < 16) {
          JaCandidate added;
          added.text = alt;
          added.reading = seg.reading;
          added.lid = seg.lid;
          added.rid = seg.rid;
          seg.candidates.insert(seg.candidates.begin() + static_cast<ptrdiff_t>(insertPos), std::move(added));
          ++insertPos;
        }
      }
    }
    seg.candidatesBuilt = true;
  }

  void applySelectedCandidateToSegment(size_t segIdx) {
    if (segIdx >= segments_.size()) return;
    auto &seg = segments_[segIdx];
    if (seg.selectedIndex >= 0 && static_cast<size_t>(seg.selectedIndex) < seg.candidates.size()) {
      const auto &c = seg.candidates[static_cast<size_t>(seg.selectedIndex)];
      seg.surface = c.text;
      seg.entryId = c.entryId;
      seg.lid = c.lid;
      seg.rid = c.rid;
    }
  }

  void enterConversion(bool withoutHistory) {
    romaji_.finalizePending();
    const std::string read = romaji_.reading(true);
    if (read.empty()) return;
    noHistory_ = withoutHistory;
    const bool kata = alternate();
    const ja::PrevContext prev = prevCtx();
    constexpr int kCachedNBest = 6;
    auto nbest = lattice_.convertNBest(read, &store_, !withoutHistory, kCachedNBest, kata, prev);
    if (nbest.empty() || nbest[0].segments.empty()) return;
    lastNBestReading_ = read;
    lastNBestNoHistory_ = withoutHistory;
    lastNBestKatakana_ = kata;
    lastNBestPrevRid_ = prev.rid;
    lastNBestPrevEntryId_ = prev.entryId;
    lastNBestPrevSurface_.assign(prev.surface);
    lastNBestK_ = kCachedNBest;
    lastNBest_ = std::move(nbest);
    segments_ = lastNBest_[0].segments;
    // Attach exact raw slices from RomajiBuffer
    for (auto &seg : segments_) {
      seg.raw = romaji_.rawSlice(seg.startChar, seg.endChar);
    }
    focusedSeg_ = 0;
    windowVisible_ = !touch_;
    forcedModeTransform_ = false;
    firstSegBoost_.clear();
    f9Cycle_ = 0;
    f10Cycle_ = 0;
    state_ = State::Conversion;
  }

  void refreshSuggestions() {
    suggestions_.clear();
    predCursor_ = -1;
    const std::string read = romaji_.reading(true);
    if (read.empty()) return;
    suggestions_ = lattice_.predict(read, romaji_.rawAscii(), &store_, true, 18, alternate(), prevCtx());
    if (!suggestions_.empty()) predCursor_ = 0;
  }

  void refreshTouchList() {
    const std::string read = romaji_.reading(true);
    if (read.empty()) {
      touchList_ = !lastCommittedSurface_.empty()
                       ? lattice_.nextWords(lastCommittedSurface_, lastCommittedRid_, &store_, 20, lastCommittedEntryId_)
                       : std::vector<JaCandidate>{};
      return;
    }
    touchList_ = lattice_.predict(read, romaji_.rawAscii(), &store_, true, 30, alternate(), prevCtx());
  }

  void refreshAfterModeChange() {
    if (state_ == State::Precomposition) return;
    if (state_ == State::Conversion) {
      const bool wasWindowVisible = windowVisible_;
      lastNBestReading_.clear();
      lastNBest_.clear();
      lastNBestK_ = 0;
      enterConversion(noHistory_);
      windowVisible_ = wasWindowVisible;
      if (windowVisible_ && !segments_.empty()) ensureSegmentCandidates(focusedSeg_);
      if (touch_) refreshTouchConversionList();
      return;
    }
    if (touch_) {
      refreshTouchList();
      return;
    }
    const bool wasPrediction = (state_ == State::Prediction);
    refreshSuggestions();
    if (wasPrediction) {
      if (suggestions_.empty()) {
        state_ = State::Composition;
        predCursor_ = -1;
      } else {
        state_ = State::Prediction;
        predCursor_ = 0;
      }
    }
  }

  void refreshTouchConversionList() {
    if (state_ != State::Conversion || focusedSeg_ >= segments_.size()) {
      refreshTouchList();
      return;
    }
    ensureSegmentCandidates(focusedSeg_);
    touchList_ = segments_[focusedSeg_].candidates;
  }

  void applyModeTransform(int kind) {
    // kind: 6=Hiragana, 7=FullKatakana, 8=HalfWidth, 9=FullAlnum, 10=HalfAlnum
    auto transform = [&](std::string_view read, std::string_view raw) -> std::string {
      switch (kind) {
        case 6: f9Cycle_ = f10Cycle_ = 0; return RomajiBuffer::toHiragana(read);
        case 7: f9Cycle_ = f10Cycle_ = 0; return RomajiBuffer::toFullKatakana(read);
        case 8: f9Cycle_ = f10Cycle_ = 0; return RomajiBuffer::toHalfWidth(read, raw);
        case 9: f10Cycle_ = 0; return RomajiBuffer::toFullAlnum(raw, f9Cycle_++);
        case 10: f9Cycle_ = 0; return RomajiBuffer::toHalfAlnum(raw, f10Cycle_++);
        default: return std::string(read);
      }
    };

    if (state_ == State::Composition || state_ == State::Prediction) {
      romaji_.finalizePending();
      const std::string read = romaji_.reading(true);
      const std::string raw = romaji_.rawAscii();
      if (read.empty()) return;
      BunsetsuSegment seg;
      seg.startChar = 0;
      seg.endChar = romaji_.atomCount();
      seg.reading = read;
      seg.raw = raw;
      seg.surface = transform(read, raw);
      seg.entryId = UINT32_MAX;
      segments_.clear();
      segments_.push_back(std::move(seg));
      focusedSeg_ = 0;
      windowVisible_ = false;
      forcedModeTransform_ = true;
      firstSegBoost_.clear();
      state_ = State::Conversion;
    } else if (state_ == State::Conversion && focusedSeg_ < segments_.size()) {
      auto &seg = segments_[focusedSeg_];
      seg.raw = romaji_.rawSlice(seg.startChar, seg.endChar);
      seg.surface = transform(seg.reading, seg.raw);
      seg.entryId = UINT32_MAX;
      seg.candidatesBuilt = false;
      windowVisible_ = false;
      forcedModeTransform_ = true;
      firstSegBoost_.clear();
    }
  }

  void stepConversionCandidate(int delta) {
    if (focusedSeg_ >= segments_.size()) return;
    ensureSegmentCandidates(focusedSeg_);
    auto &seg = segments_[focusedSeg_];
    if (seg.candidates.empty()) return;
    const int n = static_cast<int>(seg.candidates.size());
    windowVisible_ = true;
    seg.selectedIndex = (seg.selectedIndex + delta % n + n) % n;
    applySelectedCandidateToSegment(focusedSeg_);
    f9Cycle_ = f10Cycle_ = 0;
  }

  void resizeFocusedSegment(int delta) {
    if (state_ != State::Conversion || focusedSeg_ >= segments_.size()) return;
    const std::string fullRead = romaji_.reading(true);
    if (lattice_.resizeSegment(segments_, focusedSeg_, delta, fullRead, &store_, !noHistory_, alternate())) {
      for (auto &seg : segments_) seg.raw = romaji_.rawSlice(seg.startChar, seg.endChar);
      windowVisible_ = !touch_;
      forcedModeTransform_ = true;
      firstSegBoost_.clear();
      f9Cycle_ = f10Cycle_ = 0;
    }
  }

  bool deleteSelectedLearnedCandidate() {
    if (!learning_) return false;
    if (state_ == State::Conversion && focusedSeg_ < segments_.size()) {
      ensureSegmentCandidates(focusedSeg_);
      auto &seg = segments_[focusedSeg_];
      if (seg.selectedIndex >= 0 && static_cast<size_t>(seg.selectedIndex) < seg.candidates.size()) {
        const auto &c = seg.candidates[static_cast<size_t>(seg.selectedIndex)];
        if (store_.removeLearned(seg.reading, c.text)) {
          // Clear stale surface before rebuilding so the deleted entry isn't re-pinned at rank 0.
          seg.surface.clear();
          seg.candidatesBuilt = false;
          ensureSegmentCandidates(focusedSeg_);
          seg.selectedIndex = 0;
          applySelectedCandidateToSegment(focusedSeg_);
          return true;
        }
      }
    } else if (state_ == State::Prediction && predCursor_ >= 0 &&
               static_cast<size_t>(predCursor_) < suggestions_.size()) {
      const auto &c = suggestions_[static_cast<size_t>(predCursor_)];
      const std::string r = !c.reading.empty() ? c.reading : romaji_.reading(true);
      if (store_.removeLearned(r, c.text)) {
        refreshSuggestions();
        if (suggestions_.empty()) state_ = State::Composition;
        else predCursor_ = std::min(predCursor_, static_cast<int>(suggestions_.size()) - 1);
        return true;
      }
    }
    return false;
  }

  // --- PC Key Handling ---

  bool handleModeKey(const Key &k) {
    switch (k.sym) {
      case ks::Hankaku:
      case ks::Zenkaku:
      case ks::Zenkaku_Hankaku:
        if (k.mods & mod::Alt) {
          setAlternate(!alternate());
          return true;
        }
        setLatin(!direct_);
        return true;
      case ks::Kanji_On:
        setLatin(false);
        return true;
      case ks::Kanji_Off:
        setLatin(true);
        return true;
      case ks::Hiragana:
        setAlternate(false);
        return true;
      case ks::Katakana:
        setAlternate(true);
        return true;
      case ks::Hiragana_Katakana:
        setAlternate(romaji_.mode() == InputMode::Hiragana);
        return true;
      case ks::Eisu_toggle:
        if (direct_) {
          setLatin(false);
        } else if (romaji_.mode() == InputMode::HalfAlnum) {
          romaji_.setMode(InputMode::Hiragana);
        } else {
          const bool wasAlt = alternate();
          romaji_.setMode(InputMode::HalfAlnum);
          if (wasAlt != alternate()) refreshAfterModeChange();
        }
        return true;
      default:
        return false;
    }
  }

  bool handlePcKey(const Key &k, const std::string &before) {
    if (handleModeKey(k)) return true;
    if (direct_) return false;

    const bool ctrl = (k.mods & mod::Ctrl) != 0;
    const bool shift = (k.mods & mod::Shift) != 0;
    const bool alt = (k.mods & mod::Alt) != 0;

    // Alt+` in Precomposition switches Hiragana <-> FullKatakana
    if (alt && k.sym == '`' && state_ == State::Precomposition) {
      setAlternate(!alternate());
      return true;
    }
    if (alt) return false;

    // --- Precomposition ---
    if (state_ == State::Precomposition) {
      if (ctrl && k.sym == ks::BackSpace) {
        return performUndo(/*checkContext=*/true, before);
      }
      if (k.sym == ks::space || k.sym == ks::KP_Space) {
        if (ctrl && shift) {
          commit_ += "　";
          return true;
        }
        if (ctrl) {
          commit_ += " ";
          return true;
        }
        const bool useHalf = halfWidthSpace_ || romaji_.mode() == InputMode::HalfAlnum ||
                             romaji_.mode() == InputMode::HalfKatakana;
        if (shift) commit_ += useHalf ? "　" : " ";
        else commit_ += useHalf ? " " : "　";
        return true;
      }
      if (k.sym == ks::Muhenkan) {
        if (shift) romaji_.setMode(romaji_.mode() == InputMode::HalfAlnum ? InputMode::Hiragana : InputMode::HalfAlnum);
        else setAlternate(!alternate());
        return true;
      }
      if (!ctrl && !shift) {
        if (const int d = digitOf(k.sym); d >= 0) {
          undoSnapshot_.reset();
          if (romaji_.mode() == InputMode::FullAlnum) {
            appendUtf8(static_cast<char32_t>(0xFF10 + d), commit_);
          } else {
            commit_.push_back(static_cast<char>('0' + d));
          }
          lastCommittedSurface_.clear();
          lastCommittedRid_ = 0;
          lastCommittedEntryId_ = UINT32_MAX;
          lastCommittedFromOwnCommit_ = false;
          hasSyncedBefore_ = false;
          return true;
        }
      }
      if (!ctrl && isPrintableAscii(k.sym)) {
        undoSnapshot_.reset();
        romaji_.insertChar(k.sym, shift);
        state_ = State::Composition;
        refreshSuggestions();
        return true;
      }
      return false;
    }

    // --- Composition ---
    if (state_ == State::Composition) {
      if (k.sym == ks::F6 || isCtrlChar(k, 'u')) {
        applyModeTransform(6);
        return true;
      }
      if (k.sym == ks::F7 || isCtrlChar(k, 'i')) {
        applyModeTransform(7);
        return true;
      }
      if (k.sym == ks::F8 || isCtrlChar(k, 'o')) {
        applyModeTransform(8);
        return true;
      }
      if (k.sym == ks::F9 || isCtrlChar(k, 'p') || (shift && k.sym == ks::Muhenkan)) {
        applyModeTransform(9);
        return true;
      }
      if (k.sym == ks::F10 || isCtrlChar(k, 't')) {
        applyModeTransform(10);
        return true;
      }
      if (k.sym == ks::Muhenkan) {
        applyModeTransform(romaji_.mode() == InputMode::Hiragana ? 7 : 6);
        return true;
      }
      if (k.sym == ks::F2) {
        enterConversion(/*withoutHistory=*/true);
        return true;
      }
      if (k.sym == ks::space || k.sym == ks::KP_Space || k.sym == ks::Henkan) {
        if (ctrl && shift) {
          flush();
          commit_ += "　";
          return true;
        }
        if (ctrl) {
          flush();
          commit_ += " ";
          return true;
        }
        enterConversion(/*withoutHistory=*/false);
        return true;
      }
      if (k.sym == ks::Page_Down || k.sym == ks::KP_Page_Down) {
        changePage(true);
        return true;
      }
      if (k.sym == ks::Page_Up || k.sym == ks::KP_Page_Up) {
        changePage(false);
        return true;
      }
      if (k.sym == ks::Tab || k.sym == ks::KP_Tab || k.sym == ks::ISO_Left_Tab) {
        if (suggestions_.empty()) refreshSuggestions();
        if (!suggestions_.empty()) {
          const int n = static_cast<int>(suggestions_.size());
          const int cur = std::clamp(predCursor_, 0, n - 1);
          state_ = State::Prediction;
          predCursor_ = (k.sym == ks::ISO_Left_Tab || shift) ? (cur - 1 + n) % n : cur;
          return true;
        }
        enterConversion(false);
        return true;
      }
      if (!ctrl && (k.sym == ks::Down || k.sym == ks::KP_Down)) {
        if (suggestions_.empty()) refreshSuggestions();
        if (!suggestions_.empty()) {
          const int n = static_cast<int>(suggestions_.size());
          const int cur = std::clamp(predCursor_, 0, n - 1);
          state_ = State::Prediction;
          predCursor_ = (cur + 1) % n;
          return true;
        }
        enterConversion(false);
        return true;
      }
      if (!ctrl && (k.sym == ks::Up || k.sym == ks::KP_Up)) {
        if (suggestions_.empty()) refreshSuggestions();
        if (!suggestions_.empty()) {
          const int n = static_cast<int>(suggestions_.size());
          const int cur = std::clamp(predCursor_, 0, n - 1);
          state_ = State::Prediction;
          predCursor_ = (cur - 1 + n) % n;
          return true;
        }
        enterConversion(false);
        return true;
      }
      if (k.sym == ks::Return || k.sym == ks::KP_Enter || isCtrlChar(k, 'm')) {
        if (shift && !suggestions_.empty()) {
          const int cur = std::clamp(predCursor_, 0, static_cast<int>(suggestions_.size()) - 1);
          commitCandidate(suggestions_[static_cast<size_t>(cur)]);
          return true;
        }
        // Deliberately commits raw kana in Composition even though candidate #1 is highlighted (hybrid Japanese UX).
        flush();
        return true;
      }
      if (k.sym == ks::Escape || isCtrlChar(k, 'z')) {
        resetComposition();
        return true;
      }
      if (k.sym == ks::BackSpace || isCtrlChar(k, 'h')) {
        romaji_.backspace();
        if (romaji_.empty()) resetComposition();
        else refreshSuggestions();
        return true;
      }
      if (k.sym == ks::Delete || k.sym == ks::KP_Delete || isCtrlChar(k, 'g')) {
        romaji_.del();
        if (romaji_.empty()) resetComposition();
        else refreshSuggestions();
        return true;
      }
      if (k.sym == ks::Left || k.sym == ks::KP_Left || isCtrlChar(k, 's') || isCtrlChar(k, 'k')) {
        if (ctrl && (k.sym == ks::Left || k.sym == ks::KP_Left)) romaji_.moveCursorHome();
        else romaji_.moveCursorLeft();
        return true;
      }
      if (k.sym == ks::Right || k.sym == ks::KP_Right || isCtrlChar(k, 'd') || isCtrlChar(k, 'l')) {
        if (ctrl && (k.sym == ks::Right || k.sym == ks::KP_Right)) romaji_.moveCursorEnd();
        else romaji_.moveCursorRight();
        return true;
      }
      if (k.sym == ks::Home || k.sym == ks::KP_Home || isCtrlChar(k, 'a') || isCtrlChar(k, 'e') ||
          (ctrl && (k.sym == ks::Up || k.sym == ks::KP_Up))) {
        romaji_.moveCursorHome();
        return true;
      }
      if (k.sym == ks::End || k.sym == ks::KP_End || isCtrlChar(k, 'f') || isCtrlChar(k, 'n') || isCtrlChar(k, 'x') ||
          (ctrl && (k.sym == ks::Down || k.sym == ks::KP_Down))) {
        romaji_.moveCursorEnd();
        return true;
      }
      if (!ctrl && !shift) {
        if (const int d = digitOf(k.sym); d >= 0) {
          if (romaji_.mode() != InputMode::HalfAlnum && romaji_.mode() != InputMode::FullAlnum &&
              !romaji_.inLatinRun()) {
            if (!suggestions_.empty()) {
              const int slot = d == 0 ? 9 : (d - 1);
              if (slot < pageSize_) select(slot);
            }
            return true;
          }
          romaji_.insertChar(static_cast<char32_t>('0' + d), false);
          refreshSuggestions();
          return true;
        }
      }
      if (!ctrl && isPrintableAscii(k.sym)) {
        romaji_.insertChar(k.sym, shift);
        refreshSuggestions();
        return true;
      }
      return true;  // swallow unhandled navigation keys while composing
    }

    // --- Prediction ---
    if (state_ == State::Prediction) {
      if (ctrl && (k.sym == ks::Delete || k.sym == ks::KP_Delete)) {
        deleteSelectedLearnedCandidate();
        return true;
      }
      if (k.sym == ks::F6 || isCtrlChar(k, 'u')) {
        applyModeTransform(6);
        return true;
      }
      if (k.sym == ks::F7 || isCtrlChar(k, 'i')) {
        applyModeTransform(7);
        return true;
      }
      if (k.sym == ks::F8 || isCtrlChar(k, 'o')) {
        applyModeTransform(8);
        return true;
      }
      if (k.sym == ks::F9 || isCtrlChar(k, 'p') || (shift && k.sym == ks::Muhenkan)) {
        applyModeTransform(9);
        return true;
      }
      if (k.sym == ks::F10 || isCtrlChar(k, 't')) {
        applyModeTransform(10);
        return true;
      }
      if (k.sym == ks::Muhenkan) {
        applyModeTransform(romaji_.mode() == InputMode::Hiragana ? 7 : 6);
        return true;
      }
      if (k.sym == ks::Return || k.sym == ks::KP_Enter || isCtrlChar(k, 'm')) {
        if (predCursor_ >= 0 && static_cast<size_t>(predCursor_) < suggestions_.size()) {
          commitCandidate(suggestions_[static_cast<size_t>(predCursor_)]);
        } else {
          flush();
        }
        return true;
      }
      if (k.sym == ks::Escape || k.sym == ks::BackSpace || isCtrlChar(k, 'z') || isCtrlChar(k, 'h')) {
        state_ = State::Composition;
        predCursor_ = suggestions_.empty() ? -1 : 0;
        return true;
      }
      if (k.sym == ks::Down || k.sym == ks::KP_Down || k.sym == ks::space || k.sym == ks::KP_Space ||
          (!shift && (k.sym == ks::Tab || k.sym == ks::KP_Tab))) {
        if (!suggestions_.empty()) predCursor_ = (predCursor_ + 1) % static_cast<int>(suggestions_.size());
        return true;
      }
      if (k.sym == ks::Up || k.sym == ks::KP_Up || k.sym == ks::ISO_Left_Tab ||
          (shift && (k.sym == ks::Tab || k.sym == ks::KP_Tab))) {
        if (!suggestions_.empty()) {
          const int n = static_cast<int>(suggestions_.size());
          predCursor_ = (predCursor_ - 1 + n) % n;
        }
        return true;
      }
      if (k.sym == ks::Page_Down || k.sym == ks::KP_Page_Down) {
        changePage(true);
        return true;
      }
      if (k.sym == ks::Page_Up || k.sym == ks::KP_Page_Up) {
        changePage(false);
        return true;
      }
      if (!ctrl && !shift && !suggestions_.empty()) {
        if (const int d = digitOf(k.sym); d >= 0) {
          const int slot = d == 0 ? 9 : (d - 1);
          if (slot < pageSize_) select(slot);
          return true;
        }
      }
      if (!ctrl && isPrintableAscii(k.sym)) {
        // Typing commits prediction and starts new composition
        if (predCursor_ >= 0 && static_cast<size_t>(predCursor_) < suggestions_.size()) {
          commitCandidate(suggestions_[static_cast<size_t>(predCursor_)]);
        } else {
          flush();
        }
        romaji_.insertChar(k.sym, shift);
        state_ = State::Composition;
        refreshSuggestions();
        return true;
      }
      return true;
    }

    // --- Conversion ---
    if (state_ == State::Conversion) {
      if (ctrl && (k.sym == ks::Delete || k.sym == ks::KP_Delete)) {
        deleteSelectedLearnedCandidate();
        return true;
      }
      if (k.sym == ks::F6 || isCtrlChar(k, 'u')) {
        applyModeTransform(6);
        return true;
      }
      if (k.sym == ks::F7 || isCtrlChar(k, 'i')) {
        applyModeTransform(7);
        return true;
      }
      if (k.sym == ks::F8 || isCtrlChar(k, 'o')) {
        applyModeTransform(8);
        return true;
      }
      if (k.sym == ks::F9 || isCtrlChar(k, 'p') || (shift && k.sym == ks::Muhenkan)) {
        applyModeTransform(9);
        return true;
      }
      if (k.sym == ks::F10 || isCtrlChar(k, 't')) {
        applyModeTransform(10);
        return true;
      }
      if (k.sym == ks::Muhenkan) {
        applyModeTransform(7);
        return true;
      }
      if (k.sym == ks::Return || k.sym == ks::KP_Enter || isCtrlChar(k, 'm')) {
        commitConversion();
        return true;
      }
      if (isCtrlChar(k, 'n') || (ctrl && (k.sym == ks::Down || k.sym == ks::KP_Down))) {
        commitFirstSegmentOnly();
        return true;
      }
      if (k.sym == ks::Escape || k.sym == ks::BackSpace || k.sym == ks::Delete || k.sym == ks::KP_Delete ||
          isCtrlChar(k, 'z') || isCtrlChar(k, 'g') || isCtrlChar(k, 'h')) {
        // Cancel Conversion back to Composition
        segments_.clear();
        windowVisible_ = false;
        focusedSeg_ = 0;
        state_ = State::Composition;
        refreshSuggestions();
        return true;
      }
      // Segment resize: Shift+Left/Right or Ctrl+k/l
      if ((shift && (k.sym == ks::Left || k.sym == ks::KP_Left)) || isCtrlChar(k, 'k')) {
        resizeFocusedSegment(-1);
        return true;
      }
      if ((shift && (k.sym == ks::Right || k.sym == ks::KP_Right)) || isCtrlChar(k, 'l')) {
        resizeFocusedSegment(+1);
        return true;
      }
      // Segment navigation
      if (k.sym == ks::Home || k.sym == ks::KP_Home || isCtrlChar(k, 'a') ||
          (ctrl && (k.sym == ks::Left || k.sym == ks::KP_Left))) {
        focusedSeg_ = 0;
        windowVisible_ = true;
        f9Cycle_ = f10Cycle_ = 0;
        return true;
      }
      if (k.sym == ks::End || k.sym == ks::KP_End || isCtrlChar(k, 'f') ||
          (ctrl && (k.sym == ks::Right || k.sym == ks::KP_Right))) {
        if (!segments_.empty()) focusedSeg_ = segments_.size() - 1;
        windowVisible_ = true;
        f9Cycle_ = f10Cycle_ = 0;
        return true;
      }
      if (k.sym == ks::Left || k.sym == ks::KP_Left || isCtrlChar(k, 's')) {
        if (focusedSeg_ > 0) --focusedSeg_;
        windowVisible_ = true;
        f9Cycle_ = f10Cycle_ = 0;
        return true;
      }
      if (k.sym == ks::Right || k.sym == ks::KP_Right || isCtrlChar(k, 'd')) {
        if (focusedSeg_ + 1 < segments_.size()) ++focusedSeg_;
        windowVisible_ = true;
        f9Cycle_ = f10Cycle_ = 0;
        return true;
      }
      // Paging
      if (k.sym == ks::Page_Down || k.sym == ks::KP_Page_Down ||
          (shift && (k.sym == ks::Down || k.sym == ks::KP_Down))) {
        changePage(true);
        return true;
      }
      if (k.sym == ks::Page_Up || k.sym == ks::KP_Page_Up || (shift && (k.sym == ks::Up || k.sym == ks::KP_Up))) {
        changePage(false);
        return true;
      }
      // Candidate next/prev
      if (k.sym == ks::space || k.sym == ks::KP_Space || k.sym == ks::Henkan || k.sym == ks::Down ||
          k.sym == ks::KP_Down || isCtrlChar(k, 'x') || (!shift && (k.sym == ks::Tab || k.sym == ks::KP_Tab))) {
        if (ctrl && shift && (k.sym == ks::space || k.sym == ks::KP_Space)) {
          commitConversion();
          commit_ += "　";
          return true;
        }
        if (ctrl && (k.sym == ks::space || k.sym == ks::KP_Space)) {
          commitConversion();
          commit_ += " ";
          return true;
        }
        if (shift && (k.sym == ks::space || k.sym == ks::KP_Space || k.sym == ks::Henkan)) {
          stepConversionCandidate(-1);
        } else {
          stepConversionCandidate(+1);
        }
        return true;
      }
      if (k.sym == ks::Up || k.sym == ks::KP_Up || k.sym == ks::ISO_Left_Tab ||
          (shift && (k.sym == ks::Tab || k.sym == ks::KP_Tab)) || isCtrlChar(k, 'e') ||
          (ctrl && (k.sym == ks::Up || k.sym == ks::KP_Up))) {
        stepConversionCandidate(-1);
        return true;
      }
      // Number shortcuts when candidate window is visible
      if (windowVisible_ && !ctrl && !shift) {
        if (const int d = digitOf(k.sym); d >= 0) {
          const int slot = d == 0 ? 9 : (d - 1);
          if (slot < pageSize_) select(slot);
          return true;
        }
      }
      // Typing any new printable ASCII (or keypad digit when window is hidden) commits current conversion
      // and either commits the digit directly (Precomposition parity) or begins a new composition.
      if (!ctrl && !shift) {
        if (const int d = digitOf(k.sym); d >= 0) {
          commitConversion();
          undoSnapshot_.reset();
          if (romaji_.mode() == InputMode::FullAlnum) {
            appendUtf8(static_cast<char32_t>(0xFF10 + d), commit_);
          } else {
            commit_.push_back(static_cast<char>('0' + d));
          }
          lastCommittedSurface_.clear();
          lastCommittedRid_ = 0;
          lastCommittedEntryId_ = UINT32_MAX;
          lastCommittedFromOwnCommit_ = false;
          hasSyncedBefore_ = false;
          return true;
        }
      }
      if (!ctrl && isPrintableAscii(k.sym)) {
        commitConversion();
        romaji_.insertChar(k.sym, shift);
        state_ = State::Composition;
        refreshSuggestions();
        return true;
      }
      return true;
    }
    return false;
  }

  // --- Touch / Mobile Key Handling ---

  bool handleTouchKey(const Key &k) {
    // Direct modes: Password, Phone, Number, or non-Kana keyboard
    if (field_ == Field::Password || field_ == Field::Phone || field_ == Field::Number || keys_ != Keys::Kana) {
      if (k.sym == ks::space) {
        commit_ += " ";
        return true;
      }
      if (k.sym == ks::BackSpace || k.sym == ks::Return) return false;
      if (k.sym > 0x20 && k.sym < 0x7F) {
        commit_.push_back(static_cast<char>(k.sym));
        return true;
      }
      if (k.sym >= 0xA0 && k.sym < 0x100) {
        appendUtf8(k.sym, commit_);
        return true;
      }
      if (k.sym >= 0x1000000) {
        appendUtf8(k.sym - 0x1000000, commit_);
        return true;
      }
      return false;
    }

    // Touch Kana keyboard (mixed_conversion + editable Space conversion + zero_query)
    if (state_ == State::Conversion) {
      if (k.sym == ks::BackSpace) {
        // Cancel Conversion back to Composition (mobile.tsv: Conversion Backspace -> Cancel)
        segments_.clear();
        focusedSeg_ = 0;
        windowVisible_ = false;
        state_ = State::Composition;
        refreshTouchList();
        return true;
      }
      if (k.sym == ks::Return) {
        // Enter commits entire conversion (#646)
        commitConversion();
        touchList_ = lattice_.nextWords(lastCommittedSurface_, lastCommittedRid_, &store_, 20, lastCommittedEntryId_);
        return true;
      }
      if (k.sym == ks::Left) {
        // VirtualLeft in Conversion shrinks focused segment (mobile.tsv)
        resizeFocusedSegment(-1);
        refreshTouchConversionList();
        return true;
      }
      if (k.sym == ks::Right) {
        // VirtualRight in Conversion expands focused segment (mobile.tsv)
        resizeFocusedSegment(+1);
        refreshTouchConversionList();
        return true;
      }
      if (k.sym == ks::space) {
        // Space in Conversion cycles candidates on focused segment (mobile.tsv: ConvertNext)
        stepConversionCandidate(+1);
        refreshTouchConversionList();
        return true;
      }
      // Typing a new character commits current conversion and begins new composition
      char32_t cp = 0;
      if ((k.sym > 0x20 && k.sym < 0x7F) || (k.sym >= 0xA0 && k.sym < 0x100)) cp = k.sym;
      else if (k.sym >= 0x1000000) cp = k.sym - 0x1000000;
      else return false;
      commitConversion();
      romaji_.insertChar(cp, false);
      state_ = State::Composition;
      refreshTouchList();
      return true;
    }

    if (k.sym == ks::BackSpace) {
      if (state_ == State::Precomposition) return false;
      romaji_.backspace();
      if (romaji_.empty()) {
        resetComposition();
        touchList_.clear();
      } else {
        refreshTouchList();
      }
      return true;
    }
    if (k.sym == ks::Return) {
      if (state_ == State::Precomposition) return false;
      romaji_.finalizePending();
      const std::string text = romaji_.displayText();
      if (!text.empty()) {
        JaCandidate c;
        c.text = text;
        c.reading = romaji_.reading(true);
        commitTouchCandidate(c);
      } else {
        resetComposition();
      }
      return true;
    }
    if (k.sym == ks::Left) {
      if (state_ == State::Precomposition) return false;
      romaji_.moveCursorLeft();
      return true;
    }
    if (k.sym == ks::Right) {
      if (state_ == State::Precomposition) return false;
      romaji_.moveCursorRight();
      return true;
    }
    if (k.sym == ks::space) {
      if (state_ == State::Precomposition) {
        commit_ += halfWidthSpace_ ? " " : "　";
        touchList_.clear();
        return true;
      }
      // Composition Space enters editable Conversion state (mobile.tsv: Space -> Convert)
      enterConversion(/*withoutHistory=*/false);
      refreshTouchConversionList();
      return true;
    }

    char32_t cp = 0;
    if ((k.sym > 0x20 && k.sym < 0x7F) || (k.sym >= 0xA0 && k.sym < 0x100)) {
      cp = k.sym;
    } else if (k.sym >= 0x1000000) {
      cp = k.sym - 0x1000000;
    } else {
      return false;
    }

    undoSnapshot_.reset();
    romaji_.insertChar(cp, false);
    state_ = State::Composition;
    refreshTouchList();
    return true;
  }

  JaDict dict_;
  JaStore store_;
  RomajiTable romajiTable_;
  RomajiBuffer romaji_;
  JaLattice lattice_;

  const bool touch_;
  bool direct_ = false;
  bool katakanaMode_ = false;
  bool learning_ = true;
  bool halfWidthSpace_ = false;
  int pageSize_ = 6;
  Keys keys_ = Keys::Kana;
  Field field_ = Field::Text;

  State state_ = State::Precomposition;
  std::vector<BunsetsuSegment> segments_;
  size_t focusedSeg_ = 0;
  bool windowVisible_ = false;
  bool noHistory_ = false;
  bool forcedModeTransform_ = false;
  std::vector<std::string> firstSegBoost_;
  std::string lastNBestReading_;
  bool lastNBestNoHistory_ = false;
  bool lastNBestKatakana_ = false;
  uint16_t lastNBestPrevRid_ = 0;
  uint32_t lastNBestPrevEntryId_ = UINT32_MAX;
  std::string lastNBestPrevSurface_;
  int lastNBestK_ = 0;
  std::vector<ConversionResult> lastNBest_;
  int f9Cycle_ = 0;
  int f10Cycle_ = 0;

  std::vector<JaCandidate> suggestions_;
  int predCursor_ = -1;
  std::vector<JaCandidate> touchList_;

  std::string commit_;
  Edit edit_;
  std::string before_;
  bool selection_ = false;
  std::string lastSyncedBefore_;
  bool hasSyncedBefore_ = false;
  std::string lastCommittedSurface_;
  uint16_t lastCommittedRid_ = 0;
  uint32_t lastCommittedEntryId_ = UINT32_MAX;
  bool lastCommittedFromOwnCommit_ = false;
  std::optional<UndoSnapshot> undoSnapshot_;
};

}  // namespace

std::unique_ptr<Engine> makeJapanese(const JapanesePaths &paths) {
  return std::make_unique<JapaneseEngine>(paths);
}

}  // namespace sebtype
