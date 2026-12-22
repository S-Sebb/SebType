// SebType core: SebType's Japanese model (engines/sebtype-lm/ja_lm, tools/japanese-lm) around 日本語's
// KanaKanjiEngine (core/src/japanese.cpp, #565). Mirrors core/src/chinese.cpp's async worker, hold,
// learned-word precedence, and stale-tap protection. Apache-2.0, SebType.
#include <sebtype/hosts.h>
#include <sebtype/recent_context.h>

#include "ja_dict.h"
#include "ja_internal.h"
#include "ja_lm.h"
#include "trace.h"

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cmath>
#include <condition_variable>
#include <cstdio>
#include <memory>
#include <mutex>
#include <optional>
#include <string>
#include <string_view>
#include <thread>
#include <unordered_map>
#include <unordered_set>
#include <utility>
#include <vector>

#ifdef __ANDROID__
#include <sys/resource.h>
#endif

namespace sebtype {
namespace {

// Default ranking parameters (tuned strictly on dev/ sets).
constexpr int kDefaultScoredPc = 4;
constexpr int kDefaultScoredPcWide = 6;
constexpr int kDefaultScoredTouch = 4;
constexpr int kDefaultBeamPc = 0;
constexpr int kDefaultBeamTouch = 2;
constexpr float kDefaultRankWeight = 0.35f;
constexpr float kDefaultAloneRankWeight = 0.9f;
constexpr float kDefaultCostScale = 1100.0f;       // lattice cost units per nat when context present
constexpr float kDefaultAloneCostScale = 600.0f;   // stronger lattice prior when no Japanese context
constexpr int32_t kDefaultScoreCostWindowPc = 750;             // PC conversion rival cost window (no Japanese context)
constexpr int32_t kDefaultScoreCostWindowTouch = 750;          // Touch live-list rival cost window (no Japanese context)
constexpr int32_t kDefaultCtxScoreCostWindowShortPc = 2000;    // PC rival cost window on kLen <= 6 with JA context (#826)
constexpr int32_t kDefaultCtxScoreCostWindowLongPc = 1200;     // PC rival cost window on kLen > 6 with JA context (#826)
constexpr int32_t kDefaultCtxScoreCostWindowShortTouch = 1600; // Touch rival cost window on kLen == 6 with JA context (#826)
constexpr int32_t kDefaultCtxScoreCostWindowLongTouch = 1200;  // Touch rival cost window on kLen > 6 with JA context (#826)
constexpr float kDefaultOwnPenalty = 1.8f;
constexpr float kDefaultAloneOwnPenalty = 3.2f;
constexpr float kDefaultPlainWeight = 0.0f;
constexpr float kDefaultOwnPlainWeight = 0.0f;
constexpr int kDefaultPlainCount = 0;
constexpr size_t kNextWords = 5;
constexpr size_t kContextBytes = 1200;     // keep recent UTF-8 context (fits 320 CJK chars + ASCII)
constexpr size_t kLmContextChars = 320;     // local context window primed on setContext() for KV-cache hit (#815, #826)
constexpr size_t kLmContextKeepChars = 192; // hysteresis lower bound kept on overflow in remember() (#815, #826)
constexpr size_t kLmContextMaxChars = 320;  // allow appending commits using ja_lm's hysteresis window (#815)
constexpr float kSessionBoost = 2.0f;      // recency boost for same-app SessionCache hits (#815)
constexpr size_t kMaxScoreKana = 60;       // stays strictly inside ja_lm::kMaxInput (64)
constexpr int kReLookupCandidates = 40;

namespace ks {
constexpr uint32_t space = 0x0020;
constexpr uint32_t BackSpace = 0xff08;
constexpr uint32_t Return = 0xff0d;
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
constexpr uint32_t Henkan = 0xff23;
constexpr uint32_t Home = 0xff50;
constexpr uint32_t Left = 0xff51;
constexpr uint32_t Up = 0xff52;
constexpr uint32_t Right = 0xff53;
constexpr uint32_t Down = 0xff54;
constexpr uint32_t Page_Up = 0xff55;
constexpr uint32_t Page_Down = 0xff56;
constexpr uint32_t End = 0xff57;
constexpr uint32_t Tab = 0xff09;
constexpr uint32_t KP_0 = 0xffb0;
constexpr uint32_t KP_9 = 0xffb9;
}  // namespace ks

bool isJapaneseChar(char32_t c) {
  return (c >= 0x3400 && c <= 0x4dbf) ||  // CJK Extension A
         (c >= 0x4e00 && c <= 0x9fff) ||  // CJK Unified Ideographs
         (c >= 0x3041 && c <= 0x3096) ||  // Hiragana
         (c >= 0x30a1 && c <= 0x30f6) ||  // Katakana
         c == 0x30fc ||                   // ー
         c == 0x3005;                     // 々
}

bool hasJapaneseText(std::string_view s) {
  for (size_t pos = 0; pos < s.size();) {
    if (isJapaneseChar(ja::nextCodepoint(s, pos))) return true;
  }
  return false;
}

bool allJapaneseText(std::string_view s) {
  if (s.empty()) return false;
  for (size_t pos = 0; pos < s.size();) {
    if (!isJapaneseChar(ja::nextCodepoint(s, pos))) return false;
  }
  return true;
}

size_t kanaCount(std::string_view s) {
  size_t n = 0;
  for (size_t pos = 0; pos < s.size();) {
    const char32_t cp = ja::nextCodepoint(s, pos);
    if (ja::isHiragana(cp) || ja::isKatakana(cp) || cp == 0x30fc) ++n;
  }
  return n;
}

std::string tailUtf8Chars(const std::string &s, size_t maxChars) {
  size_t i = s.size();
  size_t count = 0;
  while (i > 0 && count < maxChars) {
    --i;
    if ((static_cast<unsigned char>(s[i]) & 0xc0) != 0x80) ++count;
  }
  return s.substr(i);
}

bool hasKanjiText(std::string_view s) {
  for (size_t pos = 0; pos < s.size();) {
    const char32_t c = ja::nextCodepoint(s, pos);
    if ((c >= 0x4e00 && c <= 0x9fff) || (c >= 0x3400 && c <= 0x4dbf)) return true;
  }
  return false;
}

bool hasAsciiAlpha(std::string_view s) {
  for (unsigned char c : s) {
    if ((c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z')) return true;
  }
  return false;
}

bool isModifierKey(uint32_t sym) {
  return sym >= 0xffe1 && sym <= 0xffee;
}

// Sanity filter on beam-generated candidates so early <E> truncation or looping never replaces a long input.
bool generatedLengthPlausible(std::string_view cand, size_t readingChars, bool allowPrefixCompletion) {
  const size_t cLen = ja::utf8CharCount(cand);
  if (cLen == 0) return false;
  if (readingChars == 0) return false;
  if (allowPrefixCompletion) {
    // Prefix completion may extend a 2-5 mora prefix up to ~12 chars, or convert exact reading to shorter kanji.
    if (readingChars >= 6 && cLen * 4 < readingChars) return false;
    return cLen <= readingChars + 10;
  }
  // Whole-reading conversion: kanji compresses kana by at most ~3x (e.g. 承る=うけたまわる 5->2, 志=こころざし 5->1),
  // and shouldn't wildly exceed kana length (+2 for typo omission recovery).
  if (readingChars >= 8 && cLen * 3 + 2 < readingChars) return false;
  if (cLen > readingChars + 3) return false;
  return true;
}

class JapaneseModel final : public Engine {
 public:
  JapaneseModel(std::unique_ptr<Engine> base, const JapaneseModelPaths &paths, std::function<void()> ready)
      : base_(std::move(base)),
        bridge_(dynamic_cast<ja::ModelBridge *>(base_.get())),
        paths_(paths),
        ready_(std::move(ready)) {
    worker_ = std::thread([this] { work(); });
  }

  ~JapaneseModel() override {
    {
      std::lock_guard g(mutex_);
      stop_ = true;
      revNow_ = ~uint64_t{0};
    }
    wake_.notify_all();
    worker_.join();
  }

  bool key(const Key &k) override {
    syncApplied();
    const bool plain = !k.release && !(k.mods & (mod::Ctrl | mod::Alt | mod::Super));
    const bool isTouch = bridge_ ? bridge_->isTouch() : paths_.fieldText;
    const bool wasConversion = bridge_ && bridge_->inConversion();
    const bool wasAlternate = base_->alternate();

    // If a PC Conversion LM rerank is still in flight and the user presses a key that commits or inspects
    // the conversion (Enter, Space, arrows, Tab), briefly wait up to kListWait so fast typists get the LM pick.
    if (!k.release && wasConversion && conversionPending()) {
      const bool actsOnConversion =
          k.sym == ks::Return || k.sym == ks::KP_Enter || k.sym == ks::space || k.sym == ks::KP_Space ||
          k.sym == ks::Henkan || k.sym == ks::Home || k.sym == ks::End || k.sym == ks::KP_Home ||
          k.sym == ks::KP_End || k.sym == ks::Left || k.sym == ks::Right || k.sym == ks::Up || k.sym == ks::Down ||
          k.sym == ks::KP_Left || k.sym == ks::KP_Right || k.sym == ks::KP_Up || k.sym == ks::KP_Down ||
          k.sym == ks::Tab || k.sym == ks::KP_Tab || k.sym == ks::ISO_Left_Tab || k.sym == ks::Page_Up ||
          k.sym == ks::Page_Down || k.sym == ks::KP_Page_Up || k.sym == ks::KP_Page_Down ||
          (plain && ((k.sym > 0x20 && k.sym <= 0x7e) || (k.sym >= ks::KP_0 && k.sym <= ks::KP_9)));
      if (actsOnConversion) {
        catchUp("SebType ja convert");
        syncApplied();
      }
    }

    // For mock engines without ModelBridge (or Touch non-conversion Space/commit), catch up before picking.
    if (!bridge_ && plain && base_->composing() && (shownRev_ != rev_ || !modelShown_) &&
        (k.sym == ks::space || k.sym == ks::Return)) {
      catchUp("SebType ja space");
    }

    const bool wasComposing = base_->composing();
    const bool taken = base_->key(k);

    if (!k.release && !taken && !wasComposing && !paths_.fieldText && !isModifierKey(k.sym)) {
      const bool noMod = !(k.mods & (mod::Ctrl | mod::Alt | mod::Super));
      if (noMod && k.sym == ks::BackSpace) {
        RecentContext::popLastUtf8Char(context_);
        RecentContext::popLastUtf8Char(lmContext_);
      } else if (noMod && (k.sym == ks::Return || k.sym == ks::KP_Enter)) {
        context_.clear();
        lmContext_.clear();
      } else if (noMod && k.sym >= 0x20 && k.sym < 0x7f) {
        remember(std::string(1, static_cast<char>(k.sym)));
      } else {
        context_.clear();
        lmContext_.clear();
      }
      base_->setContext(context_, {}, false);
    }

    if (!k.release) {
      const bool nowConversion = bridge_ && bridge_->inConversion();
      const bool nowAlternate = base_->alternate();
      const bool enteredConversion = !wasConversion && nowConversion && !bridge_->isForcedModeTransform() &&
                                     !bridge_->isNoHistory();
      const bool modeChangedInConversion = wasConversion && nowConversion && (wasAlternate != nowAlternate) &&
                                           !bridge_->isForcedModeTransform() && !bridge_->isNoHistory();
      changed(enteredConversion || modeChangedInConversion, isTouch);
      syncApplied();
      if ((wasAlternate != nowAlternate) && (!bridge_ || (bridge_->isTouch() && !bridge_->inConversion()))) {
        list(std::max(base_->pageSize() * 2, 30), /*allowHold=*/false);
      }
    }
    return taken;
  }

  std::string takeCommit() override {
    collect();
    return std::exchange(commit_, {});
  }

  Preedit preedit() override {
    syncApplied();
    return base_->preedit();
  }

  std::string aux() override {
    syncApplied();
    return base_->aux();
  }

  bool composing() override { return base_->composing(); }
  std::string input() override { return base_->input(); }
  std::string unfinished() override {
    syncApplied();
    return base_->unfinished();
  }

  void flush() override {
    syncApplied();
    if (bridge_ && bridge_->inConversion() && conversionPending()) {
      catchUp("SebType ja flush");
      syncApplied();
    } else if (!bridge_ && base_->composing() && (shownRev_ != rev_ || !modelShown_)) {
      catchUp("SebType ja flush");
    }
    base_->flush();
    changed(/*enteredConversion=*/false, bridge_ ? bridge_->isTouch() : paths_.fieldText);
  }

  void flushInput() override {
    base_->flushInput();
    changed(/*enteredConversion=*/false, bridge_ ? bridge_->isTouch() : paths_.fieldText);
  }

  void clear() override {
    base_->clear();
    if (!paths_.fieldText) {
      context_.clear();
      lmContext_.clear();
    }
    invalidateShown();
    changed(/*enteredConversion=*/false, bridge_ ? bridge_->isTouch() : paths_.fieldText);
  }

  int pageSize() override { return base_->pageSize(); }

  Page page() override {
    syncApplied();
    if (bridge_ && !bridge_->isTouch()) {
      return base_->page();
    }
    Candidate c;
    candidateAt(0, c);
    const int size = std::max(base_->pageSize(), 1);
    if (const int need = std::max(highlighted(), 0) / size * size + size + 1; static_cast<int>(shown_.size()) < need) {
      list(need);
    }
    paging_ = true;
    Page p = Engine::page();
    paging_ = false;
    return p;
  }

  bool candidateAt(int index, Candidate &out) override {
    syncApplied();
    if (index < 0) return false;
    if (bridge_ && !bridge_->isTouch()) {
      return base_->candidateAt(index, out);
    }
    if (!paging_ && (static_cast<int>(shown_.size()) <= index || shownRev_ != rev_ || shownResult_ != results_)) {
      list(index + 1 + std::max(base_->pageSize(), 1));
    }
    if (index >= static_cast<int>(shown_.size())) return false;
    out = shown_[static_cast<size_t>(index)].candidate;
    return true;
  }

  int highlighted() override {
    syncApplied();
    if (bridge_ && !bridge_->isTouch()) return base_->highlighted();
    if (modelShown_ && base_->composing()) return highlight_;
    const int h = base_->highlighted();
    for (size_t i = 0; i < shown_.size(); ++i) {
      if (shown_[i].baseIdx == h) return static_cast<int>(i);
    }
    return h;
  }

  void select(int indexOnPage) override {
    if (bridge_ && !bridge_->isTouch()) {
      // Mouse click targets the list already displayed: invalidate any pending/unapplied conversion result
      // before selecting so the list never reorders underneath the user's cursor.
      changed(/*enteredConversion=*/false, false);
      base_->select(indexOnPage);
      changed(/*enteredConversion=*/false, false);
      return;
    }
    syncApplied();
    const int size = std::max(base_->pageSize(), 1);
    const int start = std::max(highlighted(), 0) / size * size;
    pick(start + indexOnPage);
  }

  void changePage(bool next) override {
    syncApplied();
    if (bridge_ && !bridge_->isTouch()) {
      if (bridge_->inConversion() && conversionPending()) {
        catchUp("SebType ja convert");
        syncApplied();
      }
      base_->changePage(next);
      // Invalidate any late conversion result past kListWait so it cannot snap selectedIndex back to page 1.
      changed(/*enteredConversion=*/false, false);
      return;
    }
    Engine::changePage(next);
  }

  void selectAt(int index) override {
    syncApplied();
    if (bridge_ && (!bridge_->isTouch() || bridge_->inConversion())) {
      base_->selectAt(index);
      changed(/*enteredConversion=*/false, bridge_->isTouch());
      syncApplied();
      return;
    }
    pick(index);
  }

  void selectExpanded(int index) override {
    if (bridge_ && !bridge_->isTouch()) {
      // Match PC select(): invalidate any pending/unapplied conversion result before selecting
      // so the expanded list never reorders underneath the user's pick.
      changed(/*enteredConversion=*/false, false);
      base_->selectExpanded(index);
      changed(/*enteredConversion=*/false, false);
      return;
    }
    selectAt(index);
  }

  void highlightAt(int index) override {
    if (bridge_ && !bridge_->isTouch()) {
      // Match PC select()/selectExpanded(): invalidate any pending conversion result so a late
      // rerank cannot snap the highlight back to 0 after collapsing expanded mode.
      changed(/*enteredConversion=*/false, false);
      base_->highlightAt(index);
      changed(/*enteredConversion=*/false, false);
      return;
    }
    syncApplied();
    if (modelShown_ && base_->composing()) {
      if (Candidate c; candidateAt(index, c)) highlight_ = index;
      return;
    }
    base_->highlightAt(index);
    changed(/*enteredConversion=*/false, bridge_ ? bridge_->isTouch() : paths_.fieldText);
  }

  std::string label(int indexOnPage) override { return base_->label(indexOnPage); }

  bool latin() override { return base_->latin(); }
  void setLatin(bool on) override {
    base_->setLatin(on);
    changed(/*enteredConversion=*/false, bridge_ ? bridge_->isTouch() : paths_.fieldText);
  }
  bool shiftTapSwitches(uint32_t sym) override { return base_->shiftTapSwitches(sym); }
  bool alternate() override { return base_->alternate(); }
  void setAlternate(bool on) override {
    const bool prevAlt = base_->alternate();
    const bool prevLatin = base_->latin();
    const bool isTouch = bridge_ ? bridge_->isTouch() : paths_.fieldText;
    base_->setAlternate(on);
    if (prevAlt == base_->alternate() && prevLatin == base_->latin()) return;
    const bool inConv =
        bridge_ && bridge_->inConversion() && !bridge_->isForcedModeTransform() && !bridge_->isNoHistory();
    changed(/*enteredConversion=*/(!isTouch && inConv), isTouch);
    syncApplied();
    if (!bridge_ || (bridge_->isTouch() && !bridge_->inConversion())) {
      list(std::max(base_->pageSize() * 2, 30), /*allowHold=*/false);
    }
  }

  std::vector<Candidate> candidates(int max) override {
    syncApplied();
    if (bridge_ && (!bridge_->isTouch() || bridge_->inConversion())) {
      return base_->candidates(max);
    }
    list(max);
    std::vector<Candidate> out;
    const size_t n = std::min<size_t>(shown_.size(), static_cast<size_t>(std::max(max, 0)));
    out.reserve(n);
    for (size_t i = 0; i < n; ++i) out.push_back(shown_[i].candidate);
    return out;
  }

  std::vector<Candidate> tryTyping(const std::string &text, int max, Field field) override {
    auto res = base_->tryTyping(text, max, field);
    changed(/*enteredConversion=*/false, bridge_ ? bridge_->isTouch() : paths_.fieldText);
    return res;
  }

  void setField(Field field) override {
    const Field prevField = field_;
    base_->setField(field);
    field_ = field;
    if (field == Field::Password) {
      context_.clear();
      lmContext_.clear();
      std::lock_guard g(mutex_);
      result_ = {};
      resultRev_ = ~uint64_t{0};
    }
    if (field != prevField || field == Field::Password) {
      invalidateShown();
    }
    changed(/*enteredConversion=*/false, bridge_ ? bridge_->isTouch() : paths_.fieldText);
  }

  void setKeys(Keys keys, bool landscape) override {
    base_->setKeys(keys, landscape);
    if (keys_ != keys) {
      keys_ = keys;
      changed(/*enteredConversion=*/false, bridge_ ? bridge_->isTouch() : paths_.fieldText);
    }
  }

  void setContext(const std::string &before, const std::string &after, bool selection) override {
    const std::string prevContext = context_;
    base_->setContext(before, after, selection);
    context_ = (field_ == Field::Password) ? std::string{} : before;
    trimContext();
    lmContext_ = tailUtf8Chars(context_, kLmContextChars);
    if (field_ == Field::Password || context_ != prevContext) {
      invalidateShown();
    }
    changed(/*enteredConversion=*/false, bridge_ ? bridge_->isTouch() : paths_.fieldText, /*fromSetContext=*/true);
  }

  void setRecentContext(const RecentContext *recent, const std::string &scope) override {
    base_->setRecentContext(recent, scope);
    if (recent_ == recent && recentScope_ == scope) return;
    recent_ = recent;
    recentScope_ = scope;
    {
      std::lock_guard g(mutex_);
      result_ = {};
      resultRev_ = ~uint64_t{0};
    }
    invalidateShown();
    changed(/*enteredConversion=*/false, bridge_ ? bridge_->isTouch() : paths_.fieldText);
  }

  void moveCursor(int chars) override {
    base_->moveCursor(chars);
    changed(/*enteredConversion=*/false, bridge_ ? bridge_->isTouch() : paths_.fieldText);
  }

  bool undo() override {
    syncApplied();
    const bool ok = base_->undo();
    if (ok) changed(/*enteredConversion=*/false, bridge_ ? bridge_->isTouch() : paths_.fieldText);
    return ok;
  }

  Edit takeEdit() override { return base_->takeEdit(); }

  void applySettings(const Settings &settings, bool learning) override {
    base_->applySettings(settings, learning);
    learning_ = learning;
    changed(/*enteredConversion=*/false, bridge_ ? bridge_->isTouch() : paths_.fieldText);
  }

  void forget() override {
    base_->forget();
    context_.clear();
    lmContext_.clear();
    {
      std::lock_guard g(mutex_);
      result_ = {};
      resultRev_ = ~uint64_t{0};
    }
    invalidateShown();
    changed(/*enteredConversion=*/false, bridge_ ? bridge_->isTouch() : paths_.fieldText);
  }
  std::string forgetError() const override { return base_->forgetError(); }
  void reload() override {
    base_->reload();
    changed(/*enteredConversion=*/false, bridge_ ? bridge_->isTouch() : paths_.fieldText);
  }
  void deploy() override {
    base_->deploy();
    changed(/*enteredConversion=*/false, bridge_ ? bridge_->isTouch() : paths_.fieldText);
  }
  void save() override { base_->save(); }
  void trim() override {
    base_->trim();
    std::lock_guard g(mutex_);
    if (model_ && !wanted_) {
      trimWanted_ = true;
      wake_.notify_one();
    }
  }
  void warm() override { base_->warm(); }
  bool busy() override { return base_->busy(); }
  bool available() override {
    if (paths_.requireModel) {
      std::unique_lock l(mutex_);
      done_.wait(l, [&] { return !loading_; });
      if (!model_) return false;
    }
    return base_->available();
  }

  bool updating() override {
    std::lock_guard g(mutex_);
    return coming();
  }

  bool listComing() override {
    std::lock_guard g(mutex_);
    return coming();
  }

  std::chrono::milliseconds listHeld() override {
    if (!heldUntil_) return {};
    const auto left = std::chrono::ceil<std::chrono::milliseconds>(*heldUntil_ - std::chrono::steady_clock::now());
    return std::max(left, std::chrono::milliseconds(1));
  }

 private:
  struct Item {
    Candidate candidate;
    int baseIdx = -1;     // index in base_->candidates(), -1 for LM-only candidate
    std::string reading;  // hiragana reading for learning LM-only candidate
    bool learnable = false;
  };

  struct Job {
    enum class Kind { Prime, Conversion, List, NextWords };
    Kind kind = Kind::List;
    uint64_t rev = 0;
    std::string context;
    std::string typed;    // canonical hiragana + optional trailing ASCII romaji
    std::string reading;  // finalized hiragana reading
    size_t kanaLen = 0;
    bool touch = false;
    bool pendingNonN = false;
    bool katakanaMode = false;
    bool dump = false;
    // For Kind::Conversion:
    std::vector<ja::RankedConversion> conversions;
    // For Kind::List:
    std::vector<std::string> baseTexts;
    std::vector<int> baseIndices;
    std::vector<int32_t> baseCosts;
    std::vector<bool> baseLearned;
    std::vector<bool> baseMyWord;
    std::unordered_map<std::string, float> sessionWeights;
    std::vector<std::pair<std::string, float>> sessionInject;
  };

  std::string effectiveLmContext() const {
    if (field_ != Field::Text || !recent_ || recentScope_.empty()) return lmContext_;
    if (ja::utf8CharCount(lmContext_) >= kLmContextMaxChars) return lmContext_;
    const std::string rec = recent_->recentText(recentScope_, kContextBytes);
    if (rec.empty()) return lmContext_;
    return tailUtf8Chars(RecentContext::composeContext(rec, lmContext_, kContextBytes), kLmContextMaxChars);
  }

  struct ConversionOutcome {
    int winIndex = -1;  // >=0: use conversions[winIndex]; <0: use generatedSurface
    std::vector<ja::BunsetsuSegment> segments;
    std::string generatedSurface;
    std::vector<std::string> firstSegBoost;
  };

  struct WorkerResult {
    Job::Kind kind = Job::Kind::List;
    std::vector<Item> items;
    std::optional<ConversionOutcome> conversion;
  };

  // --- Parameter accessors ---
  float rankWeight(bool alone) const {
    if (alone) return paths_.aloneRankWeight >= 0 ? paths_.aloneRankWeight : kDefaultAloneRankWeight;
    return paths_.rankWeight >= 0 ? paths_.rankWeight : kDefaultRankWeight;
  }
  float ownPenalty(bool alone) const {
    if (alone) return paths_.aloneOwnPenalty >= 0 ? paths_.aloneOwnPenalty : kDefaultAloneOwnPenalty;
    return paths_.ownPenalty >= 0 ? paths_.ownPenalty : kDefaultOwnPenalty;
  }
  float plainWeight(bool own) const {
    if (own) return paths_.ownPlainWeight >= 0 ? paths_.ownPlainWeight : kDefaultOwnPlainWeight;
    return paths_.plainWeight >= 0 ? paths_.plainWeight : kDefaultPlainWeight;
  }
  int plainCount() const { return paths_.plainCount >= 0 ? paths_.plainCount : kDefaultPlainCount; }
  int scoreCount(bool touch) const {
    if (paths_.scoreCount > 0) return paths_.scoreCount;
    if (!touch && !paths_.nextWords) return kDefaultScoredPcWide;
    return touch ? kDefaultScoredTouch : kDefaultScoredPc;
  }
  int beamWidth(bool touch) const {
    if (paths_.beam < 0) return 0;
    if (paths_.beam > 0) return paths_.beam;
    return touch ? kDefaultBeamTouch : kDefaultBeamPc;
  }

  // Under mutex_:
  bool coming() const { return askedRev_ == rev_ && resultRev_ != rev_ && (model_ || loading_); }
  bool holding() const {
    if (!coming()) return false;
    return waitFrom_ && std::chrono::steady_clock::now() - *waitFrom_ < kListWait;
  }
  bool conversionPending() {
    std::lock_guard g(mutex_);
    return askedKind_ == Job::Kind::Conversion && coming();
  }

  void catchUp(const char *name) {
    {
      TraceSection section(name);
      const char *outcome;
      std::unique_lock l(mutex_);
      if (resultRev_ == rev_) outcome = "ready";
      else if (!holding()) outcome = "skipped";
      else if (done_.wait_until(l, *waitFrom_ + kListWait, [&] { return !holding(); })) outcome = "waited";
      else outcome = "late";
      TraceSection mark(outcome);
    }
    if (!bridge_ || bridge_->isTouch()) {
      list(std::max(base_->pageSize(), 1) + 1);
    }
  }

  // Engine-thread only: applies any arrived PC Conversion result matching rev_ onto base_.
  void syncApplied() {
    if (!bridge_ || !bridge_->inConversion()) return;
    if (appliedConversionRev_ == rev_) return;
    std::optional<ConversionOutcome> conv;
    {
      std::lock_guard g(mutex_);
      if (resultRev_ == rev_ && result_.kind == Job::Kind::Conversion && result_.conversion.has_value()) {
        conv = result_.conversion;
      }
    }
    if (!conv) return;
    appliedConversionRev_ = rev_;
    if (conv->winIndex >= 0 && !conv->segments.empty()) {
      bridge_->applyConversionResult(std::move(conv->segments), std::move(conv->firstSegBoost));
    } else if (!conv->generatedSurface.empty()) {
      bridge_->applyGeneratedConversion(std::move(conv->generatedSurface), std::move(conv->firstSegBoost));
    }
  }

  void invalidateShown() {
    shown_.clear();
    shownRev_ = ~uint64_t{0};
    modelShown_ = false;
    shownComposing_ = false;
    shownInput_.clear();
    shownPreedit_.clear();
    shownField_ = field_;
    shownContext_.clear();
  }

  void remember(const std::string &committed) {
    if (committed.empty() || field_ == Field::Password) return;
    context_ += committed;
    trimContext();
    lmContext_ += committed;
    if (ja::utf8CharCount(lmContext_) > kLmContextMaxChars) {
      lmContext_ = tailUtf8Chars(lmContext_, kLmContextKeepChars);
    }
  }

  void trimContext() {
    if (context_.size() <= kContextBytes) return;
    size_t cut = context_.size() - kContextBytes;
    while (cut < context_.size() && (static_cast<unsigned char>(context_[cut]) & 0xc0) == 0x80) ++cut;
    context_.erase(0, cut);
  }

  void collect() {
    const std::string baseCommit = base_->takeCommit();
    commit_ += baseCommit;
    remember(baseCommit);
  }

  // Builds shown_ for Touch / Composition / NextWords / mock Engine.
  void list(int max, bool allowHold = true) {
    std::optional<std::vector<Item>> modelItems;
    Job::Kind resKind = Job::Kind::List;
    {
      std::lock_guard g(mutex_);
      shownResult_ = results_;
      if (resultRev_ == rev_ && result_.kind != Job::Kind::Conversion && result_.kind != Job::Kind::Prime) {
        modelItems = result_.items;
        resKind = result_.kind;
      } else if (allowHold && holding() && askedKind_ != Job::Kind::Conversion && askedKind_ != Job::Kind::Prime) {
        heldUntil_ = *waitFrom_ + kListWait;
        return;
      }
      heldUntil_.reset();
      if (!coming()) waitFrom_.reset();
    }

    const int fetch = std::max(max, std::max(base_->pageSize(), 6) * 2);
    const auto base = base_->candidates(fetch);
    std::vector<Item> items;
    items.reserve(base.size() + (modelItems ? modelItems->size() : 0));

    if (modelItems && resKind == Job::Kind::NextWords) {
      // Zero-query next-word order: learned transitions from JaStore FIRST, then ja_lm::nextWords(),
      // then remaining base BIGR/SUFX continuations.
      std::unordered_set<std::string> seen;
      for (size_t i = 0; i < base.size(); ++i) {
        if (base[i].learned && seen.insert(base[i].text).second) {
          items.push_back({base[i], static_cast<int>(i), {}});
        }
      }
      for (auto &mi : *modelItems) {
        if (!seen.insert(mi.candidate.text).second) continue;
        // Re-link to base index if base also contains this next word.
        for (size_t i = 0; i < base.size(); ++i) {
          if (base[i].text == mi.candidate.text) {
            mi.baseIdx = static_cast<int>(i);
            mi.candidate.comment = base[i].comment;
            break;
          }
        }
        items.push_back(std::move(mi));
      }
      for (size_t i = 0; i < base.size(); ++i) {
        if (seen.insert(base[i].text).second) {
          items.push_back({base[i], static_cast<int>(i), {}});
        }
      }
    } else {
      std::unordered_set<std::string> seen;
      if (modelItems) {
        for (auto &mi : *modelItems) {
          if (mi.candidate.text.empty() || !seen.insert(mi.candidate.text).second) continue;
          if (mi.baseIdx < 0) {
            for (size_t i = 0; i < base.size(); ++i) {
              if (base[i].text == mi.candidate.text) {
                mi.baseIdx = static_cast<int>(i);
                mi.candidate.comment = base[i].comment;
                mi.candidate.learned = base[i].learned;
                break;
              }
            }
          } else if (static_cast<size_t>(mi.baseIdx) < base.size()) {
            mi.candidate.comment = base[static_cast<size_t>(mi.baseIdx)].comment;
            mi.candidate.learned = base[static_cast<size_t>(mi.baseIdx)].learned;
          }
          items.push_back(std::move(mi));
        }
      }
      for (size_t i = 0; i < base.size(); ++i) {
        if (seen.insert(base[i].text).second) {
          items.push_back({base[i], static_cast<int>(i), {}});
        }
      }
      // Preserve ALL leading learned / My-words precedence from base ahead of unlearned LM suggestions
      // (matches chinese.cpp #482 / #510). In katakana mode, only katakana learned/My-words stay pinned ahead.
      if (modelItems) {
        const std::string curInput = base_->composing() ? base_->input() : std::string{};
        const bool kataPinOnly = base_->alternate() && ja::hasKanaText(curInput);
        const std::string exactKata = kataPinOnly ? ja::hiraganaToKatakana(curInput) : std::string{};
        size_t dst = 0;
        for (size_t bi = 0; bi < base.size() && base[bi].learned; ++bi) {
          if (kataPinOnly && base[bi].text != exactKata && !ja::isKatakanaText(base[bi].text)) break;
          const auto at = std::find_if(items.begin() + static_cast<ptrdiff_t>(dst), items.end(),
                                       [&](const Item &it) { return it.baseIdx == static_cast<int>(bi); });
          if (at != items.end()) {
            std::rotate(items.begin() + static_cast<ptrdiff_t>(dst), at, at + 1);
            ++dst;
          }
        }
      }
    }

    shown_ = std::move(items);
    shownRev_ = rev_;
    shownComposing_ = base_->composing();
    shownInput_ = base_->input();
    shownPreedit_ = base_->preedit().text();
    shownField_ = field_;
    shownContext_ = context_;
    modelShown_ = modelItems.has_value();
  }

  void pick(int index) {
    if (index < 0) return;
    if (field_ == Field::Password) return;
    const bool nowComposing = base_->composing();
    if (index >= static_cast<int>(shown_.size())) {
      if (shownRev_ != rev_) return;
      base_->selectAt(index);
      changed(/*enteredConversion=*/false, bridge_ ? bridge_->isTouch() : paths_.fieldText);
      return;
    }
    Item item = shown_[static_cast<size_t>(index)];
    // Strict stale-tap / revision validation: NEVER allow an async LM update or late tap against a
    // superseded composition/input/preedit/field/idle-context to commit the wrong candidate!
    if (shownRev_ != rev_) {
      if (shownField_ != field_ || shownComposing_ != nowComposing) return;
      if (shownComposing_ && (shownInput_ != base_->input() || shownPreedit_ != base_->preedit().text())) {
        return;
      }
      if (!shownComposing_ && shownContext_ != context_) return;
      // Re-resolve candidate index in base_'s current list in case rev_ advanced only due to a no-op update.
      const auto base = base_->candidates(kReLookupCandidates);
      const auto at = std::ranges::find(base, item.candidate.text, &Candidate::text);
      item.baseIdx = (at == base.end()) ? -1 : static_cast<int>(at - base.begin());
    }

    TraceSection section("SebType ja pick");
    if (item.baseIdx >= 0) {
      base_->selectAt(item.baseIdx);
    } else if (nowComposing) {
      const std::string read = !item.reading.empty() ? item.reading : (bridge_ ? bridge_->fullReading() : base_->input());
      const bool hasPendingNonN = bridge_ && bridge_->hasPendingRomaji() && bridge_->pendingRomaji() != "n";
      const bool recordLearn = learning_ && item.learnable && !hasPendingNonN;
      if (bridge_) {
        bridge_->commitLmCandidate(read, item.candidate.text, recordLearn);
      } else {
        if (recordLearn && !read.empty()) base_->learn(read, item.candidate.text);
        base_->clear();
        commit_ += item.candidate.text;
        remember(item.candidate.text);
      }
    } else {
      // LM-generated next-word pick with empty composition: route through ModelBridge so undo snapshot
      // and lastCommitted* bookkeeping stay synchronized with base_.
      if (bridge_) {
        bridge_->commitLmCandidate("", item.candidate.text, /*recordLearn=*/false);
      } else {
        commit_ += item.candidate.text;
        remember(item.candidate.text);
      }
    }
    changed(/*enteredConversion=*/false, bridge_ ? bridge_->isTouch() : paths_.fieldText);
  }

  void changed(bool enteredConversion, bool isTouch, bool fromSetContext = false) {
    collect();
    rev_++;
    modelShown_ = false;
    highlight_ = 0;

    const bool allowLm = field_ == Field::Text && !base_->latin() &&
                         (!bridge_ || !bridge_->isTouch() || keys_ == Keys::Kana);
    const bool wantDump = paths_.onDump && (!paths_.dumpActive || paths_.dumpActive());

    if (!allowLm) {
      want(std::nullopt);
      return;
    }

    // 1. PC Conversion mode: prime KV cache on setContext(), and run full-sentence LM reranking on Space/Henkan.
    if (bridge_ && !isTouch) {
      const std::string effCtx = effectiveLmContext();
      if (fromSetContext && !base_->composing() && !effCtx.empty()) {
        Job job;
        job.kind = Job::Kind::Prime;
        job.rev = rev_;
        job.context = effCtx;
        want(std::move(job));
        return;
      }
      if (!enteredConversion) {
        want(std::nullopt);
        return;
      }
      const std::string reading = bridge_->fullReading();
      const size_t kLen = kanaCount(reading);
      if (reading.empty() || kLen == 0) {
        want(std::nullopt);
        return;
      }
      const bool katakanaMode = base_->alternate() && ja::hasKanaText(reading);
      const std::string exactKata = katakanaMode ? ja::hiraganaToKatakana(reading) : std::string{};
      const bool hasJaCtx = hasJapaneseText(effCtx);
      int k = scoreCount(/*touch=*/false);
      if (paths_.scoreCount <= 0 && (kLen <= 5 || (hasJaCtx && kLen <= 6))) k = std::max(k, 5);
      auto convs = bridge_->nBestConversions(k);
      if (katakanaMode) {
        std::erase_if(convs, [&](const ja::RankedConversion &c) {
          return c.text != exactKata && !ja::isKatakanaText(c.text);
        });
      }
      if (convs.empty()) {
        want(std::nullopt);
        return;
      }
      // If learned / My-word is pinned at rank 0 and we have no need to override, skip LM.
      if (convs[0].learned || convs[0].myWord) {
        want(std::nullopt);
        return;
      }
      // On PC with beam off, skip LM when reading has unconverted ASCII romaji or broken high-cost fallback split.
      const bool brokenFallback = convs[0].hasFallback && kLen >= 6 &&
                                  convs[0].totalCost > static_cast<int32_t>(kLen) * 2400 + 3000;
      if (beamWidth(/*touch=*/false) == 0 && ((kLen > 4 && hasAsciiAlpha(reading)) || brokenFallback)) {
        want(std::nullopt);
        return;
      }
      std::unordered_map<std::string, float> sessionWeights;
      std::vector<std::pair<std::string, float>> sessionInject;
      if (learning_ && recent_ && !recentScope_.empty()) {
        for (const auto &c : convs) {
          const float w = recent_->recencyWeight(recentScope_, c.text, Lang::Japanese);
          if (w > 0.0f) sessionWeights[c.text] = w;
        }
        for (const auto &m : recent_->matchingEntries(recentScope_, reading, 4, Lang::Japanese)) {
          if (m.reading != reading || !allJapaneseText(m.text)) continue;
          if (katakanaMode && m.text != exactKata && !ja::isKatakanaText(m.text)) continue;
          sessionWeights[m.text] = std::max(sessionWeights[m.text], m.weight);
          const bool inConvs = std::ranges::any_of(convs, [&](const ja::RankedConversion &c) { return c.text == m.text; });
          const bool inInj = std::ranges::any_of(sessionInject, [&](const auto &p) { return p.first == m.text; });
          if (!inConvs && !inInj && sessionInject.size() < 2) sessionInject.emplace_back(m.text, m.weight);
        }
      }
      // Prune non-competitive lattice rivals far behind rank 0 so ja_lm never wastes tokens on dead paths.
      // When Japanese context is present, widen the rival window so contextual homophones survive to ja_lm (#826).
      const int32_t defaultPcMargin =
          !hasJaCtx ? kDefaultScoreCostWindowPc
                    : (kLen <= 6 ? kDefaultCtxScoreCostWindowShortPc : kDefaultCtxScoreCostWindowLongPc);
      const int32_t winMargin = paths_.confidenceMargin > 0 ? paths_.confidenceMargin : defaultPcMargin;
      std::vector<ja::RankedConversion> competitive;
      competitive.reserve(convs.size());
      competitive.push_back(std::move(convs[0]));
      for (size_t i = 1; i < convs.size(); ++i) {
        if (convs[i].totalCost - competitive[0].totalCost <= winMargin ||
            sessionWeights.find(convs[i].text) != sessionWeights.end()) {
          competitive.push_back(std::move(convs[i]));
        }
      }
      // If no rival is competitive and beam generation/session injection is off, skip LM (0.1 ms).
      if (beamWidth(/*touch=*/false) == 0 && competitive.size() < 2 && sessionInject.empty()) {
        want(std::nullopt);
        return;
      }
      Job job;
      job.kind = Job::Kind::Conversion;
      job.rev = rev_;
      job.context = effCtx;
      job.typed = reading;
      job.reading = reading;
      job.kanaLen = kLen;
      job.touch = false;
      job.katakanaMode = katakanaMode;
      job.dump = wantDump;
      job.conversions = std::move(competitive);
      job.sessionWeights = std::move(sessionWeights);
      job.sessionInject = std::move(sessionInject);
      want(std::move(job));
      return;
    }

    // 2. Touch mode (or mock Engine fallback): live list rescoring when composing, nextWords when empty.
    if (base_->composing()) {
      if (bridge_ && bridge_->inConversion()) {
        // User explicitly entered segment-edit Conversion on mobile (Space -> segment edit): don't interfere.
        want(std::nullopt);
        return;
      }
      const std::string typed = bridge_ ? bridge_->lmTypedInput() : base_->input();
      const std::string reading = bridge_ ? bridge_->fullReading() : base_->input();
      const size_t kLen = kanaCount(reading);
      const std::string pend = bridge_ ? bridge_->pendingRomaji() : std::string{};
      const bool pendingNonN = !pend.empty() && pend != "n";
      if (typed.empty() || kLen == 0) {
        want(std::nullopt);
        return;
      }
      // Mid-syllable romaji consonant (e.g. "ky" waiting for vowel) in Touch mode: keep fast base list until
      // a complete kana or trailing 'n' arrives (saves ~50% of per-key LM work during romaji typing).
      // Exception: single trailing consonant after >=2 kana where user may pause (e.g. "にほんg") still scores
      // when pending.size() == 1 and !paths_.synchronous? No — keep sync & async behavior identical!
      // Skip only when pendingNonN and kLen >= 1? Wait: let's check partial-romaji-tail test ("にほんg"):
      // if pend.size() == 1 and kLen <= 6, allow score(); skip beam on mid-syllable multi-char pending.
      if (pendingNonN && (pend.size() > 1 || kLen > 6)) {
        want(std::nullopt);
        return;
      }

      const bool katakanaMode = base_->alternate() && ja::hasKanaText(reading);
      const std::string exactKata = katakanaMode ? ja::hiraganaToKatakana(reading) : std::string{};
      auto eligibleText = [&](std::string_view text) {
        if (!allJapaneseText(text)) return false;
        if (!katakanaMode) return true;
        return text == exactKata || ja::isKatakanaText(text);
      };

      int k = scoreCount(/*touch=*/true);
      if (paths_.scoreCount <= 0 && kLen <= 5) {
        k = std::max(k, 6);
      }
      Job job;
      job.kind = Job::Kind::List;
      job.rev = rev_;
      job.context = effectiveLmContext();
      job.typed = typed;
      job.reading = reading;
      job.kanaLen = kLen;
      job.touch = isTouch;
      job.pendingNonN = pendingNonN;
      job.katakanaMode = katakanaMode;
      job.dump = wantDump;

      if (bridge_) {
        const auto baseList = bridge_->currentBaseList(std::max(k + 4, 12));
        for (size_t i = 0; i < baseList.size() && static_cast<int>(job.baseTexts.size()) < k; ++i) {
          if (eligibleText(baseList[i].text)) {
            job.baseTexts.push_back(baseList[i].text);
            job.baseIndices.push_back(static_cast<int>(i));
            job.baseCosts.push_back(baseList[i].cost);
            job.baseLearned.push_back(baseList[i].learned);
            job.baseMyWord.push_back(baseList[i].myWord);
          }
        }
        if (katakanaMode && job.baseTexts.size() < 2 &&
            (beamWidth(/*touch=*/true) == 0 || kLen < 2 || kLen > 5)) {
          want(std::nullopt);
          return;
        }
      } else {
        const auto baseList = base_->candidates(std::max(k + 4, 12));
        for (size_t i = 0; i < baseList.size() && static_cast<int>(job.baseTexts.size()) < k; ++i) {
          if (eligibleText(baseList[i].text)) {
            job.baseTexts.push_back(baseList[i].text);
            job.baseIndices.push_back(static_cast<int>(i));
            job.baseCosts.push_back(0);
            job.baseLearned.push_back(baseList[i].learned);
            job.baseMyWord.push_back(false);
          }
        }
      }
      if (learning_ && recent_ && !recentScope_.empty()) {
        for (const auto &t : job.baseTexts) {
          const float w = recent_->recencyWeight(recentScope_, t, Lang::Japanese);
          if (w > 0.0f) job.sessionWeights[t] = w;
        }
        for (const auto &m : recent_->matchingEntries(recentScope_, reading, 4, Lang::Japanese)) {
          if (!eligibleText(m.text)) continue;
          job.sessionWeights[m.text] = std::max(job.sessionWeights[m.text], m.weight);
          const bool inBase = std::ranges::find(job.baseTexts, m.text) != job.baseTexts.end();
          const bool inInj = std::ranges::any_of(job.sessionInject, [&](const auto &p) { return p.first == m.text; });
          if (!inBase && !inInj && job.sessionInject.size() < 3) job.sessionInject.emplace_back(m.text, m.weight);
        }
      }
      // Prune non-competitive rivals on Touch for long inputs (>=6 kana) so clean typing stays blazing fast!
      // When Japanese context is present, widen the rival window so contextual homophones survive to ja_lm (#826).
      const bool hasTouchJaCtx = hasJapaneseText(job.context);
      const int32_t defaultTouchMargin =
          !hasTouchJaCtx ? kDefaultScoreCostWindowTouch
                         : (kLen <= 6 ? kDefaultCtxScoreCostWindowShortTouch : kDefaultCtxScoreCostWindowLongTouch);
      const int32_t touchWinMargin = paths_.confidenceMargin > 0 ? paths_.confidenceMargin : defaultTouchMargin;
      if (bridge_ && kLen >= 6 && job.baseCosts.size() >= 2) {
        std::vector<std::string> ct;
        std::vector<int> ci;
        std::vector<int32_t> cc;
        std::vector<bool> cl, cm;
        ct.push_back(job.baseTexts[0]);
        ci.push_back(job.baseIndices[0]);
        cc.push_back(job.baseCosts[0]);
        cl.push_back(job.baseLearned[0]);
        cm.push_back(job.baseMyWord[0]);
        for (size_t i = 1; i < job.baseTexts.size(); ++i) {
          if (job.baseCosts[i] - job.baseCosts[0] <= touchWinMargin ||
              job.sessionWeights.find(job.baseTexts[i]) != job.sessionWeights.end()) {
            ct.push_back(job.baseTexts[i]);
            ci.push_back(job.baseIndices[i]);
            cc.push_back(job.baseCosts[i]);
            cl.push_back(job.baseLearned[i]);
            cm.push_back(job.baseMyWord[i]);
          }
        }
        job.baseTexts = std::move(ct);
        job.baseIndices = std::move(ci);
        job.baseCosts = std::move(cc);
        job.baseLearned = std::move(cl);
        job.baseMyWord = std::move(cm);
        if (job.baseTexts.size() < 2 && job.sessionInject.empty()) {
          want(std::nullopt);
          return;
        }
        // Attach bunsetsu segmentations on long Touch sentences (>=10 kana) for fast localized diff-span scoring.
        if (kLen >= 10 && !pendingNonN && job.sessionInject.empty()) {
          job.conversions = bridge_->nBestConversions(static_cast<int>(job.baseTexts.size()));
        }
      }
      want(std::move(job));
      return;
    }

    // 3. Empty composition: zero-query next-word prediction when live on-screen lmContext_ is non-empty
    // (preserving the empty-field privacy contract: never trigger from RecentContext alone),
    // or prime KV cache on setContext().
    if (paths_.nextWords && (!lmContext_.empty() && lmContext_.back() != '\n')) {
      Job job;
      job.kind = Job::Kind::NextWords;
      job.rev = rev_;
      job.context = effectiveLmContext();
      job.touch = isTouch;
      const auto baseList = base_->candidates(12);
      for (const auto &c : baseList) {
        if (allJapaneseText(c.text)) job.baseTexts.push_back(c.text);
      }
      want(std::move(job));
      return;
    }
    if (fromSetContext) {
      const std::string effCtx = effectiveLmContext();
      if (!effCtx.empty()) {
        Job job;
        job.kind = Job::Kind::Prime;
        job.rev = rev_;
        job.context = effCtx;
        want(std::move(job));
        return;
      }
    }

    want(std::nullopt);
  }

  void want(std::optional<Job> job) {
    std::unique_lock l(mutex_);
    const bool asked = job.has_value();
    const Job::Kind kind = asked ? job->kind : Job::Kind::List;
    wanted_ = std::move(job);
    revNow_ = rev_;
    if (!asked) {
      waitFrom_.reset();
      return;
    }
    askedRev_ = rev_;
    askedKind_ = kind;
    if (!waitFrom_) waitFrom_ = std::chrono::steady_clock::now();
    const uint64_t before = results_;
    wake_.notify_all();
    if (paths_.synchronous) {
      done_.wait(l, [&] { return (resultRev_ == rev_ && results_ != before) || (!loading_ && !model_); });
    }
  }

  void work() {
#ifdef __ANDROID__
    setpriority(PRIO_PROCESS, 0, 5);
#endif
    std::unique_ptr<ja_lm::Model> model;
    {
      TraceSection section("SebType ja load");
      try {
        if (!paths_.model.empty()) {
          model = std::make_unique<ja_lm::Model>(paths_.model, paths_.threads, paths_.polling,
                                                 paths_.modelOffset, paths_.modelLength);
          if (paths_.nextWords) model->setContextBudget(128, 256);
          else model->setContextBudget(192, 320);
        }
      } catch (const std::exception &e) {
        std::fprintf(stderr, "sebtype: %s\n", e.what());
      }
    }
    std::unique_lock l(mutex_);
    loading_ = false;
    model_ = (model != nullptr);
    done_.notify_all();
    if (!model) {
      const bool held = (askedRev_ == revNow_);
      l.unlock();
      if (held && ready_) ready_();
      return;
    }
    model->stale = [this] { return revNow_.load() != working_; };

    for (;;) {
      wake_.wait(l, [&] { return stop_ || wanted_.has_value() || trimWanted_; });
      if (stop_) return;
      if (!wanted_ && trimWanted_) {
        trimWanted_ = false;
        l.unlock();
        model->trim();
        l.lock();
        continue;
      }
      trimWanted_ = false;
      Job job = std::move(*wanted_);
      wanted_.reset();
      working_ = job.rev;
      l.unlock();

      WorkerResult res;
      res.kind = job.kind;
      std::optional<JapaneseRankDump> dump;
      if (job.dump) dump.emplace();

      try {
        if (job.kind == Job::Kind::Prime) {
          model->prime(job.context);
        } else if (job.kind == Job::Kind::NextWords) {
          TraceSection section("SebType ja next");
          const auto words = !job.baseTexts.empty() ? model->nextWordsFast(job.context, job.baseTexts, kNextWords)
                                                    : model->nextWords(job.context, kNextWords);
          for (const auto &w : words) {
            res.items.push_back({{w.text, {}}, -1, {}});
          }
        } else if (job.kind == Job::Kind::Conversion) {
          TraceSection section("SebType ja convert");
          res.conversion = rankConversion(*model, job, dump ? &*dump : nullptr);
        } else {
          TraceSection section("SebType ja rank");
          res.items = rankList(*model, job, dump ? &*dump : nullptr);
        }
      } catch (const std::exception &e) {
        std::fprintf(stderr, "sebtype: %s\n", e.what());
        res = {};
        res.kind = job.kind;
        dump.reset();
      }

      if (dump && job.rev == revNow_ && paths_.onDump) {
        paths_.onDump(*dump);
      }

      if (paths_.rankDelay.count() > 0) {
        std::this_thread::sleep_for(paths_.rankDelay);
      }

      l.lock();
      if (job.rev != revNow_) continue;
      result_ = std::move(res);
      resultRev_ = job.rev;
      if (job.rev == askedRev_) waitFrom_.reset();
      results_++;
      done_.notify_all();
      const bool notifyReady = (job.kind != Job::Kind::Prime);
      l.unlock();
      if (notifyReady && ready_) ready_();
      l.lock();
    }
  }

  ConversionOutcome rankConversion(ja_lm::Model &model, const Job &job, JapaneseRankDump *dump) {
    ConversionOutcome out;
    if (job.conversions.empty()) return out;

    const bool alone = !hasJapaneseText(job.context);
    const float rW = rankWeight(alone);
    const float oPen = ownPenalty(alone);
    const float costScale = alone ? kDefaultAloneCostScale : kDefaultCostScale;
    const int32_t baseCost0 = job.conversions[0].totalCost;

    // Pairwise bunsetsu diff-span extraction: compute common prefix & suffix between the #1 and #2 closest
    // rivals first (so a 3rd candidate differing 30 chars away doesn't blow up the diff window!), then include
    // any other candidate sharing that same prefix & suffix. Keeps EVERY long-sentence score call <= ~18 tokens!
    std::string scoreCtx = job.context;
    std::string scoreTyped = job.typed;
    std::vector<int> activeIdx;
    std::vector<std::string> scoreCands;
    bool usedDiffSpan = false;

    if (job.conversions.size() >= 2 && job.conversions[0].segments.size() >= 2) {
      const auto &s0 = job.conversions[0].segments;
      // Pick the primary rival to anchor diff-span extraction: if #1 differs from #0 only in a
      // kana/katakana variant (e.g. これ vs コレ, 平和 vs へいわ) while #2/#3 differs in a
      // Kanji-vs-Kanji homophone (e.g. 食事料 vs 食事量, 最低 vs 裁定), anchor on the homophone!
      size_t rivalIdx = 1;
      auto diffHasBothKanji = [&](const std::vector<ja::BunsetsuSegment> &sa,
                                  const std::vector<ja::BunsetsuSegment> &sb) -> bool {
        const size_t mn = std::min(sa.size(), sb.size());
        size_t ps = 0;
        while (ps < mn && sa[ps].reading == sb[ps].reading && sa[ps].surface == sb[ps].surface) ++ps;
        size_t ss = 0;
        while (ps + ss < mn && sa[sa.size() - 1 - ss].reading == sb[sb.size() - 1 - ss].reading &&
               sa[sa.size() - 1 - ss].surface == sb[sb.size() - 1 - ss].surface) {
          ++ss;
        }
        std::string da, db;
        for (size_t k = ps; k + ss < sa.size(); ++k) da += sa[k].surface;
        for (size_t k = ps; k + ss < sb.size(); ++k) db += sb[k].surface;
        // Trim common UTF-8 prefix & suffix so okurigana toggles (食べ[すぎ]た vs 食べ[過ぎ]た)
        // aren't mistaken for true Kanji-vs-Kanji homophones (食事[料] vs 食事[量]).
        size_t p = 0;
        while (p < da.size() && p < db.size() && da[p] == db[p]) ++p;
        while (p > 0 && (static_cast<unsigned char>(da[p]) & 0xc0) == 0x80) --p;
        size_t s = 0;
        while (s < da.size() - p && s < db.size() - p && da[da.size() - 1 - s] == db[db.size() - 1 - s]) ++s;
        while (s > 0 && (static_cast<unsigned char>(da[da.size() - s]) & 0xc0) == 0x80) --s;
        const std::string_view ta(da.data() + p, da.size() - p - s);
        const std::string_view tb(db.data() + p, db.size() - p - s);
        return hasKanjiText(ta) && hasKanjiText(tb);
      };
      if (job.conversions.size() >= 3 && !diffHasBothKanji(s0, job.conversions[1].segments)) {
        for (size_t ri = 2; ri < job.conversions.size(); ++ri) {
          if (diffHasBothKanji(s0, job.conversions[ri].segments)) {
            rivalIdx = ri;
            break;
          }
        }
      }
      const auto &s1 = job.conversions[rivalIdx].segments;
      const size_t min01 = std::min(s0.size(), s1.size());

      size_t prefSegs = 0;
      while (prefSegs < min01 && s0[prefSegs].reading == s1[prefSegs].reading &&
             s0[prefSegs].surface == s1[prefSegs].surface) {
        ++prefSegs;
      }
      size_t suffSegs = 0;
      while (prefSegs + suffSegs < min01 &&
             s0[s0.size() - 1 - suffSegs].reading == s1[s1.size() - 1 - suffSegs].reading &&
             s0[s0.size() - 1 - suffSegs].surface == s1[s1.size() - 1 - suffSegs].surface) {
        ++suffSegs;
      }

      if (prefSegs > 0 || suffSegs > 0) {
        std::string prefSurf;
        for (size_t p = 0; p < prefSegs; ++p) prefSurf += s0[p].surface;
        std::string diffRead;
        for (size_t k = prefSegs; k + suffSegs < s0.size(); ++k) diffRead += s0[k].reading;
        // Include 1 short trailing bunsetsu so right-context (particle/verb) informs disambiguation.
        size_t includeSuff = 0;
        if (suffSegs > 0 && kanaCount(diffRead) <= 6) {
          const auto &nextSeg = s0[s0.size() - suffSegs];
          if (kanaCount(nextSeg.reading) <= 4) {
            diffRead += nextSeg.reading;
            includeSuff = 1;
          }
        }
        const size_t diffKana = kanaCount(diffRead);
        if (!diffRead.empty() && diffKana <= 9) {
          // Preserve full preceding context + prefSurf; ja_lm's hysteresis window clamps safely (#815).
          scoreCtx = job.context + prefSurf;
          scoreTyped = std::move(diffRead);
          const size_t maxCands = (diffKana > 6 && job.kanaLen >= 10) ? 2 : (!alone && diffKana <= 5 ? 4 : 3);
          for (size_t i = 0; i < job.conversions.size() && activeIdx.size() < maxCands; ++i) {
            const auto &cs = job.conversions[i].segments;
            if (cs.size() < prefSegs + suffSegs) continue;
            bool matchPref = true;
            for (size_t p = 0; p < prefSegs; ++p) {
              if (cs[p].reading != s0[p].reading || cs[p].surface != s0[p].surface) {
                matchPref = false;
                break;
              }
            }
            bool matchSuff = matchPref;
            for (size_t sf = 0; matchSuff && sf < suffSegs; ++sf) {
              if (cs[cs.size() - 1 - sf].reading != s0[s0.size() - 1 - sf].reading ||
                  cs[cs.size() - 1 - sf].surface != s0[s0.size() - 1 - sf].surface) {
                matchSuff = false;
              }
            }
            if (!matchSuff) continue;
            std::string sub;
            for (size_t k = prefSegs; k + (suffSegs - includeSuff) < cs.size(); ++k) sub += cs[k].surface;
            activeIdx.push_back(static_cast<int>(i));
            scoreCands.push_back(std::move(sub));
          }
          usedDiffSpan = (activeIdx.size() >= 2);
        } else if (diffKana > 9) {
          // Long interior diff (e.g. two separate bunsetsu differ across a 30-kana sentence):
          // align at the first shared reading boundary inside [prefSegs..end-suffSegs) so we decode <= 8 kana!
          size_t i0 = prefSegs, i1 = prefSegs, rb0 = 0, rb1 = 0;
          const size_t end0 = s0.size() - suffSegs, end1 = s1.size() - suffSegs;
          std::string sub0, sub1, subRead;
          while (i0 < end0 && i1 < end1) {
            if (rb0 <= rb1) {
              rb0 += s0[i0].reading.size();
              subRead += s0[i0].reading;
              sub0 += s0[i0].surface;
              ++i0;
            } else {
              rb1 += s1[i1].reading.size();
              sub1 += s1[i1].surface;
              ++i1;
            }
            if (rb0 == rb1 && rb0 > 0) {
              if (sub0 != sub1) break;
              prefSurf += sub0;
              sub0.clear();
              sub1.clear();
              subRead.clear();
            }
          }
          const size_t subKana = kanaCount(subRead);
          if (!subRead.empty() && sub0 != sub1 && subKana <= 8) {
            scoreCtx = job.context + prefSurf;
            scoreTyped = std::move(subRead);
            activeIdx = {0, static_cast<int>(rivalIdx)};
            scoreCands = {std::move(sub0), std::move(sub1)};
            usedDiffSpan = true;
          }
        }
      } else if (job.kanaLen > 8) {
        // Both first and last segments differ on a multi-bunsetsu sentence: align at the first shared reading boundary
        // so we score only the first differing clause instead of decoding 30+ full-sentence tokens.
        size_t i0 = 0, i1 = 0, rb0 = 0, rb1 = 0;
        std::string sub0, sub1, subRead;
        while (i0 < s0.size() && i1 < s1.size()) {
          if (rb0 <= rb1) {
            rb0 += s0[i0].reading.size();
            subRead += s0[i0].reading;
            sub0 += s0[i0].surface;
            ++i0;
          } else {
            rb1 += s1[i1].reading.size();
            sub1 += s1[i1].surface;
            ++i1;
          }
          if (rb0 == rb1 && rb0 > 0) {
            if (sub0 != sub1) break;
            sub0.clear();
            sub1.clear();
            subRead.clear();
          }
        }
        const size_t subKana = kanaCount(subRead);
        if (!subRead.empty() && sub0 != sub1 && subKana <= 8) {
          scoreCtx = job.context;
          scoreTyped = std::move(subRead);
          activeIdx = {0, static_cast<int>(rivalIdx)};
          scoreCands = {std::move(sub0), std::move(sub1)};
          usedDiffSpan = true;
        }
      }
    }

    if (!usedDiffSpan) {
      activeIdx.clear();
      scoreCands.clear();
      // Long unlocalized fallback split: avoid 5-10 ms full-sentence decode.
      if (beamWidth(/*touch=*/false) == 0 && job.conversions.size() >= 2) {
        if ((job.conversions[0].hasFallback && job.kanaLen > 8) ||
            (job.kanaLen > 16 && (job.conversions[1].totalCost - baseCost0) > 450)) {
          out.winIndex = 0;
          out.segments = job.conversions[0].segments;
          return out;
        }
      }
      const bool shortSingleSeg =
          job.conversions[0].segments.size() == 1 && (job.kanaLen <= 5 || (!alone && job.kanaLen <= 6));
      const size_t pcCap = static_cast<size_t>(std::max(5, scoreCount(/*touch=*/false)));
      const size_t maxCands = shortSingleSeg ? std::min<size_t>(job.conversions.size(), pcCap)
                                             : (job.kanaLen > 8 ? 2 : std::min<size_t>(job.conversions.size(), 3));
      for (size_t i = 0; i < job.conversions.size() && i < maxCands; ++i) {
        activeIdx.push_back(static_cast<int>(i));
        scoreCands.push_back(job.conversions[i].text);
      }
    }

    const size_t scoreKana = kanaCount(scoreTyped);
    const bool useCond = scoreKana > 0 && scoreKana <= kMaxScoreKana;
    const bool localAlone = !hasJapaneseText(scoreCtx);
    const float effRW = usedDiffSpan ? rankWeight(localAlone) : rW;
    const float effCostScale = localAlone ? kDefaultAloneCostScale : kDefaultCostScale;

    // Beam generation on PC conversion ONLY when lattice used a fallback or looks like a typo/OOV!
    const int beam = beamWidth(/*touch=*/false);
    const bool looksTypoOrOov =
        job.conversions[0].hasFallback ||
        job.conversions[0].totalCost > static_cast<int32_t>(job.kanaLen) * 2450 + 2000;
    const bool needGen = !usedDiffSpan && useCond && beam > 0 && looksTypoOrOov && job.kanaLen <= 20;

    std::vector<std::pair<size_t, std::pair<std::string, float>>> sessionConvScored;
    if (!usedDiffSpan) {
      for (const auto &[text, w] : job.sessionInject) {
        if (std::ranges::find(scoreCands, text) != scoreCands.end()) continue;
        const size_t sIdx = scoreCands.size();
        scoreCands.push_back(text);
        sessionConvScored.push_back({sIdx, {text, w}});
      }
    }

    std::vector<float> rawScores = useCond
                                       ? (needGen ? model.score(scoreCtx, scoreTyped, scoreCands)
                                                  : model.scoreFast(scoreCtx, scoreTyped, scoreCands))
                                       : model.plain(scoreCtx, scoreCands);

    auto sessionWeightOf = [&](const std::string &text) -> float {
      const auto it = job.sessionWeights.find(text);
      return it == job.sessionWeights.end() ? 0.0f : it->second;
    };

    struct Scored {
      int convIdx = -1;  // >=0: job.conversions[convIdx], -1: generated
      std::string text;
      float raw = -INFINITY;
      float score = -INFINITY;
    };
    std::vector<Scored> pool;
    pool.reserve(activeIdx.size() + sessionConvScored.size() + 4);
    for (size_t k = 0; k < activeIdx.size(); ++k) {
      const int idx = activeIdx[k];
      const float lp = (k < rawScores.size() && std::isfinite(rawScores[k])) ? rawScores[k] : -1e6f;
      const float costDiff = static_cast<float>(std::max<int32_t>(0, job.conversions[static_cast<size_t>(idx)].totalCost - baseCost0));
      const float prior = effRW * std::log1p(static_cast<float>(idx)) + costDiff / effCostScale;
      const std::string &cText = job.conversions[static_cast<size_t>(idx)].text;
      const float boost = kSessionBoost * sessionWeightOf(cText);
      pool.push_back({idx, cText, lp, lp - prior + boost});
    }
    for (const auto &[sIdx, sw] : sessionConvScored) {
      const float lp = (sIdx < rawScores.size() && std::isfinite(rawScores[sIdx])) ? rawScores[sIdx] : -1e6f;
      pool.push_back({-1, sw.first, lp, lp + kSessionBoost * sw.second});
    }

    std::vector<ja_lm::Text> generated;
    if (needGen) {
      const int maxChars = static_cast<int>(std::min<size_t>(job.kanaLen + 3, 22));
      generated = model.generate(scoreCtx, scoreTyped, beam, maxChars);
      if (revNow_ != job.rev) return out;
      for (const auto &g : generated) {
        const bool dup = std::ranges::any_of(pool, [&](const Scored &s) { return s.text == g.text; });
        const bool okLen = generatedLengthPlausible(g.text, job.kanaLen, /*allowPrefixCompletion=*/false);
        const bool okKata = !job.katakanaMode || ja::isKatakanaText(g.text);
        if (!dup && okLen && okKata && std::isfinite(g.logProb)) {
          pool.push_back({-1, g.text, g.logProb, g.logProb - oPen});
        }
      }
    }

    std::vector<size_t> order(pool.size());
    for (size_t i = 0; i < order.size(); ++i) order[i] = i;
    const auto better = [&](size_t a, size_t b) { return pool[a].score > pool[b].score; };
    std::stable_sort(order.begin(), order.end(), better);

    // Optional plain() re-ordering when explicitly enabled via JapaneseModelPaths.
    const int kPl = plainCount();
    std::unordered_map<std::string, float> plainScores;
    if (useCond && kPl > 0 && order.size() > 1 && (plainWeight(false) > 0 || plainWeight(true) > 0)) {
      const size_t nPl = std::min<size_t>(order.size(), static_cast<size_t>(kPl));
      std::vector<std::string> best;
      best.reserve(nPl);
      for (size_t j = 0; j < nPl; ++j) best.push_back(pool[order[j]].text);
      const auto pl = model.plain(scoreCtx, best);
      for (size_t j = 0; j < pl.size(); ++j) {
        if (std::isfinite(pl[j])) {
          plainScores[best[j]] = pl[j];
          pool[order[j]].score += plainWeight(pool[order[j]].convIdx < 0) * pl[j];
        }
      }
      std::stable_sort(order.begin(), order.begin() + static_cast<ptrdiff_t>(nPl), better);
    }

    if (dump) {
      dump->ranked = true;
      dump->touch = false;
      dump->conversion = true;
      dump->alone = alone;
      dump->kanaLen = static_cast<int>(job.kanaLen);
      dump->reading = job.reading;
      dump->context = job.context;
      for (size_t i = 0; i < job.conversions.size(); ++i) {
        const auto it = plainScores.find(job.conversions[i].text);
        const auto actIt = std::ranges::find(activeIdx, static_cast<int>(i));
        const bool isScored = actIt != activeIdx.end();
        const float condVal =
            isScored ? rawScores[static_cast<size_t>(actIt - activeIdx.begin())] : 0.0f;
        dump->base.push_back({static_cast<int>(i), job.conversions[i].text, job.conversions[i].totalCost,
                              job.conversions[i].learned, job.conversions[i].myWord, isScored, condVal,
                              it != plainScores.end() ? it->second : 0.0f});
      }
      for (size_t i = 0; i < generated.size(); ++i) {
        const auto it = plainScores.find(generated[i].text);
        const bool okLen = generatedLengthPlausible(generated[i].text, job.kanaLen, false) &&
                           (!job.katakanaMode || ja::isKatakanaText(generated[i].text));
        dump->generated.push_back({static_cast<int>(i), generated[i].text, generated[i].logProb,
                                   it != plainScores.end() ? it->second : 0.0f, okLen});
      }
    }

    if (order.empty()) return out;
    const Scored &win = pool[order[0]];
    if (win.convIdx >= 0) {
      out.winIndex = win.convIdx;
      out.segments = job.conversions[static_cast<size_t>(win.convIdx)].segments;
      // Collect LM-ranked first-segment alternatives from other scored paths that share the exact same tail,
      // followed by any remaining N-best conversions sharing that exact tail (0 ms, preserves top-3 recall!).
      std::string winTail;
      for (size_t s = 1; s < out.segments.size(); ++s) winTail += out.segments[s].surface;
      auto pushSeg0 = [&](const std::string &candText) {
        std::string s0Alt;
        if (out.segments.size() == 1) {
          s0Alt = candText;
        } else if (!winTail.empty() && candText.size() > winTail.size() && candText.ends_with(winTail)) {
          s0Alt = candText.substr(0, candText.size() - winTail.size());
        }
        if (!s0Alt.empty() && s0Alt != out.segments[0].surface &&
            std::ranges::find(out.firstSegBoost, s0Alt) == out.firstSegBoost.end()) {
          out.firstSegBoost.push_back(std::move(s0Alt));
        }
      };
      for (size_t k = 1; k < order.size(); ++k) pushSeg0(pool[order[k]].text);
      for (const auto &c : job.conversions) pushSeg0(c.text);
    } else {
      out.winIndex = -1;
      out.generatedSurface = win.text;
      for (size_t k = 1; k < order.size(); ++k) {
        out.firstSegBoost.push_back(pool[order[k]].text);
      }
    }
    return out;
  }

  std::vector<Item> rankList(ja_lm::Model &model, const Job &job, JapaneseRankDump *dump) {
    std::string scoreCtx = job.context;
    std::string scoreTyped = job.typed;
    const bool alone = !hasJapaneseText(scoreCtx);
    const float rW = rankWeight(alone);
    const float oPen = ownPenalty(alone);
    const float costScale = alone ? kDefaultAloneCostScale : kDefaultCostScale;

    // On long Touch sentences (>=10 kana) with bunsetsu segmentations, use localized bunsetsu diff-span
    // scoring just like PC conversion: cuts key_ms p95 AND improves long-sentence top-1 accuracy!
    std::vector<size_t> activeBaseIdx;
    std::vector<std::string> scoreCands;
    bool usedDiffSpan = false;
    if (job.conversions.size() >= 2 && job.baseTexts.size() >= 2 &&
        job.conversions[0].text == job.baseTexts[0] && job.conversions[1].text == job.baseTexts[1] &&
        job.conversions[0].segments.size() >= 2) {
      const auto &s0 = job.conversions[0].segments;
      const auto &s1 = job.conversions[1].segments;
      const size_t min01 = std::min(s0.size(), s1.size());
      size_t prefSegs = 0;
      while (prefSegs < min01 && s0[prefSegs].reading == s1[prefSegs].reading &&
             s0[prefSegs].surface == s1[prefSegs].surface) {
        ++prefSegs;
      }
      size_t suffSegs = 0;
      while (prefSegs + suffSegs < min01 &&
             s0[s0.size() - 1 - suffSegs].reading == s1[s1.size() - 1 - suffSegs].reading &&
             s0[s0.size() - 1 - suffSegs].surface == s1[s1.size() - 1 - suffSegs].surface) {
        ++suffSegs;
      }
      if (prefSegs > 0 || suffSegs > 0) {
        std::string prefSurf;
        for (size_t p = 0; p < prefSegs; ++p) prefSurf += s0[p].surface;
        std::string diffRead;
        for (size_t k = prefSegs; k + suffSegs < s0.size(); ++k) diffRead += s0[k].reading;
        size_t includeSuff = 0;
        if (suffSegs > 0 && kanaCount(diffRead) <= 8) {
          const auto &nextSeg = s0[s0.size() - suffSegs];
          if (kanaCount(nextSeg.reading) <= 5) {
            diffRead += nextSeg.reading;
            includeSuff = 1;
          }
        }
        const size_t diffKana = kanaCount(diffRead);
        if (!diffRead.empty() && diffKana <= kMaxScoreKana) {
          scoreCtx = job.context + prefSurf;
          scoreTyped = std::move(diffRead);
          const size_t maxCands = diffKana > 6 ? 2 : 3;
          for (size_t i = 0; i < job.baseTexts.size() && activeBaseIdx.size() < maxCands; ++i) {
            // Find matching conversion in job.conversions
            const auto cit = std::ranges::find(job.conversions, job.baseTexts[i], &ja::RankedConversion::text);
            if (cit == job.conversions.end()) continue;
            const auto &cs = cit->segments;
            if (cs.size() < prefSegs + suffSegs) continue;
            bool ok = true;
            for (size_t p = 0; ok && p < prefSegs; ++p) {
              if (cs[p].reading != s0[p].reading || cs[p].surface != s0[p].surface) ok = false;
            }
            for (size_t sf = 0; ok && sf < suffSegs; ++sf) {
              if (cs[cs.size() - 1 - sf].reading != s0[s0.size() - 1 - sf].reading ||
                  cs[cs.size() - 1 - sf].surface != s0[s0.size() - 1 - sf].surface) {
                ok = false;
              }
            }
            if (!ok) continue;
            std::string sub;
            for (size_t k = prefSegs; k + (suffSegs - includeSuff) < cs.size(); ++k) sub += cs[k].surface;
            activeBaseIdx.push_back(i);
            scoreCands.push_back(std::move(sub));
          }
          usedDiffSpan = (activeBaseIdx.size() >= 2);
        }
      }
    }

    if (!usedDiffSpan) {
      activeBaseIdx.clear();
      scoreCands.clear();
      const size_t maxCands = job.kanaLen > 12 ? std::min<size_t>(job.baseTexts.size(), 2) : job.baseTexts.size();
      for (size_t i = 0; i < maxCands; ++i) {
        activeBaseIdx.push_back(i);
        scoreCands.push_back(job.baseTexts[i]);
      }
    }

    const size_t scoreKana = kanaCount(scoreTyped);
    const bool useCond = scoreKana > 0 && scoreKana <= kMaxScoreKana;
    const bool localAlone = !hasJapaneseText(scoreCtx);
    const float effRW = usedDiffSpan ? rankWeight(localAlone) : rW;
    const float effCostScale = localAlone ? kDefaultAloneCostScale : costScale;

    // Selective beam generation on Touch: run on 2-5 mora prefixes (prefix completion & short typos)
    // or mock engines without ModelBridge (avoids expensive beam search on long clean typing!).
    const int beam = beamWidth(/*touch=*/true);
    const bool allowPrefix = job.kanaLen >= 2 && job.kanaLen <= 5;
    const bool runGen = !usedDiffSpan && useCond && beam > 0 && (allowPrefix || job.baseCosts.empty()) &&
                        (!job.pendingNonN || job.kanaLen <= 5);

    std::vector<std::pair<size_t, std::pair<std::string, float>>> sessionListScored;
    if (!usedDiffSpan) {
      for (const auto &[text, w] : job.sessionInject) {
        if (std::ranges::find(scoreCands, text) != scoreCands.end()) continue;
        const size_t sIdx = scoreCands.size();
        scoreCands.push_back(text);
        sessionListScored.push_back({sIdx, {text, w}});
      }
    }

    std::vector<float> rawScores;
    if (!scoreCands.empty()) {
      rawScores = useCond
                      ? (runGen ? model.score(scoreCtx, scoreTyped, scoreCands)
                                : model.scoreFast(scoreCtx, scoreTyped, scoreCands))
                      : model.plain(scoreCtx, scoreCands);
    }

    auto sessionWeightOf = [&](const std::string &text) -> float {
      const auto it = job.sessionWeights.find(text);
      return it == job.sessionWeights.end() ? 0.0f : it->second;
    };

    struct Scored {
      Item item;
      float raw = -INFINITY;
      float score = -INFINITY;
    };
    std::vector<Scored> pool;
    pool.reserve(activeBaseIdx.size() + sessionListScored.size() + 6);
    const int32_t baseCost0 = !job.baseCosts.empty() ? job.baseCosts[0] : 0;
    for (size_t k = 0; k < activeBaseIdx.size(); ++k) {
      const size_t i = activeBaseIdx[k];
      const float lp = (k < rawScores.size() && std::isfinite(rawScores[k])) ? rawScores[k] : -1e6f;
      Item it;
      it.candidate.text = job.baseTexts[i];
      it.candidate.learned = (i < job.baseLearned.size() && job.baseLearned[i]) ||
                             (i < job.baseMyWord.size() && job.baseMyWord[i]);
      it.baseIdx = job.baseIndices[i];
      it.reading = job.reading;
      const float costDiff = (i < job.baseCosts.size() && job.baseCosts[i] > baseCost0)
                                 ? static_cast<float>(job.baseCosts[i] - baseCost0)
                                 : 0.0f;
      const float prior = effRW * std::log1p(static_cast<float>(i)) + costDiff / effCostScale;
      const float boost = kSessionBoost * sessionWeightOf(it.candidate.text);
      pool.push_back({std::move(it), lp, lp - prior + boost});
    }
    for (const auto &[sIdx, sw] : sessionListScored) {
      const float lp = (sIdx < rawScores.size() && std::isfinite(rawScores[sIdx])) ? rawScores[sIdx] : -1e6f;
      Item it;
      it.candidate.text = sw.first;
      it.baseIdx = -1;
      it.reading = job.reading;
      it.learnable = false;
      pool.push_back({std::move(it), lp, lp + kSessionBoost * sw.second});
    }

    std::vector<ja_lm::Text> generated;
    if (runGen) {
      const int maxChars = allowPrefix ? static_cast<int>(std::min<size_t>(job.kanaLen + 6, 11))
                                       : static_cast<int>(std::min<size_t>(job.kanaLen + 3, 16));
      generated = model.generate(scoreCtx, scoreTyped, beam, maxChars);
      if (revNow_ != job.rev) return {};
      for (size_t gi = 0; gi < generated.size(); ++gi) {
        const auto &g = generated[gi];
        const bool dup = std::ranges::any_of(pool, [&](const Scored &s) { return s.item.candidate.text == g.text; });
        const bool okLen = generatedLengthPlausible(g.text, job.kanaLen, allowPrefix);
        const bool okKata = !job.katakanaMode || ja::isKatakanaText(g.text);
        if (!dup && okLen && okKata && std::isfinite(g.logProb)) {
          Item it;
          it.candidate.text = g.text;
          it.baseIdx = -1;
          it.reading = job.reading;
          // Never learn LM suggestions produced from partial prefixes or leftover pending ASCII romaji.
          it.learnable = !job.pendingNonN && !allowPrefix && !job.reading.empty();
          // Mildly extra penalty on 2nd generated item and on 3+-mora completions so exact proper-noun
          // candidates aren't pushed out of top-3 while prefix prediction keeps full strength on 2-3 moras.
          float pen = oPen + (gi > 0 ? 0.8f : 0.0f);
          const size_t gChars = ja::utf8CharCount(g.text);
          if (job.kanaLen >= 3) pen += 1.0f;
          if (job.kanaLen >= 4 && gChars >= job.kanaLen) pen += 0.9f;
          // When base already has a clean dictionary match (not a single-char fallback) for a 3+ mora reading,
          // strongly penalize shorter unrelated generated words (e.g. さきお -> 最大) while preserving typo recovery.
          const bool baseLooksClean = !job.baseCosts.empty() &&
                                      job.baseCosts[0] < static_cast<int32_t>(job.kanaLen) * 2800 + 4500;
          if (baseLooksClean && job.kanaLen >= 3 && gChars < job.kanaLen) pen += 2.2f;
          pool.push_back({std::move(it), g.logProb, g.logProb - pen});
        }
      }
    }

    std::vector<size_t> order(pool.size());
    for (size_t i = 0; i < order.size(); ++i) order[i] = i;
    const auto better = [&](size_t a, size_t b) { return pool[a].score > pool[b].score; };
    std::stable_sort(order.begin(), order.end(), better);

    const int kPl = plainCount();
    std::unordered_map<std::string, float> plainScores;
    if (useCond && kPl > 0 && order.size() > 1 && (plainWeight(false) > 0 || plainWeight(true) > 0)) {
      const size_t nPl = std::min<size_t>(order.size(), static_cast<size_t>(kPl));
      std::vector<std::string> best;
      best.reserve(nPl);
      for (size_t j = 0; j < nPl; ++j) best.push_back(pool[order[j]].item.candidate.text);
      const auto pl = model.plain(scoreCtx, best);
      for (size_t j = 0; j < pl.size(); ++j) {
        if (std::isfinite(pl[j])) {
          plainScores[best[j]] = pl[j];
          pool[order[j]].score += plainWeight(pool[order[j]].item.baseIdx < 0) * pl[j];
        }
      }
      std::stable_sort(order.begin(), order.begin() + static_cast<ptrdiff_t>(nPl), better);
    }

    if (dump) {
      dump->ranked = true;
      dump->touch = job.touch;
      dump->conversion = false;
      dump->alone = alone;
      dump->kanaLen = static_cast<int>(job.kanaLen);
      dump->reading = job.reading;
      dump->context = job.context;
      for (size_t i = 0; i < job.baseTexts.size(); ++i) {
        const auto it = plainScores.find(job.baseTexts[i]);
        const auto actIt = std::ranges::find(activeBaseIdx, i);
        const bool isScored = actIt != activeBaseIdx.end();
        const float condVal =
            isScored ? rawScores[static_cast<size_t>(actIt - activeBaseIdx.begin())] : 0.0f;
        dump->base.push_back({job.baseIndices[i], job.baseTexts[i],
                              i < job.baseCosts.size() ? job.baseCosts[i] : 0,
                              i < job.baseLearned.size() && job.baseLearned[i],
                              i < job.baseMyWord.size() && job.baseMyWord[i], isScored, condVal,
                              it != plainScores.end() ? it->second : 0.0f});
      }
      for (size_t i = 0; i < generated.size(); ++i) {
        const auto it = plainScores.find(generated[i].text);
        const bool okLen = generatedLengthPlausible(generated[i].text, job.kanaLen, allowPrefix) &&
                           (!job.katakanaMode || ja::isKatakanaText(generated[i].text));
        dump->generated.push_back({static_cast<int>(i), generated[i].text, generated[i].logProb,
                                   it != plainScores.end() ? it->second : 0.0f, okLen});
      }
    }

    std::vector<Item> out;
    out.reserve(order.size());
    for (size_t idx : order) out.push_back(std::move(pool[idx].item));
    return out;
  }

  std::unique_ptr<Engine> base_;
  ja::ModelBridge *bridge_ = nullptr;
  JapaneseModelPaths paths_;
  std::function<void()> ready_;
  Field field_ = Field::Text;
  Keys keys_ = Keys::Kana;
  bool learning_ = true;
  const RecentContext *recent_ = nullptr;
  std::string recentScope_;
  std::string context_;
  std::string lmContext_;
  std::string commit_;

  // Engine-thread state
  uint64_t rev_ = 0;
  std::vector<Item> shown_;
  uint64_t shownRev_ = ~uint64_t{0};
  bool modelShown_ = false;
  bool paging_ = false;
  bool shownComposing_ = false;
  std::string shownInput_;
  std::string shownPreedit_;
  Field shownField_ = Field::Text;
  std::string shownContext_;
  uint64_t appliedConversionRev_ = ~uint64_t{0};
  int highlight_ = 0;
  std::optional<std::chrono::steady_clock::time_point> heldUntil_;
  uint64_t shownResult_ = 0;

  // Worker-thread synchronization
  std::thread worker_;
  std::mutex mutex_;
  std::condition_variable wake_, done_;
  bool stop_ = false;
  bool loading_ = true;
  bool model_ = false;
  bool trimWanted_ = false;
  std::optional<Job> wanted_;
  WorkerResult result_;
  uint64_t resultRev_ = ~uint64_t{0};
  std::atomic<uint64_t> results_{0};
  uint64_t askedRev_ = ~uint64_t{0};
  Job::Kind askedKind_ = Job::Kind::List;
  std::optional<std::chrono::steady_clock::time_point> waitFrom_;
  std::atomic<uint64_t> revNow_{0};
  std::atomic<uint64_t> working_{~uint64_t{0}};
};

}  // namespace

std::unique_ptr<Engine> withJapaneseModel(std::unique_ptr<Engine> base, const JapaneseModelPaths &paths,
                                          std::function<void()> ready) {
  return std::make_unique<JapaneseModel>(std::move(base), paths, std::move(ready));
}

}  // namespace sebtype
