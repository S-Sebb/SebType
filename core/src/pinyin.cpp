// SebType core: 中文 Pinyin Engine implementation (makePinyin). Pure C++20 STL, zero external deps. Apache-2.0, SebType.
#include <sebtype/hosts.h>
#include <sebtype/recent_context.h>

#include "pinyin_dict.h"
#include "pinyin_lattice.h"
#include "pinyin_store.h"

#include <algorithm>
#include <cerrno>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <ctime>
#include <limits>
#include <memory>
#include <string>
#include <string_view>
#include <unordered_set>
#include <utility>
#include <vector>

namespace sebtype {

namespace {

namespace ks {
constexpr uint32_t space = 0x0020;
constexpr uint32_t BackSpace = 0xff08;
constexpr uint32_t Return = 0xff0d;
constexpr uint32_t Escape = 0xff1b;
constexpr uint32_t Left = 0xff51;
constexpr uint32_t Up = 0xff52;
constexpr uint32_t Right = 0xff53;
constexpr uint32_t Down = 0xff54;
constexpr uint32_t Page_Up = 0xff55;
constexpr uint32_t Page_Down = 0xff56;
constexpr uint32_t KP_Enter = 0xff8d;
constexpr uint32_t KP_0 = 0xffb0;
constexpr uint32_t KP_9 = 0xffb9;
constexpr uint32_t Shift_R = 0xffe2;
constexpr uint32_t Caps_Lock = 0xffe5;
constexpr uint32_t Delete = 0xffff;
}  // namespace ks

int digitOf(uint32_t sym) {
  if (sym >= '0' && sym <= '9') return static_cast<int>(sym - '0');
  if (sym >= ks::KP_0 && sym <= ks::KP_9) return static_cast<int>(sym - ks::KP_0);
  return -1;
}

bool isCommittingPunct(uint32_t sym) {
  if (sym < 0x21 || sym > 0x7e) return false;
  const char c = static_cast<char>(sym);
  if ((c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9')) return false;
  return c != '\'' && c != '-' && c != '=' && c != '[' && c != ']';
}

std::string zhNum(int n) {
  static constexpr const char *kDigits[] = {"〇", "一", "二", "三", "四", "五", "六", "七", "八", "九"};
  if (n < 10) return kDigits[std::clamp(n, 0, 9)];
  if (n < 20) return std::string("十") + (n % 10 ? kDigits[n % 10] : "");
  std::string out = std::string(kDigits[n / 10]) + "十";
  if (n % 10) out += kDigits[n % 10];
  return out;
}

std::string zhYear(int year) {
  static constexpr const char *kDigits[] = {"〇", "一", "二", "三", "四", "五", "六", "七", "八", "九"};
  std::string out;
  for (char c : std::to_string(year)) {
    if (c >= '0' && c <= '9') out += kDigits[c - '0'];
  }
  return out;
}

std::string ordinalSuffix(int day) {
  if (day >= 11 && day <= 13) return "th";
  switch (day % 10) {
    case 1: return "st";
    case 2: return "nd";
    case 3: return "rd";
    default: return "th";
  }
}

std::vector<std::string> dateTimeCandidates(std::string_view code) {
  if (code != "rq" && code != "sj" && code != "xq" && code != "dt" && code != "ts" && code != "rqzh" && code != "rqen")
    return {};
  std::time_t tt = 0;
  std::tm lt{};
  bool haveTm = false;
  if (const char *fixed = std::getenv("SEBTYPE_PINYIN_FIXED_TIME"); fixed && *fixed) {
    char *end = nullptr;
    errno = 0;
    const long long parsed = std::strtoll(fixed, &end, 10);
    if (errno == 0 && end != fixed && *end == '\0' && parsed >= 0 &&
        parsed <= static_cast<long long>(std::numeric_limits<std::time_t>::max())) {
      const std::time_t cand = static_cast<std::time_t>(parsed);
      std::tm utc{};
#ifdef _WIN32
      const bool ok = gmtime_s(&utc, &cand) == 0;
#else
      const bool ok = gmtime_r(&cand, &utc) != nullptr;
#endif
      if (ok && utc.tm_year >= 70 && utc.tm_year <= 8099) {
        tt = cand;
        lt = utc;
        haveTm = true;
      }
    }
  }
  if (!haveTm) {
    tt = std::chrono::system_clock::to_time_t(std::chrono::system_clock::now());
#ifdef _WIN32
    localtime_s(&lt, &tt);
#else
    localtime_r(&tt, &lt);
#endif
  }
  const int Y = lt.tm_year + 1900;
  const int M = lt.tm_mon + 1;
  const int D = lt.tm_mday;
  const int h = lt.tm_hour;
  const int m = lt.tm_min;
  const int s = lt.tm_sec;
  const int w = std::clamp(lt.tm_wday, 0, 6);

  char buf[64];
  std::vector<std::string> out;
  if (code == "rq") {
    std::snprintf(buf, sizeof(buf), "%04d-%02d-%02d", Y, M, D);
    out.emplace_back(buf);
    std::snprintf(buf, sizeof(buf), "%04d年%d月%d日", Y, M, D);
    out.emplace_back(buf);
    std::snprintf(buf, sizeof(buf), "%04d/%02d/%02d", Y, M, D);
    out.emplace_back(buf);
    std::snprintf(buf, sizeof(buf), "%04d.%02d.%02d", Y, M, D);
    out.emplace_back(buf);
  } else if (code == "sj") {
    std::snprintf(buf, sizeof(buf), "%02d:%02d", h, m);
    out.emplace_back(buf);
    std::snprintf(buf, sizeof(buf), "%02d:%02d:%02d", h, m, s);
    out.emplace_back(buf);
  } else if (code == "xq") {
    static constexpr const char *kDays[] = {"日", "一", "二", "三", "四", "五", "六"};
    out.emplace_back(std::string("星期") + kDays[w]);
    out.emplace_back(std::string("礼拜") + kDays[w]);
    out.emplace_back(std::string("周") + kDays[w]);
  } else if (code == "dt") {
    std::snprintf(buf, sizeof(buf), "%04d-%02d-%02d %02d:%02d:%02d", Y, M, D, h, m, s);
    out.emplace_back(buf);
    std::snprintf(buf, sizeof(buf), "%04d-%02d-%02dT%02d:%02d:%02d", Y, M, D, h, m, s);
    out.emplace_back(buf);
    std::snprintf(buf, sizeof(buf), "%04d%02d%02d%02d%02d%02d", Y, M, D, h, m, s);
    out.emplace_back(buf);
  } else if (code == "ts") {
    out.emplace_back(std::to_string(static_cast<long long>(tt)));
  } else if (code == "rqzh") {
    out.emplace_back(zhYear(Y) + "年" + zhNum(M) + "月" + zhNum(D) + "日");
    std::snprintf(buf, sizeof(buf), "%04d年%d月%d日", Y, M, D);
    out.emplace_back(buf);
  } else if (code == "rqen") {
    static constexpr const char *kMonths[] = {"January",   "February", "March",    "April",
                                              "May",       "June",     "July",     "August",
                                              "September", "October",  "November", "December"};
    const char *mon = kMonths[std::clamp(M - 1, 0, 11)];
    std::snprintf(buf, sizeof(buf), "%s %d%s, %04d", mon, D, ordinalSuffix(D).c_str(), Y);
    out.emplace_back(buf);
    std::snprintf(buf, sizeof(buf), "%d %s %04d", D, mon, Y);
    out.emplace_back(buf);
  }
  return out;
}

class PinyinEngine final : public Engine {
 public:
  explicit PinyinEngine(const PinyinPaths &paths) {
    if (!paths.dictFile.empty()) dict_.openFile(paths.dictFile, paths.dictOffset, paths.dictLength);
    lattice_.init(&dict_, paths.touch);
    store_.init(paths.userDir, &dict_);
  }

  bool key(const Key &k) override {
    if (k.release) return false;
    if (k.sym == ks::Caps_Lock) {
      if (!(k.mods & (mod::Ctrl | mod::Alt | mod::Super))) {
        const bool nextCaps = !(k.mods & mod::Lock);
        if (!capsLock_ && nextCaps) latinBeforeCaps_ = latin_;
        bool restore = false;
        if (capsLock_ && !nextCaps) {
          restore = latinBeforeCaps_;
          latinBeforeCaps_ = false;
        }
        capsLock_ = nextCaps;
        setLatin(nextCaps ? true : restore);
      }
      return false;
    }
    if (plain_ || !dict_.valid()) return false;
    if (latin_) return false;
    if (k.mods & mod::Lock) {
      if (composing()) {
        commit_ += rawInput_;
        clear();
      }
      contextBefore_.clear();
      return false;
    }

    const bool hasCtrl = (k.mods & mod::Ctrl) != 0;
    const bool hasAltOrSuper = (k.mods & (mod::Alt | mod::Super)) != 0;
    const bool hasShift = (k.mods & mod::Shift) != 0;

    if (hasAltOrSuper) return false;

    // Ctrl+Delete: delete/tombstone highlighted learned candidate while composing
    if (hasCtrl && k.sym == ks::Delete && composing()) {
      ensureCandidates(highlighted_ + 1);
      if (highlighted_ >= 0 && highlighted_ < static_cast<int>(cands_.size())) {
        const auto &c = cands_[highlighted_];
        if (c.learned && !c.canonicalCode.empty()) {
          store_.removeLearned(c.canonicalCode, c.text);
          invalidate();
        }
      }
      return true;
    }
    // Ctrl+BackSpace: clear entire composition
    if (hasCtrl && k.sym == ks::BackSpace && composing()) {
      clear();
      return true;
    }
    if (hasCtrl) return false;

    // 9-key (T9 / 九宫格) digit keys 2..9 and syllable separator key 1 (#739)
    if (keys_ == Keys::NineKey && !hasShift) {
      if (const int d = digitOf(k.sym); d >= 2 && d <= 9) {
        if (composing() && !isNineKeySession()) {
          selectAt(highlighted_);
          if (composing()) flush();
        }
        lastCommittedDigit_ = false;
        lastDigitSep_ = 0;
        trimLockedSylsAfter(cursorPos_);
        rawInput_.insert(cursorPos_, 1, static_cast<char>('0' + d));
        ++cursorPos_;
        highlighted_ = 0;
        invalidate();
        return true;
      } else if (d == 1 && composing() && isNineKeySession()) {
        insertNineKeySeparator();
        return true;
      } else if (d == 0 && composing() && isNineKeySession()) {
        return true;
      }
    }

    // Lowercase pinyin letters (a-z)
    if (!hasShift && k.sym >= 'a' && k.sym <= 'z') {
      if (composing() && isNineKeySession()) {
        selectAt(highlighted_);
        if (composing()) flush();
      }
      lastCommittedDigit_ = false;
      lastDigitSep_ = 0;
      rawInput_.insert(cursorPos_, 1, static_cast<char>(k.sym));
      ++cursorPos_;
      highlighted_ = 0;
      invalidate();
      return true;
    }

    // Syllable separator apostrophe while composing
    if (k.sym == '\'' && composing()) {
      if (isNineKeySession()) {
        insertNineKeySeparator();
      } else if (cursorPos_ > activeStart() && rawInput_[cursorPos_ - 1] != '\'') {
        rawInput_.insert(cursorPos_, 1, '\'');
        ++cursorPos_;
        highlighted_ = 0;
        invalidate();
      }
      return true;
    }

    // Editing & navigation keys while composing
    if (composing()) {
      if (k.sym == ks::space) {
        selectAt(highlighted_);
        return true;
      }
      if (const int d = digitOf(k.sym); !isNineKeySession() && d >= 0 && d <= 9) {
        const int slot = d == 0 ? 9 : (d - 1);
        if (slot < pageSize_) {
          const int pageStart = highlighted_ / pageSize_ * pageSize_;
          const int idx = pageStart + slot;
          ensureCandidates(idx + 1);
          if (idx < static_cast<int>(cands_.size())) selectAt(idx);
          return true;
        }
        return true;
      }
      if (k.sym == ks::Return || k.sym == ks::KP_Enter) {
        std::string out;
        for (const auto &sp : locked_) out += sp.simplifiedText;
        if (traditional_ && !out.empty()) out = dict_.toTraditional(out);
        if (isNineKeySession()) {
          const std::string_view active = activeInputView();
          std::string shown(active);
          if (!active.empty()) {
            ensureCandidates(1);
            if (!cands_.empty() && !cands_[0].preedit.empty() && cands_[0].rawEnd == active.size()) {
              shown = cands_[0].preedit;
            }
            // Commit clean pinyin letters, preserving only explicit user-typed '\'' separators (not lock-inserted ones)
            std::string clean;
            clean.reserve(shown.size());
            size_t ai = 0;
            while (ai < active.size() && active[ai] == '\'') ++ai;
            for (char c : shown) {
              if (c == ' ' || c == '\'') continue;
              clean.push_back(c);
              if (ai < active.size()) ++ai;
              if (ai < active.size() && active[ai] == '\'') {
                clean.push_back('\'');
                while (ai < active.size() && active[ai] == '\'') ++ai;
              }
            }
            out += clean;
          }
        } else {
          out.append(activeInputView());
        }
        commit_ += out;
        appendContext(out);
        lastCommittedDigit_ = false;
        lastDigitSep_ = 0;
        clear();
        return true;
      }
      if (k.sym == ks::Escape) {
        clear();
        return true;
      }
      if (k.sym == ks::BackSpace) {
        if (!lockedSyls_.empty()) {
          if (cursorPos_ > lockedSyls_.back().nextPos) {
            rawInput_.erase(cursorPos_ - 1, 1);
            --cursorPos_;
          } else if (cursorPos_ > lockedSyls_.back().rawEnd && rawInput_[cursorPos_ - 1] == '\'') {
            rawInput_.erase(cursorPos_ - 1, 1);
            --cursorPos_;
            lockedSyls_.back().nextPos = cursorPos_;
          } else {
            lockedSyls_.pop_back();
          }
          highlighted_ = 0;
          invalidate();
        } else if (!locked_.empty()) {
          locked_.pop_back();
          cursorPos_ = rawInput_.size();
          highlighted_ = 0;
          invalidate();
        } else if (cursorPos_ > 0) {
          rawInput_.erase(cursorPos_ - 1, 1);
          --cursorPos_;
          highlighted_ = 0;
          invalidate();
        }
        return true;
      }
      if (k.sym == ks::Delete) {
        if (cursorPos_ < rawInput_.size()) {
          trimLockedSylsAfter(cursorPos_);
          rawInput_.erase(cursorPos_, 1);
          highlighted_ = 0;
          invalidate();
        }
        return true;
      }
      if (k.sym == ks::Up) {
        if (highlighted_ > 0) --highlighted_;
        return true;
      }
      if (k.sym == ks::Down) {
        ensureCandidates(highlighted_ + 2);
        if (highlighted_ + 1 < static_cast<int>(cands_.size())) ++highlighted_;
        return true;
      }
      if (k.sym == ks::Page_Up || k.sym == '-') {
        changePage(false);
        return true;
      }
      if (k.sym == ks::Page_Down || k.sym == '=') {
        changePage(true);
        return true;
      }
      if (k.sym == ks::Left) {
        moveCursorStep(false, hasShift);
        return true;
      }
      if (k.sym == ks::Right) {
        moveCursorStep(true, hasShift);
        return true;
      }
      if (k.sym == '[' || k.sym == ']') {
        selectCharacter(k.sym == '[');
        return true;
      }
      // Committing punctuation: finish composition completely before emitting punctuation
      if (isCommittingPunct(k.sym)) {
        selectAt(highlighted_);
        if (composing()) flush();
        return handlePunctuation(static_cast<char>(k.sym));
      }
      // Uppercase letter while composing: finish composition before passing uppercase through
      if (k.sym >= 'A' && k.sym <= 'Z') {
        selectAt(highlighted_);
        if (composing()) flush();
        lastCommittedDigit_ = false;
        lastDigitSep_ = 0;
        return false;
      }
      return false;
    }

    // Not composing: track ASCII digits for digit_separators, handle full-width Chinese punctuation
    if (digitOf(k.sym) >= 0) {
      lastCommittedDigit_ = true;
      lastDigitSep_ = 0;
      contextBefore_.clear();
      return false;
    }
    if (k.sym >= 0x21 && k.sym <= 0x7e) {
      const char ch = static_cast<char>(k.sym);
      if (handlePunctuation(ch)) return true;
      lastCommittedDigit_ = false;
      lastDigitSep_ = 0;
      contextBefore_.clear();
      return false;
    }
    if (k.sym == ks::BackSpace) {
      RecentContext::popLastUtf8Char(contextBefore_);
    } else if (k.sym == ks::Return || k.sym == ks::KP_Enter || k.sym == ks::space ||
               k.sym == ks::Left || k.sym == ks::Right || k.sym == ks::Up || k.sym == ks::Down) {
      contextBefore_.clear();
    }
    lastCommittedDigit_ = false;
    lastDigitSep_ = 0;
    return false;
  }

  std::string takeCommit() override { return std::exchange(commit_, {}); }

  Preedit preedit() override { return preeditWithCandidate(0); }

  Preedit preeditFor(int index) override { return preeditWithCandidate(index); }

  Preedit preeditWithCandidate(int index) {
    Preedit p;
    if (!composing()) return p;
    std::string lockedText;
    for (const auto &sp : locked_) lockedText += sp.simplifiedText;
    if (traditional_ && !lockedText.empty()) lockedText = dict_.toTraditional(lockedText);
    if (!lockedText.empty()) p.segments.push_back({lockedText, true, false});

    const std::string_view active = activeInputView();
    std::string shown(active);
    if (!active.empty()) {
      const int want = index >= 0 ? (index + 1) : 1;
      ensureCandidates(want);
      if (index >= 0 && index < static_cast<int>(cands_.size()) && !cands_[index].preedit.empty() &&
          cands_[index].rawEnd == active.size()) {
        shown = cands_[index].preedit;
      } else if (!cands_.empty() && !cands_[0].preedit.empty() && cands_[0].rawEnd == active.size()) {
        shown = cands_[0].preedit;
      }
      if (isNineKeySession() && active.back() == '\'' && !shown.empty() && shown.back() != '\'') {
        shown.push_back('\'');
      }
      p.segments.push_back({shown, true, true});
    }
    // Keep cursor=0 during normal typing at end of composition (matching SebType's PC composition contract),
    // and reflect the exact byte position inside the displayed preedit when moved via Left/Right/moveCursor.
    if (cursorPos_ >= rawInput_.size()) {
      p.cursor = 0;
    } else if (isNineKeySession()) {
      const size_t targetRaw = cursorPos_ > activeStart() ? (cursorPos_ - activeStart()) : 0;
      size_t targetDigits = 0;
      for (size_t i = 0; i < targetRaw && i < active.size(); ++i) {
        if (active[i] != '\'') ++targetDigits;
      }
      size_t rawSeen = 0, preOff = 0;
      while (preOff < shown.size() && rawSeen < targetDigits) {
        if (shown[preOff] == ' ' || shown[preOff] == '\'') {
          ++preOff;
          continue;
        }
        ++preOff;
        ++rawSeen;
      }
      p.cursor = static_cast<int>(lockedText.size() + preOff);
    } else {
      const size_t targetRaw = cursorPos_ > activeStart() ? (cursorPos_ - activeStart()) : 0;
      size_t rawSeen = 0, preOff = 0;
      while (preOff < shown.size() && rawSeen < targetRaw) {
        if (shown[preOff] == ' ') {
          ++preOff;
          continue;
        }
        ++preOff;
        ++rawSeen;
      }
      p.cursor = static_cast<int>(lockedText.size() + preOff);
    }
    return p;
  }

  std::string unfinished() override {
    std::string s = preedit().text();
    std::erase(s, ' ');
    return s;
  }

  std::string input() override { return rawInput_; }
  std::string activeInput() override { return std::string(activeInputView()); }

  bool composing() override { return !rawInput_.empty(); }

  void flush() override {
    if (!composing()) return;
    std::string out;
    for (const auto &sp : locked_) out += sp.simplifiedText;
    const std::string_view active = activeInputView();
    if (!active.empty()) {
      ensureCandidates(1);
      if (!cands_.empty()) out += cands_[0].text;
      else out.append(active);
    }
    appendContext(out);
    if (traditional_) out = dict_.toTraditional(out);
    commit_ += out;
    clear();
  }

  void flushInput() override {
    commit_ += rawInput_;
    contextBefore_.clear();
    clear();
  }

  void clear() override {
    rawInput_.clear();
    locked_.clear();
    lockedSyls_.clear();
    cursorPos_ = 0;
    highlighted_ = 0;
    invalidate();
  }

  int pageSize() override { return pageSize_; }

  bool candidateAt(int index, Candidate &out) override {
    if (!composing() || index < 0) return false;
    ensureCandidates(index + 1);
    if (index >= static_cast<int>(cands_.size())) return false;
    out = toPublicCandidate(cands_[index], index == 0);
    return true;
  }

  int highlighted() override { return composing() ? highlighted_ : -1; }

  void selectAt(int index) override {
    if (!composing() || index < 0) return;
    ensureCandidates(index + 1);
    if (index >= static_cast<int>(cands_.size())) return;
    const pinyin::DecodedCandidate cand = cands_[index];
    const size_t newEnd = activeStart() + cand.rawEnd;

    if (newEnd < rawInput_.size()) {
      // Partial pick: lock prefix and continue decoding remainder
      locked_.push_back({activeStart(), newEnd, cand.text, cand.canonicalCode});
      std::erase_if(lockedSyls_, [newEnd](const pinyin::LockedSyllable &ls) { return ls.rawStart < newEnd; });
      size_t expectedStart = newEnd;
      while (expectedStart < rawInput_.size() && rawInput_[expectedStart] == '\'') ++expectedStart;
      if (!lockedSyls_.empty() && lockedSyls_.front().rawStart != expectedStart) lockedSyls_.clear();
      if (cursorPos_ < newEnd) cursorPos_ = newEnd;
      highlighted_ = 0;
      invalidate();
      return;
    }

    // Full composition commit
    std::string fullSimp;
    std::string fullCode;
    for (const auto &sp : locked_) {
      fullSimp += sp.simplifiedText;
      if (!sp.canonicalCode.empty()) {
        if (!fullCode.empty()) fullCode += ' ';
        fullCode += sp.canonicalCode;
      }
    }
    fullSimp += cand.text;
    if (!cand.canonicalCode.empty()) {
      if (!fullCode.empty()) fullCode += ' ';
      fullCode += cand.canonicalCode;
    }

    // Learn only Han phrases/words (skip date/time, emoji, ASCII English).
    // For multi-segment commits (!locked_.empty()), also learn each explicitly-selected 2+ char Han span
    // (deduplicated within the commit, skipping lattice-composed Space remainders) so tapping a prefix like
    // 诗情画意 inside a longer composition remembers it standalone too.
    if (learning_) {
      std::unordered_set<std::string> learnedSpans;
      auto learnHan = [&](const std::string &code, const std::string &text, size_t minChars) {
        if (code.empty() || text.empty()) return;
        const auto cps = pinyin::utf8Codepoints(text);
        if (cps.size() < minChars || !std::ranges::all_of(cps, pinyin::isHan)) return;
        std::string key;
        key.reserve(code.size() + 1 + text.size());
        key.append(code);
        key.push_back('\0');
        key.append(text);
        if (!learnedSpans.insert(std::move(key)).second) return;
        store_.learn(code, text, true);
      };
      learnHan(fullCode, fullSimp, 1);
      if (!locked_.empty()) {
        for (const auto &sp : locked_) {
          if (sp.simplifiedText != fullSimp) learnHan(sp.canonicalCode, sp.simplifiedText, 2);
        }
        if (cand.text != fullSimp && (!cand.sentence || index > 0)) {
          learnHan(cand.canonicalCode, cand.text, 2);
        }
      }
    }

    commit_ += traditional_ ? dict_.toTraditional(fullSimp) : fullSimp;
    appendContext(fullSimp);
    lastCommittedDigit_ = false;
    lastDigitSep_ = 0;
    clear();
  }

  void highlightAt(int index) override {
    if (!composing() || index < 0) return;
    ensureCandidates(index + 1);
    if (index < static_cast<int>(cands_.size())) highlighted_ = index;
  }

  std::vector<Candidate> candidates(int max) override {
    std::vector<Candidate> out;
    if (!composing() || max <= 0) return out;
    ensureCandidates(max);
    const int n = std::min<int>(max, static_cast<int>(cands_.size()));
    out.reserve(n);
    for (int i = 0; i < n; ++i) out.push_back(toPublicCandidate(cands_[i], i == 0));
    return out;
  }

  bool latin() override { return latin_; }
  void setLatin(bool on) override {
    if (on && composing()) {
      commit_ += rawInput_;
      clear();
    }
    if (on) contextBefore_.clear();
    latin_ = on;
    lastCommittedDigit_ = false;
    lastDigitSep_ = 0;
  }
  bool shiftTapSwitches(uint32_t sym) override { return sym != ks::Shift_R; }

  bool alternate() override { return traditional_; }
  void setAlternate(bool on) override {
    if (traditional_ == on) return;
    traditional_ = on;
  }

  bool corrects() override { return dict_.valid() && !isNineKeySession(); }

  std::vector<Candidate> corrections(const std::string &letters, int max) override {
    std::vector<Candidate> out;
    if (!dict_.valid() || letters.empty() || max <= 0) return out;
    const auto corr = lattice_.decodeCorrections(letters, max);
    out.reserve(corr.size());
    for (const auto &c : corr) out.push_back({c.text, c.comment, false, c.sentence});
    return out;
  }

  void learn(const std::string &code, const std::string &text) override {
    if (!dict_.valid() || code.empty() || text.empty()) return;
    const auto cps = pinyin::utf8Codepoints(text);
    if (cps.empty() || !std::ranges::all_of(cps, pinyin::isHan)) return;
    store_.learn(code, text, learning_);
    invalidate();
  }

  std::string toTraditional(std::string_view s) const override { return dict_.toTraditional(s); }
  std::string toSimplified(std::string_view s) const override { return dict_.toSimplified(s); }
  std::vector<std::string> charReadings(char32_t cp) const override { return dict_.charReadings(cp); }
  uint16_t fuzzyPinyin() const override { return lattice_.fuzzyMask(); }

  void setField(Field field) override {
    plain_ = (field == Field::Password || field == Field::Plain);
    if (plain_) {
      contextBefore_.clear();
      clear();
    }
  }

  void resetDigitSeparator() override {
    lastCommittedDigit_ = false;
    lastDigitSep_ = 0;
  }

  void setContext(const std::string &before, const std::string & /*after*/, bool /*selection*/) override {
    std::string next =
        (plain_ || !dict_.valid()) ? std::string{} : dict_.toSimplified(RecentContext::utf8Tail(before, 64));
    if (next != contextBefore_) {
      contextBefore_ = std::move(next);
      invalidate();
    }
  }

  void setKeys(Keys keys, bool /*landscape*/) override {
    const bool wasNine = (keys_ == Keys::NineKey);
    const bool nowNine = (keys == Keys::NineKey);
    keys_ = keys;
    if (wasNine != nowNine && composing()) clear();
  }

  std::vector<std::string> syllablePrefixes() override {
    if (!composing() || !isNineKeySession()) return {};
    ensureCandidates(1);
    std::vector<std::string> out;
    out.reserve(sidebar_.size());
    for (const auto &e : sidebar_) out.push_back(e.text);
    return out;
  }

  bool selectSyllablePrefix(int index) override {
    if (!composing() || !isNineKeySession() || index < 0) return false;
    ensureCandidates(1);
    if (index >= static_cast<int>(sidebar_.size())) return false;
    const auto &e = sidebar_[static_cast<size_t>(index)];
    pinyin::LockedSyllable next{e.rawStart, e.rawEnd, e.nextPos, e.sylId, e.initId, e.text, e.isPrefix};
    if (!lockedSyls_.empty() && lockedSyls_.back().isPrefix && e.rawStart == lockedSyls_.back().rawStart) {
      lockedSyls_.back() = std::move(next);
    } else {
      lockedSyls_.push_back(std::move(next));
    }
    if (cursorPos_ < e.nextPos) cursorPos_ = e.nextPos;
    highlighted_ = 0;
    invalidate();
    return true;
  }

  void moveCursor(int chars) override {
    if (!composing()) return;
    const size_t minPos = activeStart();
    if (chars < 0) {
      cursorPos_ = minPos;
    } else {
      cursorPos_ = std::clamp(minPos + static_cast<size_t>(chars), minPos, rawInput_.size());
    }
  }

  void applySettings(const Settings &s, bool learning) override {
    bool dirty = false;
    if (s.traditional) traditional_ = *s.traditional;
    if (s.fullWidthPunctuation) fullWidthPunct_ = *s.fullWidthPunctuation;
    if (s.emoji && *s.emoji != emoji_) {
      emoji_ = *s.emoji;
      dirty = true;
    }
    learning_ = learning;
    pageSize_ = std::clamp(s.pageSize, 1, 128);
    if (lattice_.fuzzyMask() != s.fuzzyPinyin) {
      lattice_.setFuzzyMask(s.fuzzyPinyin);
      dirty = true;
    }
    if (dirty) invalidate();
  }

  void forget() override {
    store_.forget();
    contextBefore_.clear();
    invalidate();
  }
  std::string forgetError() const override { return store_.forgetError(); }

  void reload() override {
    clear();
    contextBefore_.clear();
    store_.reload();
  }
  void deploy() override { reload(); }
  void save() override { store_.save(); }
  bool available() override { return dict_.valid(); }

 private:
  struct LockedSpan {
    size_t rawStart = 0;
    size_t rawEnd = 0;
    std::string simplifiedText;
    std::string canonicalCode;
  };

  static bool isNineKeyChar(char c) { return (c >= '2' && c <= '9') || c == '\''; }

  bool isNineKeySession() const {
    if (keys_ != Keys::NineKey) return false;
    return std::ranges::all_of(rawInput_, isNineKeyChar);
  }

  size_t activeStart() const { return locked_.empty() ? 0 : locked_.back().rawEnd; }

  void trimLockedSylsAfter(size_t pos) {
    while (!lockedSyls_.empty() && lockedSyls_.back().nextPos > pos) lockedSyls_.pop_back();
  }

  void insertNineKeySeparator() {
    trimLockedSylsAfter(cursorPos_);
    if (cursorPos_ <= activeStart() || rawInput_[cursorPos_ - 1] == '\'') return;
    rawInput_.insert(cursorPos_, 1, '\'');
    if (!lockedSyls_.empty() && lockedSyls_.back().nextPos == cursorPos_) {
      lockedSyls_.back().nextPos = cursorPos_ + 1;
    }
    ++cursorPos_;
    highlighted_ = 0;
    invalidate();
  }

  std::string_view activeInputView() const {
    const size_t st = activeStart();
    return st <= rawInput_.size() ? std::string_view(rawInput_).substr(st) : std::string_view{};
  }

  void invalidate() {
    cands_.clear();
    sidebar_.clear();
    candsBuiltFor_ = 0;
  }

  void appendContext(std::string_view simp) {
    if (plain_ || simp.empty()) return;
    contextBefore_.append(simp);
    if (contextBefore_.size() > 64) contextBefore_ = RecentContext::utf8Tail(contextBefore_, 64);
  }

  uint32_t resolvePrevWordId() const {
    if (plain_ || !dict_.valid()) return UINT32_MAX;
    if (locked_.empty()) return dict_.resolveTrailingWordId(contextBefore_);
    std::string ctx = contextBefore_;
    for (const auto &sp : locked_) ctx += sp.simplifiedText;
    return dict_.resolveTrailingWordId(ctx);
  }

  void ensureCandidates(int want) {
    if (!composing() || want <= 0) return;
    if (candsBuiltFor_ >= want) return;
    // Floor at 42 so Chinese::changed() (preedit + scored + contextual homophone fetch) and Android/PC's
    // initial 32+1 candidate window (plus up to 9 deferred model items) share a single lattice decode per keystroke.
    const int target = std::max(want, std::max(pageSize_ * 2, 42));
    const std::string_view active = activeInputView();
    const uint32_t prevWordId = resolvePrevWordId();
    if (isNineKeySession()) {
      const size_t base = activeStart();
      std::vector<pinyin::LockedSyllable> relLocked;
      relLocked.reserve(lockedSyls_.size());
      for (const auto &ls : lockedSyls_) {
        if (ls.rawStart >= base && ls.rawEnd <= rawInput_.size()) {
          relLocked.push_back({ls.rawStart - base, ls.rawEnd - base,
                               std::min(ls.nextPos, rawInput_.size()) - base, ls.sylId, ls.initId, ls.text,
                               ls.isPrefix});
        }
      }
      auto res = lattice_.decodeNineKey(active, relLocked, &store_, target, emoji_, prevWordId);
      cands_ = std::move(res.candidates);
      sidebar_ = std::move(res.sidebar);
      for (auto &e : sidebar_) {
        e.rawStart += base;
        e.rawEnd += base;
        e.nextPos += base;
      }
      candsBuiltFor_ = static_cast<int>(cands_.size()) < target ? std::numeric_limits<int>::max() : target;
      return;
    }
    sidebar_.clear();
    cands_ = lattice_.decode(active, &store_, target, emoji_, prevWordId);
    const bool exhausted = static_cast<int>(cands_.size()) < target;

    // Inject date/time triggers when no prefix is locked
    if (locked_.empty()) {
      const auto dt = dateTimeCandidates(active);
      if (!dt.empty()) {
        const size_t insertBase = (!cands_.empty() && cands_[0].exactFull) ? 1 : 0;
        size_t at = std::min(insertBase, cands_.size());
        for (const auto &s : dt) {
          cands_.insert(cands_.begin() + static_cast<ptrdiff_t>(at),
                        {s, {}, std::string(active), {}, active.size(), 0.0f, false, false, false, false, false});
          ++at;
        }
      }
    }
    candsBuiltFor_ = exhausted ? std::numeric_limits<int>::max() : target;
  }

  Candidate toPublicCandidate(const pinyin::DecodedCandidate &c, bool isFirst) const {
    Candidate pub;
    pub.text = traditional_ ? dict_.toTraditional(c.text) : c.text;
    pub.comment = c.comment;
    pub.partial = c.rawEnd < activeInputView().size();
    pub.sentence = c.sentence;
    if (isFirst) pub.learned = c.learned;
    return pub;
  }

  void selectCharacter(bool first) {
    ensureCandidates(highlighted_ + 1);
    if (highlighted_ < 0 || highlighted_ >= static_cast<int>(cands_.size())) return;
    std::string prefixSimp;
    for (const auto &sp : locked_) prefixSimp += sp.simplifiedText;
    const auto simpCps = pinyin::utf8Codepoints(cands_[highlighted_].text);
    if (!simpCps.empty()) {
      std::string simpCh;
      pinyin::appendUtf8(first ? simpCps.front() : simpCps.back(), simpCh);
      appendContext(prefixSimp + simpCh);
    }
    std::string prefix = traditional_ && !prefixSimp.empty() ? dict_.toTraditional(prefixSimp) : prefixSimp;
    const std::string text = traditional_ ? dict_.toTraditional(cands_[highlighted_].text) : cands_[highlighted_].text;
    const auto cps = pinyin::utf8Codepoints(text);
    if (cps.empty()) return;
    std::string ch;
    pinyin::appendUtf8(first ? cps.front() : cps.back(), ch);
    commit_ += prefix + ch;
    clear();
  }

  void moveCursorStep(bool right, bool bySyllable) {
    const size_t minPos = activeStart();
    const size_t maxPos = rawInput_.size();
    if (!bySyllable) {
      if (right && cursorPos_ < maxPos) ++cursorPos_;
      else if (!right && cursorPos_ > minPos) --cursorPos_;
      return;
    }
    // Shift+Left/Right: step to next/previous syllable boundary from top candidate's preedit
    ensureCandidates(1);
    std::vector<size_t> stops{minPos};
    if (!cands_.empty() && !cands_[0].preedit.empty()) {
      size_t cur = minPos;
      const std::string &pre = cands_[0].preedit;
      for (size_t i = 0; i < pre.size();) {
        while (i < pre.size() && (pre[i] == ' ' || pre[i] == '\'')) ++i;
        size_t s = i;
        while (i < pre.size() && pre[i] != ' ' && pre[i] != '\'') ++i;
        if (i > s) {
          cur = std::min(maxPos, cur + (i - s));
          while (cur < maxPos && rawInput_[cur] == '\'') ++cur;
          if (cur > stops.back()) stops.push_back(cur);
        }
      }
    }
    if (stops.back() < maxPos) stops.push_back(maxPos);
    if (right) {
      for (size_t p : stops) {
        if (p > cursorPos_) {
          cursorPos_ = p;
          return;
        }
      }
    } else {
      for (auto it = stops.rbegin(); it != stops.rend(); ++it) {
        if (*it < cursorPos_) {
          cursorPos_ = *it;
          return;
        }
      }
    }
  }

  bool handlePunctuation(char ch) {
    if (!fullWidthPunct_) {
      lastCommittedDigit_ = false;
      lastDigitSep_ = 0;
      return false;
    }
    // Digit separators (, . :) stay ASCII immediately after a digit; double-tapping converts to Chinese punct
    if (ch == ',' || ch == '.' || ch == ':') {
      if (lastCommittedDigit_) {
        commit_.push_back(ch);
        lastCommittedDigit_ = false;
        lastDigitSep_ = ch;
        return true;
      }
      if (lastDigitSep_ == ch) {
        lastDigitSep_ = 0;
        commit_ += (ch == ',' ? "，" : ch == '.' ? "。" : "：");
        return true;
      }
    }
    lastCommittedDigit_ = false;
    lastDigitSep_ = 0;

    const auto emitPunct = [&](std::string_view p) {
      commit_.append(p);
      appendContext(p);
      return true;
    };
    switch (ch) {
      case ',': return emitPunct("，");
      case '.': return emitPunct("。");
      case ';': return emitPunct("；");
      case ':': return emitPunct("：");
      case '?': return emitPunct("？");
      case '!': return emitPunct("！");
      case '(': return emitPunct("（");
      case ')': return emitPunct("）");
      case '<': return emitPunct("《");
      case '>': return emitPunct("》");
      case '[': return emitPunct("【");
      case ']': return emitPunct("】");
      case '\\': return emitPunct("、");
      case '^': return emitPunct("……");
      case '_': return emitPunct("——");
      case '$': return emitPunct("￥");
      case '~': return emitPunct("～");
      case '"': {
        const std::string_view q = doubleQuoteOpen_ ? "”" : "“";
        doubleQuoteOpen_ = !doubleQuoteOpen_;
        return emitPunct(q);
      }
      case '\'': {
        const std::string_view q = singleQuoteOpen_ ? "’" : "‘";
        singleQuoteOpen_ = !singleQuoteOpen_;
        return emitPunct(q);
      }
      default: return false;
    }
  }

  pinyin::PinyinDict dict_;
  pinyin::PinyinLattice lattice_;
  pinyin::UserStore store_;

  bool plain_ = false;
  bool latin_ = false;
  bool capsLock_ = false;
  bool latinBeforeCaps_ = false;
  bool traditional_ = false;
  bool fullWidthPunct_ = true;
  bool emoji_ = true;
  bool learning_ = true;
  Keys keys_ = Keys::Letters;
  int pageSize_ = 6;

  bool doubleQuoteOpen_ = false;
  bool singleQuoteOpen_ = false;
  bool lastCommittedDigit_ = false;
  char lastDigitSep_ = 0;

  std::string rawInput_;
  std::vector<LockedSpan> locked_;
  std::vector<pinyin::LockedSyllable> lockedSyls_;
  size_t cursorPos_ = 0;
  int highlighted_ = 0;
  std::string contextBefore_;
  std::string commit_;

  std::vector<pinyin::DecodedCandidate> cands_;
  std::vector<pinyin::NineKeySidebarEntry> sidebar_;
  int candsBuiltFor_ = 0;
};

}  // namespace

std::unique_ptr<Engine> makePinyin(const PinyinPaths &paths) { return std::make_unique<PinyinEngine>(paths); }

}  // namespace sebtype
