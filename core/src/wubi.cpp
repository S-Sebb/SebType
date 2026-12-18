// SebType core: 中文 Wubi 86 Engine implementation (makeWubi). Pure C++20 STL, zero external deps. Apache-2.0, SebType.
#include <sebtype/hosts.h>
#include <sebtype/recent_context.h>

#include "wubi_dict.h"
#include "wubi_store.h"

#include <algorithm>
#include <array>
#include <cmath>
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

constexpr size_t kMaxRawInput = 64;
constexpr float kLmRankWeight = 2.5f;
constexpr float kSessionBoost = 0.8f;
constexpr size_t kLmMaxScored = 6;
constexpr size_t kMaxContextBytes = 1024;

int digitOf(uint32_t sym) {
  if (sym >= '0' && sym <= '9') return static_cast<int>(sym - '0');
  if (sym >= ks::KP_0 && sym <= ks::KP_9) return static_cast<int>(sym - ks::KP_0);
  return -1;
}

bool isCommittingPunct(uint32_t sym) {
  if (sym < 0x21 || sym > 0x7e) return false;
  const char c = static_cast<char>(sym);
  if ((c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9')) return false;
  return c != '-' && c != '=' && c != '[' && c != ']';
}

// Sorted canonical Mandarin syllables (v = ü) for distinguishing valid Pinyin from pure Wubi codes.
// Excludes rare single-letter interjections (m, n) from multi-syllable chaining; single-letter vowels
// (a, e, o) are handled carefully in isPlausiblePinyinPrefix so codes like "aaad" still auto-commit.
constexpr auto kPinyinSyllables = std::to_array<std::string_view>({
    "a",      "ai",    "an",    "ang",   "ao",    "ba",    "bai",   "ban",   "bang",  "bao",   "bei",   "ben",
    "beng",   "bi",    "bian",  "biao",  "bie",   "bin",   "bing",  "bo",    "bu",    "ca",    "cai",   "can",
    "cang",   "cao",   "ce",    "cen",   "ceng",  "cha",   "chai",  "chan",  "chang", "chao",  "che",   "chen",
    "cheng",  "chi",   "chong", "chou",  "chu",   "chua",  "chuai", "chuan", "chuang","chui",  "chun",  "chuo",
    "ci",     "cong",  "cou",   "cu",    "cuan",  "cui",   "cun",   "cuo",   "da",    "dai",   "dan",   "dang",
    "dao",    "de",    "dei",   "den",   "deng",  "di",    "dia",   "dian",  "diao",  "die",   "ding",  "diu",
    "dong",   "dou",   "du",    "duan",  "dui",   "dun",   "duo",   "e",     "ei",    "en",    "eng",   "er",
    "fa",     "fan",   "fang",  "fei",   "fen",   "feng",  "fiao",  "fo",    "fou",   "fu",    "ga",    "gai",
    "gan",    "gang",  "gao",   "ge",    "gei",   "gen",   "geng",  "gong",  "gou",   "gu",    "gua",   "guai",
    "guan",   "guang", "gui",   "gun",   "guo",   "ha",    "hai",   "han",   "hang",  "hao",   "he",    "hei",
    "hen",    "heng",  "hong",  "hou",   "hu",    "hua",   "huai",  "huan",  "huang", "hui",   "hun",   "huo",
    "ji",     "jia",   "jian",  "jiang", "jiao",  "jie",   "jin",   "jing",  "jiong", "jiu",   "ju",    "juan",
    "jue",    "jun",   "jv",    "jvan",  "jve",   "jvn",   "ka",    "kai",   "kan",   "kang",  "kao",   "ke",
    "kei",    "ken",   "keng",  "kong",  "kou",   "ku",    "kua",   "kuai",  "kuan",  "kuang", "kui",   "kun",
    "kuo",    "la",    "lai",   "lan",   "lang",  "lao",   "le",    "lei",   "leng",  "li",    "lia",   "lian",
    "liang",  "liao",  "lie",   "lin",   "ling",  "liu",   "lo",    "long",  "lou",   "lu",    "luan",  "lue",
    "lun",    "luo",   "lv",    "lve",   "ma",    "mai",   "man",   "mang",  "mao",   "me",    "mei",   "men",
    "meng",   "mi",    "mian",  "miao",  "mie",   "min",   "ming",  "miu",   "mo",    "mou",   "mu",    "na",
    "nai",    "nan",   "nang",  "nao",   "ne",    "nei",   "nen",   "neng",  "ni",    "nian",  "niang", "niao",
    "nie",    "nin",   "ning",  "niu",   "nong",  "nou",   "nu",    "nuan",  "nue",   "nun",   "nuo",   "nv",
    "nve",    "o",     "ou",    "pa",    "pai",   "pan",   "pang",  "pao",   "pei",   "pen",   "peng",  "pi",
    "pian",   "piao",  "pie",   "pin",   "ping",  "po",    "pou",   "pu",    "qi",    "qia",   "qian",  "qiang",
    "qiao",   "qie",   "qin",   "qing",  "qiong", "qiu",   "qu",    "quan",  "que",   "qun",   "qv",    "qvan",
    "qve",    "qvn",   "ran",   "rang",  "rao",   "re",    "ren",   "reng",  "ri",    "rong",  "rou",   "ru",
    "rua",    "ruan",  "rui",   "run",   "ruo",   "sa",    "sai",   "san",   "sang",  "sao",   "se",    "sen",
    "seng",   "sha",   "shai",  "shan",  "shang", "shao",  "she",   "shei",  "shen",  "sheng", "shi",   "shou",
    "shu",    "shua",  "shuai", "shuan", "shuang","shui",  "shun",  "shuo",  "si",    "song",  "sou",   "su",
    "suan",   "sui",   "sun",   "suo",   "ta",    "tai",   "tan",   "tang",  "tao",   "te",    "tei",   "teng",
    "ti",     "tian",  "tiao",  "tie",   "ting",  "tong",  "tou",   "tu",    "tuan",  "tui",   "tun",   "tuo",
    "wa",     "wai",   "wan",   "wang",  "wei",   "wen",   "weng",  "wo",    "wu",    "xi",    "xia",   "xian",
    "xiang",  "xiao",  "xie",   "xin",   "xing",  "xiong", "xiu",   "xu",    "xuan",  "xue",   "xun",   "xv",
    "xvan",   "xve",   "xvn",   "ya",    "yan",   "yang",  "yao",   "ye",    "yi",    "yin",   "ying",  "yo",
    "yong",   "you",   "yu",    "yuan",  "yue",   "yun",   "yv",    "yvan",  "yve",   "yvn",   "za",    "zai",
    "zan",    "zang",  "zao",   "ze",    "zei",   "zen",   "zeng",  "zha",   "zhai",  "zhan",  "zhang", "zhao",
    "zhe",    "zhei",  "zhen",  "zheng", "zhi",   "zhong", "zhou",  "zhu",   "zhua",  "zhuai", "zhuan", "zhuang",
    "zhui",   "zhun",  "zhuo",  "zi",    "zong",  "zou",   "zu",    "zuan",  "zui",   "zun",   "zuo",
});
static_assert(std::is_sorted(kPinyinSyllables.begin(), kPinyinSyllables.end()));

bool isPinyinSyllable(std::string_view s) {
  return std::binary_search(kPinyinSyllables.begin(), kPinyinSyllables.end(), s);
}

bool hasSyllableWithPrefix(std::string_view pfx) {
  if (pfx.empty()) return false;
  auto it = std::lower_bound(kPinyinSyllables.begin(), kPinyinSyllables.end(), pfx);
  return it != kPinyinSyllables.end() && it->starts_with(pfx);
}

bool isBareVowelSyllable(std::string_view s) { return s.size() == 1 && (s[0] == 'a' || s[0] == 'e' || s[0] == 'o'); }

// Returns true if s (with optional '\'' separators) segments into valid Mandarin syllables,
// disallowing consecutive bare-vowel single letters (aa/ee/oo) so Wubi codes like "aaan" don't
// masquerade as Pinyin. If allowTrailingPrefix is true, the final chunk may be a non-empty prefix
// of a Mandarin syllable (e.g. "beij" -> bei + j, "zhon" -> zhon).
bool matchPinyin(std::string_view s, bool allowTrailingPrefix) {
  if (s.empty()) return false;
  // Split on explicit '\'' separators and verify each chunk.
  size_t pos = 0;
  while (pos < s.size()) {
    const size_t sep = s.find('\'', pos);
    const bool lastChunk = (sep == std::string_view::npos);
    const std::string_view chunk = s.substr(pos, lastChunk ? s.size() - pos : sep - pos);
    pos = lastChunk ? s.size() : sep + 1;
    if (chunk.empty()) {
      if (lastChunk && allowTrailingPrefix) return true;
      return false;
    }
    const size_t n = chunk.size();
    // dpNormal[i]: chunk[0..i) segmented ending with a len>=2 syllable
    // dpBare[i]:   chunk[0..i) segmented ending with a 1-char bare vowel (a/e/o)
    std::vector<uint8_t> dpNormal(n + 1, 0), dpBare(n + 1, 0);
    dpNormal[0] = 1;
    for (size_t i = 0; i < n; ++i) {
      if (!dpNormal[i] && !dpBare[i]) continue;
      const size_t maxEnd = std::min(n, i + 6);
      for (size_t j = i + 1; j <= maxEnd; ++j) {
        const std::string_view sub = chunk.substr(i, j - i);
        if (!isPinyinSyllable(sub)) continue;
        if (isBareVowelSyllable(sub)) {
          if (dpNormal[i]) dpBare[j] = 1;  // forbid bare-vowel immediately after bare-vowel
        } else {
          dpNormal[j] = 1;
        }
      }
    }
    if (dpNormal[n] || dpBare[n]) continue;
    if (!lastChunk || !allowTrailingPrefix) return false;
    bool prefixOk = false;
    for (size_t i = 0; i < n; ++i) {
      if (!dpNormal[i] && !dpBare[i]) continue;
      const std::string_view tail = chunk.substr(i);
      if (tail.size() > 6) continue;
      if (dpBare[i] && isBareVowelSyllable(tail)) continue;
      if (hasSyllableWithPrefix(tail)) {
        prefixOk = true;
        break;
      }
    }
    if (!prefixOk) return false;
  }
  return true;
}

bool isExactPinyin(std::string_view s) { return s.size() >= 2 && matchPinyin(s, false); }
bool isPlausiblePinyinPrefix(std::string_view s) { return s.size() >= 2 && matchPinyin(s, true); }

// Unified classifier for leading-'z' Pinyin modes (only active when pinyinFallback_ is present):
// - Leading-'z' direct Pinyin: e.g. "zh", "zhao", "zuo", "zhongguo" (s itself is a plausible Pinyin prefix).
// - 'z'-prefixed Pinyin reverse lookup: e.g. "zni", "znih", "znihao", "zbei", "zbeijing" (suffix after 'z' is
//   a plausible Pinyin prefix while s itself is not).
// Pure Wubi wildcards like "zgg" (where neither "zgg" nor "gg" is Pinyin) return false for both.
bool isLeadingZPinyin(std::string_view s) {
  return s.size() >= 2 && s[0] == 'z' && isPlausiblePinyinPrefix(s);
}
bool isZPrefixedPinyin(std::string_view s) {
  return s.size() >= 3 && s[0] == 'z' && !isPlausiblePinyinPrefix(s) && isPlausiblePinyinPrefix(s.substr(1));
}

struct WubiCandidate {
  std::string text;         // simplified UTF-8
  std::string comment;      // code hint (~suffix for prefix, full code for wildcard/pinyin)
  std::string code;         // canonical 1..4 char Wubi code (if known)
  std::string pinyinQuery;  // query passed to pinyinFallback_ when fromPinyin == true
  int pinyinIdx = -1;       // index inside pinyinFallback_'s candidate list
  bool learned = false;
  bool myWord = false;
  bool fromPinyin = false;
};

class WubiEngine final : public Engine {
 public:
  explicit WubiEngine(WubiPaths paths)
      : pinyinFallback_(std::move(paths.pinyinFallback)), lmScore_(std::move(paths.lmScore)) {
    if (!paths.dictFile.empty()) dict_.openFile(paths.dictFile, paths.dictOffset, paths.dictLength);
    store_.init(paths.userDir, &dict_);
    if (pinyinFallback_) pinyinFallback_->setAlternate(false);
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
        appendContext(rawInput_);
        clearComposition();
      }
      return false;
    }

    const bool hasCtrl = (k.mods & mod::Ctrl) != 0;
    const bool hasAltOrSuper = (k.mods & (mod::Alt | mod::Super)) != 0;
    const bool hasShift = (k.mods & mod::Shift) != 0;
    if (hasAltOrSuper) {
      if (!composing() && (k.mods & mod::Alt) && k.sym == ks::BackSpace) {
        contextBefore_.clear();
        lastCommittedDigit_ = false;
        lastDigitSep_ = 0;
      }
      return false;
    }

    // Ctrl+Delete: tombstone highlighted learned candidate while composing
    if (hasCtrl && k.sym == ks::Delete && composing()) {
      ensureCandidates(highlighted_ + 1);
      if (highlighted_ >= 0 && highlighted_ < static_cast<int>(cands_.size())) {
        const auto &c = cands_[highlighted_];
        if (c.fromPinyin && c.learned && pinyinFallback_ && c.pinyinIdx >= 0 && !c.pinyinQuery.empty()) {
          pinyinFallback_->setField(Field::Text);
          pinyinFallback_->setAlternate(false);
          syncPinyinFallbackContext();
          pinyinFallback_->clear();
          for (char ch : c.pinyinQuery) {
            pinyinFallback_->key({static_cast<uint32_t>(static_cast<unsigned char>(ch)), 0, false});
          }
          pinyinFallback_->settle();
          pinyinFallback_->highlightAt(c.pinyinIdx);
          pinyinFallback_->key({ks::Delete, mod::Ctrl, false});
          pinyinFallback_->clear();
          pinyinFallback_->takeCommit();
          pinyinFallback_->takeEdit();
          invalidate();
        } else if (!c.fromPinyin && c.learned && !c.myWord && !c.code.empty()) {
          store_.removeLearned(c.code, c.text);
          invalidate();
        }
      }
      return true;
    }
    // Ctrl+BackSpace: clear entire composition (or clear live context when idle)
    if (hasCtrl && k.sym == ks::BackSpace) {
      if (composing()) {
        clearComposition();
        return true;
      }
      contextBefore_.clear();
      lastCommittedDigit_ = false;
      lastDigitSep_ = 0;
      return false;
    }
    if (hasCtrl) return false;

    // Lowercase letters (a-z): Wubi 86 roots (a-y), 'z' wildcard, and Pinyin fallback/混输
    if (!hasShift && k.sym >= 'a' && k.sym <= 'z') {
      lastCommittedDigit_ = false;
      lastDigitSep_ = 0;
      const char ch = static_cast<char>(k.sym);

      // 5th-key commit-and-continue (顶屏):
      // - Pure 4-char Wubi code (a-y) with an exact Wubi match ALWAYS commits the top non-Pinyin Wubi candidate
      //   and starts the next code with `ch` (preserving Wubi 顶屏 muscle memory, e.g. wage+r -> 代表 + r).
      //   Continuation past 4 letters into Pinyin only happens when the 4-letter code has NO exact Wubi match
      //   (e.g. nihao), or via leading-'z' Pinyin / 'z'-prefixed Pinyin (zhongguo, znihao, zbeijing).
      // - 4-char Wubi 'z' wildcard (not in leading-z / z-prefixed Pinyin mode) commits the top non-Pinyin
      //   wildcard candidate and starts fresh with `ch` (e.g. ggtz+k -> 一般 + k).
      // - Never commits a Pinyin candidate via Wubi 5th-key 顶屏 (so e.g. zhaov never commits 找).
      // - Without a Pinyin fallback, a 5th key after a dead 4-letter code (空码) clears it and starts with `ch`.
      if (!forcePinyinMode_ && rawInput_.size() >= 4 && cursorPos_ == rawInput_.size()) {
        const bool inZPinyinMode =
            pinyinFallback_ && (isLeadingZPinyin(rawInput_) || isZPrefixedPinyin(rawInput_));
        if (!inZPinyinMode) {
          const bool pureExact4 =
              rawInput_.size() == 4 && wubi::isValidWubiCode(rawInput_) && hasExactWubiMatch(rawInput_);
          const bool pureWild4 = rawInput_.size() == 4 && wubi::isValidWubiPattern(rawInput_) &&
                                 rawInput_.find('z') != std::string::npos;
          if (pureExact4 || pureWild4) {
            ensureCandidates(highlighted_ + 1);
            int pickIdx = -1;
            if (highlighted_ >= 0 && highlighted_ < static_cast<int>(cands_.size()) && !cands_[highlighted_].fromPinyin) {
              pickIdx = highlighted_;
            } else {
              for (int i = 0; i < static_cast<int>(cands_.size()); ++i) {
                if (!cands_[i].fromPinyin) {
                  pickIdx = i;
                  break;
                }
              }
            }
            if (pickIdx >= 0) {
              selectAt(pickIdx);
            } else if (!pinyinFallback_) {
              clearComposition();
            }
          } else if (!pinyinFallback_) {
            clearComposition();
          }
        }
      }

      if (rawInput_.size() < kMaxRawInput) {
        rawInput_.insert(cursorPos_, 1, ch);
        ++cursorPos_;
        highlighted_ = 0;
        invalidate();
      }

      // 4th-key unique auto-commit: when 4 pure Wubi letters have a single unique exact match,
      // commit immediately unless Pinyin fallback is enabled and the 4 letters are an exact Pinyin word
      // (e.g. "wang", "wage", "tayi"), in which case wait for Space/digit/5th-key 顶屏.
      if (!forcePinyinMode_ && rawInput_.size() == 4 && cursorPos_ == 4 && wubi::isValidWubiCode(rawInput_)) {
        const bool deferForExactPinyin = pinyinFallback_ && isExactPinyin(rawInput_);
        if (!deferForExactPinyin && uniqueExactWubiCount(rawInput_) == 1) {
          ensureCandidates(1);
          if (!cands_.empty() && !cands_[0].fromPinyin) {
            selectAt(0);
          }
        }
      }
      return true;
    }

    // Apostrophe syllable separator while in Pinyin fallback mode (e.g. "xi'an", "zxi'an")
    if (k.sym == '\'' && composing() && pinyinFallback_ && cursorPos_ > 0 && rawInput_[cursorPos_ - 1] != '\'' &&
        (forcePinyinMode_ || isPlausiblePinyinPrefix(rawInput_) || isZPrefixedPinyin(rawInput_))) {
      if (rawInput_.size() < kMaxRawInput) {
        rawInput_.insert(cursorPos_, 1, '\'');
        ++cursorPos_;
        highlighted_ = 0;
        invalidate();
      }
      return true;
    }

    if (composing()) {
      if (k.sym == ks::space) {
        ensureCandidates(highlighted_ + 1);
        if (!cands_.empty() && highlighted_ >= 0 && highlighted_ < static_cast<int>(cands_.size())) {
          selectAt(highlighted_);
        } else {
          // Standard Wubi 空码清屏: Space on an empty/invalid code clears composition cleanly.
          clearComposition();
        }
        return true;
      }
      if (const int d = digitOf(k.sym); d >= 0 && d <= 9) {
        const int slot = d == 0 ? 9 : (d - 1);
        if (slot < pageSize_) {
          const int pageStart = highlighted_ / pageSize_ * pageSize_;
          const int idx = pageStart + slot;
          ensureCandidates(idx + 1);
          if (idx < static_cast<int>(cands_.size())) selectAt(idx);
        }
        return true;
      }
      if (k.sym == ks::Return || k.sym == ks::KP_Enter) {
        commit_ += rawInput_;
        appendContext(rawInput_);
        lastCommittedDigit_ = false;
        lastDigitSep_ = 0;
        clearComposition();
        return true;
      }
      if (k.sym == ks::Escape) {
        clearComposition();
        return true;
      }
      if (k.sym == ks::BackSpace) {
        if (cursorPos_ > 0) {
          rawInput_.erase(cursorPos_ - 1, 1);
          --cursorPos_;
          if (rawInput_.empty()) forcePinyinMode_ = false;
          highlighted_ = 0;
          invalidate();
        }
        return true;
      }
      if (k.sym == ks::Delete) {
        if (cursorPos_ < rawInput_.size()) {
          rawInput_.erase(cursorPos_, 1);
          if (rawInput_.empty()) forcePinyinMode_ = false;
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
        if (cursorPos_ > 0) --cursorPos_;
        return true;
      }
      if (k.sym == ks::Right) {
        if (cursorPos_ < rawInput_.size()) ++cursorPos_;
        return true;
      }
      if (k.sym == '[' || k.sym == ']') {
        selectCharacter(k.sym == '[');
        return true;
      }
      if (isCommittingPunct(k.sym)) {
        ensureCandidates(highlighted_ + 1);
        if (!cands_.empty()) selectAt(std::clamp(highlighted_, 0, static_cast<int>(cands_.size()) - 1));
        else clearComposition();
        return handlePunctuation(static_cast<char>(k.sym));
      }
      if (k.sym >= 'A' && k.sym <= 'Z') {
        ensureCandidates(highlighted_ + 1);
        if (!cands_.empty()) selectAt(std::clamp(highlighted_, 0, static_cast<int>(cands_.size()) - 1));
        else clearComposition();
        lastCommittedDigit_ = false;
        lastDigitSep_ = 0;
        return false;
      }
      return false;
    }

    // Not composing: track idle BackSpace/Enter/ASCII and handle full-width Chinese punctuation
    if (!hasShift && k.sym == ks::BackSpace) {
      RecentContext::popLastUtf8Char(contextBefore_);
      lastCommittedDigit_ = false;
      lastDigitSep_ = 0;
      return false;
    }
    if (k.sym == ks::Return || k.sym == ks::KP_Enter) {
      contextBefore_.clear();
      lastCommittedDigit_ = false;
      lastDigitSep_ = 0;
      return false;
    }
    if (digitOf(k.sym) >= 0) {
      const char ch = static_cast<char>('0' + digitOf(k.sym));
      appendContext(std::string_view(&ch, 1));
      lastCommittedDigit_ = true;
      lastDigitSep_ = 0;
      return false;
    }
    if (k.sym == ks::space) {
      appendContext(" ");
      lastCommittedDigit_ = false;
      lastDigitSep_ = 0;
      return false;
    }
    if (k.sym >= 0x21 && k.sym <= 0x7e) {
      if (handlePunctuation(static_cast<char>(k.sym))) return true;
      const char ch = static_cast<char>(k.sym);
      appendContext(std::string_view(&ch, 1));
      lastCommittedDigit_ = false;
      lastDigitSep_ = 0;
      return false;
    }
    lastCommittedDigit_ = false;
    lastDigitSep_ = 0;
    return false;
  }

  std::string takeCommit() override { return std::exchange(commit_, {}); }

  Preedit preedit() override {
    Preedit p;
    if (!composing()) return p;
    std::string shown = rawInput_;
    if (forcePinyinMode_ || rawInput_.size() >= 5 || rawInput_.find('\'') != std::string::npos ||
        (pinyinFallback_ && (isLeadingZPinyin(rawInput_) || isZPrefixedPinyin(rawInput_)))) {
      ensureCandidates(1);
      if (!pinyinPreedit_.empty()) shown = pinyinPreedit_;
    }
    p.segments.push_back({shown, true, true});
    if (cursorPos_ >= rawInput_.size()) {
      p.cursor = 0;
    } else {
      size_t rawSeen = 0, preOff = 0;
      while (preOff < shown.size() && rawSeen < cursorPos_) {
        if (shown[preOff] == ' ') {
          ++preOff;
          continue;
        }
        ++preOff;
        ++rawSeen;
      }
      p.cursor = static_cast<int>(preOff);
    }
    return p;
  }

  std::string aux() override {
    if (rawInput_ == "z") {
      return pinyinFallback_ ? "z: 万能键 / 拼音" : "z: 万能键";
    }
    return {};
  }

  std::string unfinished() override {
    std::string s = preedit().text();
    std::erase(s, ' ');
    return s;
  }

  std::string input() override { return rawInput_; }
  bool composing() override { return !rawInput_.empty(); }

  void flush() override {
    if (!composing()) return;
    ensureCandidates(1);
    if (!cands_.empty()) {
      std::string out = cands_[0].text;
      if (traditional_) out = toTraditional(out);
      commit_ += out;
      appendContext(cands_[0].text);
    } else {
      commit_ += rawInput_;
      appendContext(rawInput_);
    }
    clearComposition();
  }

  void flushInput() override {
    commit_ += rawInput_;
    clearComposition();
  }

  void clear() override {
    clearComposition();
    contextBefore_.clear();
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
    const WubiCandidate cand = cands_[index];

    // If this candidate came from Pinyin fallback, check via pinyinFallback_->selectAt() whether it
    // only consumed a prefix of the Pinyin query (e.g. picking "你" from "nihao"), keeping unconsumed
    // syllables in composition so input is never lost.
    if (cand.fromPinyin && pinyinFallback_ && cand.pinyinIdx >= 0 && !cand.pinyinQuery.empty()) {
      pinyinFallback_->setField(Field::Text);
      pinyinFallback_->setAlternate(false);
      syncPinyinFallbackContext();
      pinyinFallback_->clear();
      for (char c : cand.pinyinQuery) {
        pinyinFallback_->key({static_cast<uint32_t>(static_cast<unsigned char>(c)), 0, false});
      }
      pinyinFallback_->settle();
      pinyinFallback_->selectAt(cand.pinyinIdx);
      std::string remaining;
      if (pinyinFallback_->composing()) {
        const Preedit pre = pinyinFallback_->preedit();
        if (pre.segments.size() >= 2) {
          for (char c : pre.segments.back().text) {
            if ((c >= 'a' && c <= 'z') || c == '\'') remaining.push_back(c);
          }
        }
      }
      pinyinFallback_->clear();
      pinyinFallback_->takeCommit();
      pinyinFallback_->takeEdit();

      if (!remaining.empty() && remaining.size() < cand.pinyinQuery.size()) {
        commit_ += traditional_ ? toTraditional(cand.text) : cand.text;
        appendContext(cand.text);
        lastCommittedDigit_ = false;
        lastDigitSep_ = 0;
        rawInput_ = std::move(remaining);
        cursorPos_ = rawInput_.size();
        highlighted_ = 0;
        forcePinyinMode_ = true;
        invalidate();
        return;
      }
    }

    // Only learn novel Han phrases not already present as exact dictionary entries for that Wubi code,
    // and never copy My words entries into wb86_learned.tsv so removing a My words entry removes it cleanly.
    if (learning_ && !cand.myWord && !cand.text.empty() && wubi::isAllHan(cand.text)) {
      std::string learnCode = cand.code;
      if (learnCode.empty() && wubi::isValidWubiCode(rawInput_)) learnCode = rawInput_;
      if (learnCode.empty()) learnCode = dict_.encodePhrase(cand.text);
      if (wubi::isValidWubiCode(learnCode) && !isDictExactEntry(learnCode, cand.text)) {
        store_.learn(learnCode, cand.text, true);
      }
    }

    commit_ += traditional_ ? toTraditional(cand.text) : cand.text;
    appendContext(cand.text);
    lastCommittedDigit_ = false;
    lastDigitSep_ = 0;
    clearComposition();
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
      clearComposition();
    }
    latin_ = on;
    lastCommittedDigit_ = false;
    lastDigitSep_ = 0;
  }
  bool shiftTapSwitches(uint32_t sym) override { return sym != ks::Shift_R; }

  bool alternate() override { return traditional_; }
  void setAlternate(bool on) override { traditional_ = on; }

  void learn(const std::string & /*code*/, const std::string &text) override {
    if (!dict_.valid() || text.empty()) return;
    const std::string simp = toSimplified(text);
    if (!wubi::isAllHan(simp)) return;
    // Engine::learn() receives Pinyin syllables from chinese.cpp; always derive the canonical Wubi 86 code.
    store_.learn("", simp, learning_);
    invalidate();
  }

  std::string toTraditional(std::string_view s) const override {
    std::string out = dict_.toTraditional(s);
    if (out == s && pinyinFallback_) out = pinyinFallback_->toTraditional(s);
    return out;
  }

  std::string toSimplified(std::string_view s) const override {
    std::string out = dict_.toSimplified(s);
    if (out == s && pinyinFallback_) out = pinyinFallback_->toSimplified(s);
    return out;
  }

  std::vector<std::string> charReadings(char32_t cp) const override {
    return pinyinFallback_ ? pinyinFallback_->charReadings(cp) : std::vector<std::string>{};
  }

  void setField(Field field) override {
    field_ = field;
    plain_ = (field == Field::Password || field == Field::Plain);
    if (field == Field::Password) clear();
    else if (plain_) clearComposition();
    if (pinyinFallback_) pinyinFallback_->setField(field);
  }

  void resetDigitSeparator() override {
    lastCommittedDigit_ = false;
    lastDigitSep_ = 0;
  }

  void setContext(const std::string &before, const std::string & /*after*/, bool /*selection*/) override {
    if (before.empty() || before.back() < '0' || before.back() > '9') resetDigitSeparator();
    contextBefore_ = field_ == Field::Password ? std::string{} : toSimplified(before);
    trimContext();
    invalidate();
  }

  void setRecentContext(const RecentContext *recent, const std::string &scope) override {
    if (recent_ == recent && recentScope_ == scope) return;
    recent_ = recent;
    recentScope_ = scope;
    if (pinyinFallback_) pinyinFallback_->setRecentContext(recent, scope);
    invalidate();
  }

  void moveCursor(int chars) override {
    if (!composing()) return;
    if (chars < 0) cursorPos_ = 0;
    else cursorPos_ = std::min<size_t>(static_cast<size_t>(chars), rawInput_.size());
  }

  void applySettings(const Settings &s, bool learning) override {
    if (s.traditional) traditional_ = *s.traditional;
    if (s.fullWidthPunctuation) fullWidthPunct_ = *s.fullWidthPunctuation;
    learning_ = learning;
    pageSize_ = std::clamp(s.pageSize, 1, 128);
    if (pinyinFallback_) {
      Settings pySettings = s;
      // Keep pinyin fallback in simplified mode so WubiEngine can reverse-lookup & convert once on output.
      pySettings.traditional = false;
      pinyinFallback_->applySettings(pySettings, learning);
      pinyinFallback_->setAlternate(false);
    }
    invalidate();
  }

  void forget() override {
    contextBefore_.clear();
    store_.forget();
    if (pinyinFallback_) pinyinFallback_->forget();
    invalidate();
  }
  std::string forgetError() const override {
    if (!store_.forgetError().empty()) return store_.forgetError();
    return pinyinFallback_ ? pinyinFallback_->forgetError() : std::string{};
  }

  void reload() override {
    clear();
    store_.reload();
    if (pinyinFallback_) pinyinFallback_->reload();
  }
  void deploy() override { reload(); }
  void save() override {
    store_.save();
    if (pinyinFallback_) pinyinFallback_->save();
  }
  bool available() override { return dict_.valid(); }

 private:
  void clearComposition() {
    rawInput_.clear();
    cursorPos_ = 0;
    highlighted_ = 0;
    forcePinyinMode_ = false;
    invalidate();
  }

  void invalidate() {
    cands_.clear();
    pinyinPreedit_.clear();
    candsExhausted_ = false;
  }

  bool isDictExactEntry(std::string_view code, std::string_view text) const {
    const auto exact = dict_.lookupExact(code, 256);
    return std::ranges::any_of(exact, [&](const wubi::LookupMatch &m) { return m.text == text; });
  }

  void trimContext() { contextBefore_ = RecentContext::utf8Tail(contextBefore_, kMaxContextBytes); }

  void appendContext(std::string_view text) {
    if (text.empty() || field_ == Field::Password) return;
    contextBefore_.append(text);
    trimContext();
  }

  std::string effectiveLmContext() const {
    if (field_ != Field::Text || !recent_ || recentScope_.empty()) return contextBefore_;
    const std::string rec = toSimplified(recent_->recentText(recentScope_, kMaxContextBytes));
    return RecentContext::composeContext(rec, contextBefore_, kMaxContextBytes);
  }

  bool hasExactWubiMatch(std::string_view code) const {
    return dict_.exactCount(code) > 0 || !store_.lookupExact(code).empty();
  }

  // Returns the number of distinct exact Wubi candidates (capped at 2 since callers only test == 1).
  size_t uniqueExactWubiCount(std::string_view code) const {
    const auto userMatches = store_.lookupExact(code);
    const auto dictMatches = dict_.lookupExact(code, 4);
    std::unordered_set<std::string_view> seen;
    for (const auto &m : userMatches) {
      seen.insert(m.text);
      if (seen.size() >= 2) return 2;
    }
    for (const auto &m : dictMatches) {
      seen.insert(m.text);
      if (seen.size() >= 2) return 2;
    }
    return seen.size();
  }

  std::string reverseCodeHint(std::string_view simplifiedText) const {
    if (const auto rev = dict_.lookupReverse(simplifiedText)) {
      return rev->shortCode;
    }
    return dict_.encodePhrase(simplifiedText);
  }

  void syncPinyinFallbackContext() {
    if (!pinyinFallback_) return;
    std::string eff;
    if (field_ != Field::Password) {
      if (!contextBefore_.empty()) eff = contextBefore_;
      else if (field_ == Field::Text && recent_ && !recentScope_.empty()) {
        eff = recent_->recentText(recentScope_, 64);
      }
    }
    pinyinFallback_->setContext(eff.empty() ? std::string{} : toSimplified(eff), {}, false);
  }

  std::vector<WubiCandidate> queryPinyinFallback(std::string_view query, int maxResults, std::string *outPreedit,
                                                 bool *outExhausted = nullptr) {
    std::vector<WubiCandidate> out;
    if (outExhausted) *outExhausted = true;
    if (!pinyinFallback_ || query.empty() || maxResults <= 0) return out;
    pinyinFallback_->setField(Field::Text);
    pinyinFallback_->setAlternate(false);
    syncPinyinFallbackContext();
    pinyinFallback_->clear();
    for (char c : query) {
      pinyinFallback_->key({static_cast<uint32_t>(static_cast<unsigned char>(c)), 0, false});
    }
    pinyinFallback_->settle();
    if (outPreedit) *outPreedit = pinyinFallback_->preedit().text();
    const auto pyCands = pinyinFallback_->candidates(maxResults);
    pinyinFallback_->clear();
    pinyinFallback_->takeCommit();
    pinyinFallback_->takeEdit();
    if (outExhausted) *outExhausted = static_cast<int>(pyCands.size()) < maxResults;

    out.reserve(pyCands.size());
    for (int i = 0; i < static_cast<int>(pyCands.size()); ++i) {
      const auto &pc = pyCands[i];
      if (pc.text.empty()) continue;
      // Skip raw ASCII echoes (such as the unprocessed query string itself) in mixed mode.
      if (pc.text == query) continue;
      const std::string hint = reverseCodeHint(pc.text);
      out.push_back({pc.text, hint, hint, std::string(query), i, pc.learned, false, true});
    }
    return out;
  }

  void applyLmTieBreak(std::vector<WubiCandidate> &exactDict) const {
    // Only tie-break 4-character ambiguous exact codes when an LM scorer and non-empty context are available;
    // never perturb 1..3 char fixed 简码 muscle memory (#740) or fixed 4-key defaults without an LM.
    if (!lmScore_ || rawInput_.size() != 4 || exactDict.size() < 2) return;
    const std::string effCtx = effectiveLmContext();
    if (effCtx.empty()) return;
    const size_t n = std::min(exactDict.size(), kLmMaxScored);
    std::vector<std::string> texts;
    texts.reserve(n);
    for (size_t i = 0; i < n; ++i) texts.push_back(exactDict[i].text);
    const std::vector<float> scores = lmScore_(effCtx, texts);
    if (scores.size() != n) return;

    std::vector<float> sessionWeights(n, 0.0f);
    if (field_ == Field::Text && learning_ && recent_ && !recentScope_.empty()) {
      for (size_t i = 0; i < n; ++i) {
        const std::string &simp = exactDict[i].text;
        float w = recent_->recencyWeight(recentScope_, simp, Lang::Chinese);
        if (traditional_) {
          const std::string trad = toTraditional(simp);
          if (trad != simp) w = std::max(w, recent_->recencyWeight(recentScope_, trad, Lang::Chinese));
        }
        sessionWeights[i] = w;
      }
    }

    struct Item {
      size_t origIdx;
      float combined;
    };
    std::vector<Item> ranked;
    ranked.reserve(n);
    for (size_t i = 0; i < n; ++i) {
      const float lp = std::isfinite(scores[i]) ? scores[i] : -1e6f;
      const float prior = -kLmRankWeight * std::log(1.0f + static_cast<float>(i));
      const float rec = kSessionBoost * sessionWeights[i];
      ranked.push_back({i, lp + prior + rec});
    }
    std::stable_sort(ranked.begin(), ranked.end(),
                     [](const Item &a, const Item &b) { return a.combined > b.combined; });

    std::vector<WubiCandidate> reordered;
    reordered.reserve(exactDict.size());
    for (const auto &it : ranked) reordered.push_back(std::move(exactDict[it.origIdx]));
    for (size_t i = n; i < exactDict.size(); ++i) reordered.push_back(std::move(exactDict[i]));
    exactDict = std::move(reordered);
  }

  void ensureCandidates(int want) {
    if (!composing() || want <= 0) return;
    if (static_cast<int>(cands_.size()) >= want || candsExhausted_) return;
    const int target = std::max(want, std::max(pageSize_ * 2, 24));
    cands_.clear();
    pinyinPreedit_.clear();
    candsExhausted_ = false;

    std::unordered_set<std::string> seen;
    auto pushUnique = [&](WubiCandidate c) {
      if (c.text.empty() || !seen.insert(c.text).second) return;
      cands_.push_back(std::move(c));
    };

    // Case 1: Lone 'z' waits cleanly with aux() hint
    if (rawInput_ == "z") {
      candsExhausted_ = true;
      return;
    }

    const bool hasWildcard = rawInput_.find('z') != std::string::npos;
    const bool hasApos = rawInput_.find('\'') != std::string::npos;

    // Case 2: Pure Wubi 86 code (1..4 letters in 'a'..'y'), unless continuing a partial Pinyin selection
    if (!forcePinyinMode_ && !hasWildcard && !hasApos && wubi::isValidWubiCode(rawInput_)) {
      const auto userExact = store_.lookupExact(rawInput_);
      // 2a. Explicit My words stay pinned at rank 0
      for (const auto &m : userExact) {
        if (m.myWord) pushUnique({m.text, {}, m.code, {}, -1, true, true, false});
      }
      // 2b. Load ALL fixed dictionary exact matches before lower-priority candidates so paging lookahead
      //     never shifts an already-displayed candidate index.
      std::vector<WubiCandidate> exactDict;
      const auto dictExact = dict_.lookupExact(rawInput_, std::numeric_limits<size_t>::max());
      for (const auto &m : dictExact) {
        std::string text(m.text);
        if (seen.count(text)) continue;
        exactDict.push_back({std::move(text), {}, rawInput_, {}, -1, false, false, false});
      }
      applyLmTieBreak(exactDict);
      for (auto &c : exactDict) pushUnique(std::move(c));

      // 2c. Novel learned / user words not already in the fixed dictionary for this code
      for (const auto &m : userExact) {
        if (!m.myWord) pushUnique({m.text, {}, m.code, {}, -1, m.learned, false, false});
      }

      // 2d. Secondary Pinyin 混输 candidates for valid 2..4 letter Pinyin (e.g. "ni", "hao", "wang", "wubi").
      // Placed AFTER all exact Wubi matches (so exact Wubi top-1 hits are never displaced) and sized from
      // the requested candidate depth `target` so paging reaches the full Pinyin list without shifting earlier indices.
      bool pyExhausted = true;
      if (pinyinFallback_ && isExactPinyin(rawInput_)) {
        const int pyRem = std::max(0, target - static_cast<int>(cands_.size()));
        const int pyBudget = std::max(pyRem + static_cast<int>(seen.size()) + 4, std::max(pageSize_, 8));
        const auto pyCands = queryPinyinFallback(rawInput_, pyBudget, nullptr, &pyExhausted);
        for (const auto &pc : pyCands) {
          if (wubi::isAllHan(pc.text)) pushUnique(pc);
        }
      }

      // 2e. Prefix completions for 1..3 letter Wubi codes (showing "~suffix" hint).
      // Only appended once higher-priority tiers have fewer than `target` candidates (and Pinyin is exhausted),
      // guaranteeing earlier candidate indices remain immutable across pages.
      bool prefixExhausted = true;
      if (rawInput_.size() < 4 && pyExhausted && static_cast<int>(cands_.size()) < target) {
        const size_t rem = static_cast<size_t>(target - static_cast<int>(cands_.size()));
        const size_t userBudget = rem + seen.size();
        const auto userPref = store_.lookupPrefix(rawInput_, userBudget);
        for (const auto &m : userPref) {
          std::string hint = m.code.size() > rawInput_.size() ? "~" + m.code.substr(rawInput_.size()) : "";
          pushUnique({m.text, std::move(hint), m.code, {}, -1, m.learned, m.myWord, false});
        }
        const size_t dictBudget = static_cast<size_t>(target) + seen.size();
        const auto dictPref = dict_.lookupPrefix(rawInput_, dictBudget);
        prefixExhausted = dictPref.size() < dictBudget;
        for (const auto &m : dictPref) {
          if (static_cast<int>(cands_.size()) >= target) break;
          const std::string fullCode = wubi::unpackCode(m.codeKey);
          std::string hint = fullCode.size() > rawInput_.size() ? "~" + fullCode.substr(rawInput_.size()) : "";
          pushUnique({std::string(m.text), std::move(hint), fullCode, {}, -1, false, false, false});
        }
      }

      candsExhausted_ = pyExhausted && prefixExhausted && static_cast<int>(cands_.size()) < target;
      return;
    }

    // Case 3: Pure Wubi 'z' wildcard pattern (2..4 letters containing 'z', excluding leading-'z' / 'z'-prefixed
    // Pinyin modes when pinyinFallback_ is enabled so continuation and candidate lookup use one consistent rule).
    const bool zPinyinMode =
        pinyinFallback_ && !hasApos && (isLeadingZPinyin(rawInput_) || isZPrefixedPinyin(rawInput_));
    if (!forcePinyinMode_ && !zPinyinMode && hasWildcard && !hasApos && rawInput_.size() <= 4 &&
        wubi::isValidWubiPattern(rawInput_)) {
      const size_t wildBudget = static_cast<size_t>(target) + seen.size();
      for (const auto &m : store_.lookupWildcard(rawInput_, wildBudget)) {
        pushUnique({m.text, m.code, m.code, {}, -1, m.learned, m.myWord, false});
      }
      const auto dictWild = dict_.lookupWildcard(rawInput_, wildBudget);
      const bool wildExhausted = dictWild.size() < wildBudget;
      for (const auto &m : dictWild) {
        if (static_cast<int>(cands_.size()) >= target) break;
        const std::string code = wubi::unpackCode(m.codeKey);
        pushUnique({std::string(m.text), code, code, {}, -1, false, false, false});
      }
      candsExhausted_ = wildExhausted && static_cast<int>(cands_.size()) < target;
      return;
    }

    // Case 4: Pinyin fallback / 混输 (forcePinyinMode_, leading-'z' Pinyin, 'z'-prefixed Pinyin, 5+ letters, or apostrophe)
    if (pinyinFallback_) {
      std::string_view pyQuery = rawInput_;
      bool strippedZ = false;
      if (isZPrefixedPinyin(rawInput_)) {
        pyQuery = std::string_view(rawInput_).substr(1);
        strippedZ = true;
      }
      const int pyBudget = target + 4;
      bool pyExhausted = true;
      auto pyCands = queryPinyinFallback(pyQuery, pyBudget, &pinyinPreedit_, &pyExhausted);
      if (strippedZ && !pinyinPreedit_.empty()) {
        pinyinPreedit_ = "z " + pinyinPreedit_;
      }
      for (auto &pc : pyCands) {
        pushUnique(std::move(pc));
      }
      candsExhausted_ = pyExhausted && static_cast<int>(cands_.size()) < target;
    } else {
      candsExhausted_ = true;
    }
  }

  Candidate toPublicCandidate(const WubiCandidate &c, bool isFirst) const {
    Candidate pub;
    pub.text = traditional_ ? toTraditional(c.text) : c.text;
    pub.comment = c.comment;
    if (isFirst) pub.learned = c.learned;
    return pub;
  }

  void selectCharacter(bool first) {
    ensureCandidates(highlighted_ + 1);
    if (highlighted_ < 0 || highlighted_ >= static_cast<int>(cands_.size())) return;
    const std::string text = traditional_ ? toTraditional(cands_[highlighted_].text) : cands_[highlighted_].text;
    const auto cps = wubi::utf8Codepoints(text);
    if (cps.empty()) return;
    std::string ch;
    wubi::appendUtf8(first ? cps.front() : cps.back(), ch);
    commit_ += ch;
    appendContext(toSimplified(ch));
    clearComposition();
  }

  bool handlePunctuation(char ch) {
    if (!fullWidthPunct_) {
      lastCommittedDigit_ = false;
      lastDigitSep_ = 0;
      return false;
    }
    auto emit = [&](std::string_view s) {
      commit_.append(s);
      appendContext(s);
    };
    if (ch == ',' || ch == '.' || ch == ':') {
      if (lastCommittedDigit_) {
        emit(std::string_view(&ch, 1));
        lastCommittedDigit_ = false;
        lastDigitSep_ = ch;
        return true;
      }
      if (lastDigitSep_ == ch) {
        lastDigitSep_ = 0;
        emit(ch == ',' ? "，" : ch == '.' ? "。" : "：");
        return true;
      }
    }
    lastCommittedDigit_ = false;
    lastDigitSep_ = 0;

    switch (ch) {
      case ',': emit("，"); return true;
      case '.': emit("。"); return true;
      case ';': emit("；"); return true;
      case ':': emit("："); return true;
      case '?': emit("？"); return true;
      case '!': emit("！"); return true;
      case '(': emit("（"); return true;
      case ')': emit("）"); return true;
      case '<': emit("《"); return true;
      case '>': emit("》"); return true;
      case '[': emit("【"); return true;
      case ']': emit("】"); return true;
      case '\\': emit("、"); return true;
      case '^': emit("……"); return true;
      case '_': emit("——"); return true;
      case '$': emit("￥"); return true;
      case '~': emit("～"); return true;
      case '"':
        emit(doubleQuoteOpen_ ? "”" : "“");
        doubleQuoteOpen_ = !doubleQuoteOpen_;
        return true;
      case '\'':
        emit(singleQuoteOpen_ ? "’" : "‘");
        singleQuoteOpen_ = !singleQuoteOpen_;
        return true;
      default: return false;
    }
  }

  wubi::WubiDict dict_;
  wubi::WubiStore store_;
  std::unique_ptr<Engine> pinyinFallback_;
  std::function<std::vector<float>(const std::string &, const std::vector<std::string> &)> lmScore_;

  Field field_ = Field::Text;
  bool plain_ = false;
  bool latin_ = false;
  bool capsLock_ = false;
  bool latinBeforeCaps_ = false;
  bool traditional_ = false;
  bool fullWidthPunct_ = true;
  bool learning_ = true;
  int pageSize_ = 6;
  const RecentContext *recent_ = nullptr;
  std::string recentScope_;

  bool doubleQuoteOpen_ = false;
  bool singleQuoteOpen_ = false;
  bool lastCommittedDigit_ = false;
  char lastDigitSep_ = 0;

  std::string rawInput_;
  size_t cursorPos_ = 0;
  int highlighted_ = 0;
  std::string commit_;
  std::string contextBefore_;

  std::vector<WubiCandidate> cands_;
  std::string pinyinPreedit_;
  bool candsExhausted_ = false;
  bool forcePinyinMode_ = false;
};

}  // namespace

std::unique_ptr<Engine> makeWubi(WubiPaths paths) { return std::make_unique<WubiEngine>(std::move(paths)); }

}  // namespace sebtype
