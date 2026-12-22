// SebType core: English on the phone (#244, #789). SebType's own zero-external-dependency C++20 decoder
// (en_dict, en_decoder, en_store) finds the words near the letters typed and keeps the learned words;
// SebType's model (engines/sebtype-lm) ranks them, decides what a space corrects and predicts the next
// words. Apache-2.0, SebType.
//
// Threads: keys and the decoder run on the caller's thread, as every engine's keys do. The model loads on a
// worker thread once the first letter is typed (Decisions #2, 2026-11-11: until then the decoder decides
// alone). A letter's key only types it, so the frontend can show it at once; the decoder runs in settle(),
// which the frontend calls next, and the worker then ranks its words with the model and posts the model's
// strip back through READY, as it does the next words (plan §3, #310). A space that comes while that
// ranking is pending waits for it, up to kRankWait, but only when the rankings timed so far say it will
// come within that; otherwise the decoder's rule decides at once.
#include <sebtype/hosts.h>
#include <sebtype/recent_context.h>

#include <algorithm>
#include <atomic>
#include <cctype>
#include <chrono>
#include <cmath>
#include <condition_variable>
#include <cstdio>
#include <ctime>
#include <map>
#include <mutex>
#include <optional>
#include <string_view>
#include <thread>
#include <unordered_set>
#include <utility>

#ifdef __ANDROID__
#include <sys/resource.h>
#endif

#include "en_decoder.h"
#include "en_dict.h"
#include "en_store.h"
#include "en_unicode.h"
#include "sebtype_lm.h"
#include "trace.h"

namespace sebtype {
namespace {

using en::CandidateKind;
using en::DecoderWord;
using en::kMaxResults;
using en::kMaxWordLength;
using en::T9Candidate;
using en::T9Step;

// Fallback autocorrection threshold on normalized Boltzmann confidence, used until the model loads.
constexpr float kAutocorrectThreshold = 0.15f;
// Double-space period timeout.
constexpr std::chrono::milliseconds kDoubleSpace{1100};
constexpr size_t kNextWords = 5;        // the model's next words asked for; blocked ones leave the list
constexpr size_t kContextChars = 1000;  // the text before the cursor kept; the model reads 450..900 of it
// How long a space waits for the model's ranking of the word before the decoder's rule decides (#310).
constexpr std::chrono::milliseconds kRankWait{400};
// How long the list shown waits for the model's after a key, so it changes once (#450): the phone's rankings
// and next words take 12-56 ms at p95, on the little cores too (docs/perf/2026-11-19-english-little-cores.md).
constexpr std::chrono::milliseconds kHold{100};
namespace ks {
constexpr uint32_t BackSpace = 0xff08, Tab = 0xff09, Return = 0xff0d, KP_Enter = 0xff8d;
}
// After "@": the common mail domains (#53 B10), most used first.
const char *const kEmailDomains[] = {"gmail.com",   "outlook.com", "hotmail.com", "yahoo.com", "icloud.com",
                                     "proton.me",   "qq.com",      "163.com",     "126.com",   "foxmail.com",
                                     "live.com",    "aol.com",     "gmx.com",     "mail.com",  "protonmail.com"};

std::vector<char32_t> codePoints(std::string_view s) { return en::utf8Decode(s); }
std::string utf8(char32_t cp) { return en::utf8Encode(cp); }
std::string utf8(const std::vector<char32_t> &cps) { return en::utf8Encode(cps.data(), cps.size()); }

// The dictionaries and the model have ASCII's apostrophe: a curly one (iOS's, some PC layouts', pasted text's)
// is read as it, and a word typed with one gets it back where it shows (#583).
char32_t asciiApostrophe(char32_t c) { return c == U'’' ? '\'' : c; }
std::vector<char32_t> asciiApostrophes(std::vector<char32_t> cps) {
  for (char32_t &c : cps) c = asciiApostrophe(c);
  return cps;
}
std::string asciiApostrophes(const std::string &s) { return utf8(asciiApostrophes(codePoints(s))); }
std::string curlyApostrophes(const std::string &s) {
  auto cps = codePoints(s);
  std::replace(cps.begin(), cps.end(), char32_t('\''), U'’');
  return utf8(cps);
}

bool isLetter(char32_t c) { return en::isLatinLetter(c); }
char32_t lowerCase(char32_t c) { return en::toLowerLatin(c); }
char32_t upperCase(char32_t c) { return en::toUpperLatin(c); }
char32_t keyChar(uint32_t sym) {
  if (sym >= 0x1000000) return sym - 0x1000000;  // X11's Unicode keysyms
  return sym >= 0x20 && sym < 0x100 && sym != 0x7f ? sym : 0;
}
// Separators that end a word and let a space correct it.
bool isSeparator(char32_t c) { return c == ' ' || std::u32string_view(U".,;:!?)]}\"").find(c) != std::u32string_view::npos; }
// Punctuation that joins the word before it when it comes right after a picked suggestion (#39).
bool joinsWord(char32_t c) { return std::u32string_view(U".,;:!?").find(c) != std::u32string_view::npos; }

// The phantom space a revert took: before any character but word separators, the word connector (' or ’)
// and Unicode's other symbols (© ® ° ™), and before a double quote that opens one. It stays for the next
// character after .,;:!?)]}.
bool spaceBeforeAfterRevert(char32_t c) {
  return asciiApostrophe(c) != '\'' &&
         std::u32string_view(U"\t\n \u00a0()[]{}*&<>+=|.,;:!?/_\"-#$`\\%\u00bf\u00a1\u2014\u2013\u201e\u201c"
                             U"\u201d\u00ab\u00bb\u2039\u203a\u2026\u061f\u060c\u061b~\u00a9\u00ae\u00b0\u2122")
             .find(c) == std::u32string_view::npos;
}
bool keepsPhantomSpace(char32_t c) { return std::u32string_view(U".,;:!?)]}").find(c) != std::u32string_view::npos; }

// Whether TEXT (before the cursor) ends inside a double quote or after a digit, where a double quote gets
// no phantom space.
bool insideQuoteOrAfterDigit(const std::string &text) {
  const auto cps = codePoints(text);
  if (cps.empty()) return false;
  if (cps.back() >= '0' && cps.back() <= '9') return true;
  const auto space = [](char32_t c) {
    return (c >= 0x09 && c <= 0x0d) || (c >= 0x1c && c <= 0x20) || c == 0x1680 || (c >= 0x2000 && c <= 0x2006) ||
           (c >= 0x2008 && c <= 0x200a) || c == 0x2028 || c == 0x2029 || c == 0x205f || c == 0x3000;
  };
  char32_t prev = 0;
  int quotes = 0;
  for (size_t i = cps.size(); i-- > 0;) {
    const char32_t c = cps[i];
    if (c == '"') {
      quotes++;
      if (space(prev)) return false;  // a closing quote
    } else if (c == '\n') {
      break;
    }
    if (space(c) && prev == '"') return true;              // an opening quote
    if (en::isUnicodeLetter(c) && prev == '"') return false;  // a closing one
    prev = c;
  }
  return quotes % 2 == 1;
}

// Whether CPS, two letters or more, are all capitals (DONT, I'LL; not I, 42 or a word in small letters).
bool inCapitals(const std::vector<char32_t> &cps) {
  return cps.size() > 1 && std::all_of(cps.begin(), cps.end(), [](char32_t c) { return c == upperCase(c); }) &&
         std::any_of(cps.begin(), cps.end(), [](char32_t c) { return c != lowerCase(c); });
}

bool isCamelCase(const std::vector<char32_t> &cps) {
  return en::hasCamelTransition(std::u32string_view(cps.data(), cps.size()));
}

std::string withCase(const std::string &word, const std::vector<char32_t> &typed) {
  if (typed.empty() || typed[0] == lowerCase(typed[0])) return word;
  const bool allCaps = inCapitals(typed);
  auto cps = codePoints(word);
  // A word with capitals after its first letter keeps them unless typed in capitals: iPhone typed "Iphone"
  // where a sentence starts was IPhone (#568).
  if (!allCaps && std::any_of(cps.begin() + std::min<size_t>(1, cps.size()), cps.end(),
                              [](char32_t c) { return c != lowerCase(c); }))
    return word;
  for (size_t i = 0; i < cps.size() && (allCaps || i == 0); i++) cps[i] = upperCase(cps[i]);
  return utf8(cps);
}

// Keeps the best CAPACITY words by score, then shorter first, then alphabetically; deduplicating by spelling
// while keeping the higher score.
void addResult(std::vector<DecoderWord> &results, const DecoderWord &w, size_t capacity) {
  auto length = [](const std::string &s) {
    return std::count_if(s.begin(), s.end(), [](char c) { return (c & 0xc0) != 0x80; });
  };
  auto before = [&](const DecoderWord &a, const DecoderWord &b) {
    if (a.score != b.score) return a.score > b.score;
    if (length(a.word) != length(b.word)) return length(a.word) < length(b.word);
    return a.word < b.word;
  };
  for (auto it = results.begin(); it != results.end(); ++it) {
    if (it->word == w.word) {
      if (before(w, *it)) {
        results.erase(it);
        break;
      }
      return;
    }
  }
  auto at = std::lower_bound(results.begin(), results.end(), w, before);
  if (results.size() < capacity) {
    results.insert(at, w);
    return;
  }
  if (at == results.end()) return;
  results.insert(at, w);
  results.pop_back();
}

// Whether the period at DOT_POS in TEXT belongs to an ellipsis ("...") or a non-sentence-ending abbreviation
// ("etc.", "vs.", "e.g.", "Mr.") rather than ending a sentence (#728). Kept in sync with Android's Editor.kt.
bool isNonSentencePeriod(std::string_view text, size_t dotPos) {
  if (dotPos >= text.size() || text[dotPos] != '.') return false;
  const size_t from = dotPos > 32 ? dotPos - 32 : 0;
  size_t aligned = from;
  while (aligned < dotPos && (static_cast<unsigned char>(text[aligned]) & 0xc0) == 0x80) aligned++;
  const auto cps = codePoints(text.substr(aligned, dotPos - aligned));
  size_t start = cps.size();
  while (start > 0 && en::isUnicodeLetter(cps[start - 1])) start--;
  // Ellipsis ("...") or multi-period abbreviation / domain ("e.g.", "i.e.", "U.S.", "Ph.D.")
  if (start > 0 && cps[start - 1] == '.') return true;
  if (start == cps.size()) return false;
  if (start > 0) {
    const char32_t prev = cps[start - 1];
    if (en::isUnicodeNumber(prev) || prev == '_' || en::isUnicodeMark(prev)) return false;
    if ((prev == '\'' || prev == U'’' || prev == '-') &&
        ((start > 1 && (en::isUnicodeLetter(cps[start - 2]) || en::isUnicodeNumber(cps[start - 2]))) ||
         (start == 1 && aligned > 0)))
      return false;
  } else if (aligned > 0) {
    return false;
  }
  std::string word;
  word.reserve(cps.size() - start);
  for (size_t i = start; i < cps.size(); i++) {
    const char32_t cp = cps[i];
    if (cp >= 'A' && cp <= 'Z') word += char(cp + 32);
    else if (cp >= 'a' && cp <= 'z') word += char(cp);
    else return false;
  }
  static const std::unordered_set<std::string_view> kAbbreviations = {
      "etc",    "vs",   "v",     "cf",    "approx", "al",     "eg",   "ie",   "viz",  "ibid", "cit",
      "misc",   "esp",  "incl",  "excl",  "avg",    "cont",   "abbr", "abbrev",
      "fig",    "no",   "nos",   "vol",   "vols",   "p",      "pp",   "ch",   "sect", "eq",   "eds",
      "tel",    "ext",
      "mr",     "mrs",  "ms",    "mx",    "dr",     "prof",   "jr",   "sr",   "gov",  "lt",   "sgt",
      "cpl",    "capt", "maj",   "cmdr",  "adm",    "supt",   "messrs", "mme", "mlle", "esq",
      "st",     "inc",  "ltd",   "corp",  "co",     "ave",    "blvd", "rd",   "ln",   "sq",   "ste",
      "bldg",   "mt",   "dept",  "univ",  "assn",   "intl",   "natl", "govt",
      "feb",    "apr",  "jul",   "aug",   "sep",    "sept",   "oct",  "nov",  "dec",  "tue",  "tues",
      "thur",   "thurs","fri",
  };
  return kAbbreviations.count(word) != 0;
}

// Up to two words before the cursor in the last line of CONTEXT, nearest first: a word ending a sentence
// (or no word) is the beginning of a sentence; a word ending in other punctuation (including non-sentence-
// ending abbreviations and ellipses) ends the context.
en::NgramContext ngramContext(const std::string &context) {
  const auto nl = context.rfind('\n');
  const std::string line = nl == std::string::npos ? context : context.substr(nl + 1);
  std::vector<std::string> words;
  for (size_t i = 0; i < line.size();) {
    const size_t start = line.find_first_not_of(" \t", i);
    if (start == std::string::npos) break;
    const size_t end = std::min(line.find_first_of(" \t", start), line.size());
    words.push_back(line.substr(start, end - start));
    i = end;
  }
  en::NgramContext ctx;
  for (int i = 0; i < 2; i++) {
    const int at = int(words.size()) - 1 - i;
    if (at < 0) {
      if (i == 0) ctx.bos = true;
      break;
    }
    const auto &w = words[static_cast<size_t>(at)];
    const char last = w.back();
    if (last == '!' || last == '?' || (last == '.' && !isNonSentencePeriod(w, w.size() - 1))) {
      if (i == 0) ctx.bos = true;
      break;
    }
    if (!std::isalnum(static_cast<unsigned char>(last)) && last != '\'') break;
    const auto cps = codePoints(w);
    if (cps.size() > size_t(kMaxWordLength)) break;
    ctx.prev[i] = w;
    ctx.count = i + 1;
  }
  return ctx;
}

// --- 9-key (T9) English case & preedit helpers (#739) ---

std::string applyT9Case(const std::string &word, const std::vector<T9Step> &steps) {
  if (steps.empty() || word.empty()) return word;
  const bool anyUpper = std::any_of(steps.begin(), steps.end(), [](const T9Step &s) { return s.upper; });
  if (!anyUpper) return word;
  const bool allUpper = steps.size() > 1 &&
                        std::all_of(steps.begin(), steps.end(), [](const T9Step &s) { return s.upper || s.literal == '\''; });
  auto cps = codePoints(word);
  if (allUpper) {
    for (char32_t &c : cps) c = upperCase(c);
    return utf8(cps);
  }
  if (steps[0].upper) {
    // Preserve internal capitals (e.g. iPhone, SebType) when only the first tap was capitalised (#568).
    if (!std::any_of(cps.begin() + std::min<size_t>(1, cps.size()), cps.end(),
                     [](char32_t c) { return c != lowerCase(c); }))
      cps[0] = upperCase(cps[0]);
  }
  // Preserve explicit literal uppercase taps in mixed predictive/literal input (e.g. 4355 + 'O' -> hellO).
  size_t k = 0;
  for (size_t i = 0; i < steps.size() && k < cps.size(); i++) {
    if (steps[i].literal != '\'' && asciiApostrophe(cps[k]) == '\'') {
      k++;
      if (k >= cps.size()) break;
    }
    if (steps[i].literal != 0 && steps[i].upper) cps[k] = upperCase(cps[k]);
    k++;
  }
  return utf8(cps);
}

std::string t9LiteralString(const std::vector<T9Step> &steps, const std::string &bestPrefix) {
  const bool allLiteral = std::all_of(steps.begin(), steps.end(), [](const T9Step &s) { return s.literal != 0; });
  if (allLiteral) {
    std::vector<char32_t> cps;
    cps.reserve(steps.size());
    for (const T9Step &s : steps) cps.push_back(s.upper ? upperCase(s.literal) : s.literal);
    return utf8(cps);
  }
  const auto prefixCps = codePoints(bestPrefix);
  std::vector<char32_t> out;
  out.reserve(steps.size());
  size_t pIdx = 0;
  for (size_t i = 0; i < steps.size(); i++) {
    if (steps[i].literal) {
      out.push_back(steps[i].literal);
      if (steps[i].literal != '\'')
        while (pIdx < prefixCps.size() && asciiApostrophe(prefixCps[pIdx]) == '\'') pIdx++;
      if (pIdx < prefixCps.size()) pIdx++;
    } else if (pIdx < prefixCps.size()) {
      while (pIdx < prefixCps.size() && prefixCps[pIdx] == '\'') pIdx++;
      if (pIdx < prefixCps.size() && en::t9StepMatches(steps[i], prefixCps[pIdx])) {
        out.push_back(lowerCase(prefixCps[pIdx++]));
      } else {
        const char *ls = en::t9Letters(steps[i].digit);
        out.push_back(ls[0] ? char32_t(ls[0]) : char32_t(steps[i].digit));
      }
    } else {
      const char *ls = en::t9Letters(steps[i].digit);
      out.push_back(ls[0] ? char32_t(ls[0]) : char32_t(steps[i].digit));
    }
  }
  return applyT9Case(utf8(out), steps);
}

std::string t9DigitString(const std::vector<T9Step> &steps) {
  std::string out;
  for (const T9Step &s : steps) {
    if (s.digit) out += s.digit;
    else if (s.literal) out += utf8(s.literal);
  }
  return out;
}

std::string t9PrefixOf(const std::string &word, const std::vector<T9Step> &steps) {
  const auto cps = codePoints(word);
  std::vector<char32_t> out;
  size_t k = 0;
  for (size_t i = 0; i < steps.size() && k < cps.size(); i++) {
    if (steps[i].literal != '\'') {
      while (k < cps.size() && asciiApostrophe(cps[k]) == '\'') out.push_back(cps[k++]);
      if (k >= cps.size()) break;
    }
    out.push_back(cps[k++]);
  }
  return utf8(out);
}

// The keyboard SebType's harness and #46 use until the frontend sends its own: a 1080 x 640 px QWERTY of
// 108 x 160 px keys, with comma, space and period on the bottom row.
Layout defaultLayout() {
  Layout l{1080, 640, {}};
  const char *rows[] = {"qwertyuiop", "asdfghjkl", "zxcvbnm"};
  const int indent[] = {0, 54, 162};
  for (int r = 0; r < 3; r++)
    for (int i = 0; rows[r][i]; i++) l.keys.push_back({char32_t(rows[r][i]), indent[r] + i * 108, r * 160, 108, 160});
  l.keys.push_back({U',', 162, 480, 108, 160});
  l.keys.push_back({U' ', 270, 480, 540, 160});
  l.keys.push_back({U'.', 810, 480, 108, 160});
  return l;
}

class English : public Engine {
 public:
  English(const EnglishPaths &paths, std::function<void()> ready) : paths_(paths), ready_(std::move(ready)) {
    if (!main_.openFile(paths.dictionary, paths.dictionaryOffset, paths.dictionaryLength))
      std::fprintf(stderr, "sebtype: can't open the English dictionary %s\n", paths.dictionary.c_str());
    if (!paths.userDir.empty()) history_.open(paths.userDir);
    setLayout(defaultLayout());
    worker_ = std::thread([this] { work(); });
  }

  ~English() override {
    {
      std::lock_guard g(mutex_);
      stop_ = true;
    }
    wake_.notify_all();
    worker_.join();
    save();
  }

  bool key(const Key &k) override {
    if (k.release) return false;
    if (field_ == Field::Password) return false;
    const char32_t c = keyChar(k.sym);
    // Only the key right after a correction may undo it, and only the one after a reverted word or the
    // punctuation after it adds the space the revert took (its phantom space).
    const auto correction = std::exchange(lastCorrection_, std::nullopt);
    const bool phantom = std::exchange(phantomSpace_, false);
    if (k.mods & (mod::Ctrl | mod::Alt | mod::Super)) {
      commitTyped();
      return false;
    }
    if (field_ != Field::Text) {  // no suggestions: the keys go through, followed for e-mail domains
      if (k.sym == ks::BackSpace) dropLastChar();
      else if (c) context_ += utf8(c);
      changed();
      return false;
    }
    const bool afterPick = std::exchange(afterPick_, false);
    leaveTail();
    const bool t9 = t9Active();
    if (k.sym == ks::BackSpace) {
      if (correction) return revert(*correction);
      if (t9Composing()) {
        t9Steps_.pop_back();
        if (t9Steps_.empty()) {
          resetWord();
          changed();
        } else {
          t9DecodeNow();
        }
        return true;
      }
      if (typed_.empty()) {
        if (reopenBeforeDeleted()) return true;
        dropLastChar();
        changed();
        return false;
      }
      typed_.pop_back(), xs_.pop_back(), ys_.pop_back();
      typedChanged();
      return true;
    }
    if (t9 && ((c >= '2' && c <= '9') || isLetter(c) || (asciiApostrophe(c) == '\'' && t9Composing()))) {
      if (phantom && asciiApostrophe(c) != '\'') {
        if (t9Composing()) commitT9Decision();
        else if (!typed_.empty()) commitWord(utf8(typed_), false);
        commit_ += " ";
        context_ += " ";
      }
      if (!typed_.empty()) commitTyped();
      if (t9Steps_.empty()) loadModel();
      if (c >= '2' && c <= '9') {
        t9Steps_.push_back({char(c), 0, (k.mods & (mod::Shift | mod::Lock)) != 0});
      } else if (isLetter(c)) {
        t9Steps_.push_back({en::t9Digit(c), lowerCase(c), c != lowerCase(c)});
      } else {
        t9Steps_.push_back({0, '\'', false});
      }
      t9DecodeNow();
      return true;
    }
    if (isLetter(c) || (asciiApostrophe(c) == '\'' && !typed_.empty())) {
      if (t9Composing()) commitT9Decision();
      if (phantom && asciiApostrophe(c) != '\'') {  // either apostrophe is the only word connector
        if (!typed_.empty()) commitWord(utf8(typed_), false);
        commit_ += " ";
        context_ += " ";
      }
      if (typed_.empty()) loadModel();
      typed_.push_back(c);
      const auto [x, y] = k.x >= 0 ? std::pair{k.x, k.y} : prox_.keyCenter(lowerCase(asciiApostrophe(c)));
      xs_.push_back(x), ys_.push_back(y);
      typedChanged();
      return true;
    }
    if (k.sym == ks::Return || k.sym == ks::KP_Enter || k.sym == ks::Tab) {
      if (t9Composing()) commitT9Decision();
      else if (!typed_.empty()) commitWord(decision(), false);
      context_ += k.sym == ks::Tab ? "\t" : "\n";
      changed();
      return false;  // the frontend does the field's action or types it
    }
    if (c && isSeparator(c)) {
      const auto now = std::chrono::steady_clock::now();
      const auto lastSpace = std::exchange(lastSpace_, c == ' ' ? now : std::chrono::steady_clock::time_point{});
      // Two spaces after a word (or a space after a picked one): ". ", double-space period.
      if (c == ' ' && doubleSpacePeriod_ && !composing() && (afterPick || now - lastSpace < kDoubleSpace) &&
          spaceEndsSentence()) {
        context_.pop_back();
        edit_.deleteBefore = 1;
        commit_ += ". ";
        context_ += ". ";
        lastSpace_ = {};
        changed();
        return true;
      }
      const bool quoteSpace = phantom && c == '"' && !insideQuoteOrAfterDigit(context_ + currentPreeditText());
      if (afterPick && joinsWord(c) && context_.ends_with(' ')) {
        // "word" picked, then ".": "word. " (#39); a space the user typed keeps the period where it is.
        context_.pop_back();
        edit_.deleteBefore = 1;
      } else if (t9Composing()) {
        commitT9Decision();
      } else if (!typed_.empty()) {
        Correction last{typed_, xs_, ys_, decision(), {}, utf8(c)};
        last.learned = commitWord(last.committed, false);
        if (last.committed != utf8(last.typed)) lastCorrection_ = std::move(last);
      }
      if (quoteSpace) commit_ += " ", context_ += " ";
      commit_ += utf8(c);
      context_ += utf8(c);
      if (edit_.deleteBefore) commit_ += " ", context_ += " ";
      phantomSpace_ = phantom && (keepsPhantomSpace(c) || (c == '"' && !quoteSpace));
      changed();
      return true;
    }
    // Digits, symbols and the keys that move the cursor: the word stays as typed, and after a revert the space
    // it took comes back before a digit or a symbol.
    if (t9Composing()) commitT9Decision();
    else commitTyped();
    if (phantom && c && spaceBeforeAfterRevert(c)) commit_ += " ", context_ += " ";
    if (c) context_ += utf8(c);
    changed();
    return false;
  }

  bool settle() override {
    if (!decodePending_) return false;
    if (t9Composing()) {
      decodePending_ = false;
      t9DispatchLm();
      return true;
    }
    decodeTyped();
    return true;
  }

  // The cursor moved inside the word (to a character from its start), as the frontend saw the user put it.
  void moveCursor(int chars) override {
    if (t9Composing()) {
      if (chars >= 0 && size_t(chars) < codePoints(t9Preedit_).size()) {
        resetWord();
        changed();
      }
      return;
    }
    if (!typed_.empty()) tail_ = typed_.size() - std::clamp(size_t(std::max(chars, 0)), size_t{0}, typed_.size());
  }

  std::string takeCommit() override { return std::exchange(commit_, {}); }
  Edit takeEdit() override { return std::exchange(edit_, {}); }

  Preedit preedit() override {
    if (t9Composing()) {
      takeRanking();
      if (t9Preedit_.empty()) return {};
      return {{{t9Preedit_, true, false}}, int(t9Preedit_.size())};
    }
    if (typed_.empty()) return {};
    const std::string text = utf8(typed_);
    return {{{text, true, false}}, int(utf8(std::vector(typed_.begin(), typed_.end() - tail_)).size())};
  }
  bool composing() override { return !typed_.empty() || !t9Steps_.empty(); }
  void flush() override {
    if (t9Composing()) commitT9Decision();
    else commitTyped();
  }
  void clear() override { resetWord(); }

  std::vector<Candidate> candidates(int max) override {
    std::vector<Candidate> out;
    for (const auto &w : list())
      if (int(out.size()) < max) out.push_back({w, {}});
    return out;
  }
  bool candidateAt(int index, Candidate &out) override {
    const auto l = list();
    if (index < 0 || size_t(index) >= l.size()) return false;
    out = {l[index], {}};
    return true;
  }
  // Of the list last shown: a ranking that came since is shown first (list() takes it).
  int highlighted() override { return shownCorrection_ ? 0 : -1; }

  // A tap picks from the list last shown, never from a ranking that came after it (#310).
  void selectAt(int index) override {
    if (field_ == Field::Password) return;
    const auto l = shown_;
    if (index < 0 || size_t(index) >= l.size()) return;
    // The list of a word committed since, kept until the next words come (#450): it can't replace that word.
    if (shownComposing_ && !composing()) return;
    // Guard against tapping a candidate captured from an earlier T9 digit sequence (#739).
    if (t9Composing() && shownGen_ != gen_) return;
    const std::string &w = l[index];
    if (domains_) {  // the rest of an e-mail address: no space after it
      if (!composing()) edit_.deleteBefore = int(codePoints(afterAt()).size());
      if (!composing()) context_.erase(context_.size() - afterAt().size());
      resetWord();
      commit_ += w;
      context_ += w;
      changed();
      return;
    }
    commitWord(w, true);
    // A reopened word with a space after it in the field: the cursor goes after that space, not a second one
    if (after_.starts_with(' ')) after_.erase(0, 1), edit_.cursor = 1;
    else commit_ += " ";
    context_ += " ";
    afterPick_ = true;
    changed();
  }

  bool latin() override { return false; }
  void setLatin(bool) override {}
  bool shiftTapSwitches(uint32_t) override { return false; }
  bool alternate() override { return false; }
  void setAlternate(bool) override {}

  void setField(Field field) override {
    field_ = field;
    resetWord();
    if (field == Field::Password) {
      context_.clear();
      after_.clear();
      selection_ = false;
    }
    changed();
  }
  void setKeys(Keys keys, bool /*landscape*/) override { keysMode_ = keys; }
  void applySettings(const Settings &s, bool learning) override {
    learning_ = learning;
    autocorrect_ = s.autocorrect;
    doubleSpacePeriod_ = s.doubleSpacePeriod;
    if (s.englishWords != personalWords_) {
      personalWords_ = s.englishWords;
      personal_.rebuild(personalWords_);
    }
  }
  void setLayout(const Layout &layout) override {
    layout_ = layout;
    prox_.setLayout(layout);
  }
  void setRecentContext(const RecentContext *recent, const std::string &scope) override {
    if (recent_ == recent && recentScope_ == scope) return;
    const bool switchedApp = !recentScope_.empty() && !scope.empty() && recentScope_ != scope;
    recent_ = recent;
    recentScope_ = scope;
    // Drop cached strip/shown suggestions and any in-flight LM ranking from the previous scope so
    // stale SessionCache candidates can never stay visible or be committed via selectAt().
    strip_.clear();
    shown_.clear();
    shownCorrection_ = false;
    shownComposing_ = false;
    correction_ = false;
    modelStrip_ = false;
    {
      std::lock_guard g(mutex_);
      rankPending_ = false;
      rankWanted_.reset();
      rankedGen_ = ~uint64_t{0};
      next_.clear();
      nextWanted_.reset();
      nextGen_ = ~uint64_t{0};
    }
    if (t9Composing()) {
      t9DecodeNow();
      t9DispatchLm();
    } else if (!typed_.empty()) {
      changed();
      decodeTyped();
    } else {
      if (switchedApp) {
        context_.clear();
        after_.clear();
        selection_ = false;
        lastCorrection_.reset();
        phantomSpace_ = false;
        afterPick_ = false;
      }
      changed();
    }
  }
  // A word the cursor touches is reopened.
  void setContext(const std::string &before, const std::string &after, bool selection) override {
    resetWord();
    if (field_ == Field::Password) {
      context_.clear();
      after_.clear();
      selection_ = false;
    } else {
      context_ = RecentContext::utf8Tail(before, kContextChars);
      after_ = after;
      selection_ = selection;
    }
    changed();
    if (!selection_ && reopen(0)) decodeTyped();
  }

  void save() override {
    if (!paths_.userDir.empty()) history_.save();
  }
  void trim() override {
    if (std::unique_lock g(modelMutex_, std::try_to_lock); g && model_) model_->trim();
  }
  void forget() override {
    if (!paths_.userDir.empty()) history_.forget();
    context_.clear();
    after_.clear();
    selection_ = false;
    resetWord();
    changed();
  }

 private:
  // The last word a separator corrected, until the next key.
  struct Correction {
    std::vector<char32_t> typed;
    std::vector<int> xs, ys;
    std::string committed, learned, separator;
  };

  // The text ends in a space after a word, a digit or a closing mark: a second space may make it ". ".
  bool spaceEndsSentence() const {
    if (context_.size() < 2 || context_.back() != ' ') return false;
    size_t at = context_.size() - 2;
    while (at > 0 && (context_[at] & 0xc0) == 0x80) at--;
    const auto cps = codePoints(context_.substr(at, context_.size() - 1 - at));
    const char32_t c = cps.empty() ? 0 : cps.back();
    return isLetter(c) || (c >= '0' && c <= '9') || std::u32string_view(U")]}\"'").find(c) != std::u32string_view::npos;
  }

  // The text after the last "@" of the word before the cursor, when it has one.
  std::string afterAt() const {
    const auto start = context_.find_last_of(" \t\n");
    const std::string word = context_.substr(start == std::string::npos ? 0 : start + 1);
    const auto at = word.rfind('@');
    return at == std::string::npos ? std::string{} : word.substr(at + 1);
  }
  bool atEmail() const {
    const auto start = context_.find_last_of(" \t\n");
    return context_.find('@', start == std::string::npos ? 0 : start + 1) != std::string::npos;
  }

  std::vector<std::string> domains(const std::string &typed) const {
    std::string lower;
    for (char32_t c : codePoints(typed)) lower += utf8(lowerCase(c));
    std::vector<std::string> out;
    for (const char *d : kEmailDomains)
      if (std::string_view(d).starts_with(lower) && lower != d) out.push_back(d);
    return out;
  }

  // The list the frontend shows: while typing, the correction a space makes (if any), the typed word, then
  // the others; e-mail domains after "@"; with nothing typed, the next words: the model's once they come,
  // until then the learned words' n-grams.
  std::vector<std::string> list() {
    if (!holding()) {
      shown_ = currentList();
      shownCorrection_ = correction_;
      shownComposing_ = composing();
      shownGen_ = gen_;
    }
    return shown_;
  }
  bool holding() {
    if (t9Composing()) return false;
    if (composing() && decodePending_) return true;
    if (!model_ready_) return false;
    std::lock_guard g(mutex_);
    if (composing()) return rankPending_ && rankedGen_ != gen_ && expectedIn(rankTime_) <= kHold;
    return nextAsked_ == gen_ && nextGen_ != gen_ && field_ == Field::Text && main_.valid() && !atEmail() &&
           expectedIn(nextTime_) <= kHold;
  }
  // Whether a dictionary has WORD, the model's next word, as it is, in small letters, or with only its first
  // letter a capital: shown in capitals, I'M is the dictionary's I'm (#568).
  bool known(const std::string &word) const {
    const std::string small = lowerCaseWord(word);
    auto cps = codePoints(small);
    if (!cps.empty()) cps[0] = upperCase(cps[0]);
    for (const std::string &w : {word, small, utf8(cps)})
      if (main_.has(w) || history_.has(w) || personal_.has(w)) return true;
    return false;
  }

  std::vector<std::string> currentList() {
    if (composing()) {
      takeRanking();
      return strip_;
    }
    domains_ = atEmail();
    if (domains_) return domains(afterAt());
    if (field_ != Field::Text || !main_.valid()) return {};
    std::vector<std::string> words;
    {
      std::lock_guard g(mutex_);
      // The model's next words are pieces it ran on to a word's end: one that no dictionary has ("Thank you
      // thank": youin) isn't offered (#568).
      if (nextGen_ == gen_)
        for (const auto &w : next_)
          if (known(w.word)) words.push_back(w.word);
    }
    if (words.empty() && !paths_.userDir.empty()) {
      const auto context = ngramContext(asciiApostrophes(context_));
      const int64_t now = static_cast<int64_t>(std::time(nullptr));
      for (const auto &w : history_.predict(context, kMaxResults, now))
        if (std::find(words.begin(), words.end(), w.word) == words.end()) words.push_back(w.word);
    }
    std::erase_if(words, [&](const std::string &w) { return main_.offensive(w) || main_.offensive(lowerCaseWord(w)); });
    return words;
  }

  static std::string lowerCaseWord(const std::string &w) {
    std::string out;
    for (char32_t c : codePoints(w)) out += utf8(lowerCase(c));
    return out;
  }

  // The letters typed changed: the text before the cursor did, and the strip is the old one until settle().
  void typedChanged() {
    changed();
    decodePending_ = true;
    std::lock_guard g(mutex_);
    rankPending_ = false;
    rankWanted_.reset();
  }

  bool t9Active() const { return keysMode_ == Keys::NineKey; }
  bool t9Composing() const { return !t9Steps_.empty(); }
  std::string currentPreeditText() const { return t9Composing() ? t9Preedit_ : utf8(typed_); }

  std::string speltT9(const std::string &w) const {
    if (const auto saved = shortcutSpelling_.find(w); saved != shortcutSpelling_.end()) return saved->second;
    const auto &ps = personal_.spellings();
    if (const auto saved = ps.find(w); saved != ps.end()) return applyT9Case(saved->second, t9Steps_);
    return applyT9Case(w, t9Steps_);
  }

  void showT9(const std::vector<std::string> &rankedMain, const std::vector<std::string> &tail) {
    std::vector<std::string> rankedWords;
    auto pushTo = [](std::vector<std::string> &dst, const std::string &w) {
      if (!w.empty() && std::find(dst.begin(), dst.end(), w) == dst.end()) dst.push_back(w);
    };
    if (t9AllLiteral_) {
      const std::string litLower = lowerCaseWord(t9Literal_);
      bool promoted = false;
      for (const auto &w : rankedMain) {
        const std::string sw = speltT9(w);
        if (lowerCaseWord(sw) == litLower) {
          pushTo(rankedWords, sw);
          promoted = true;
          break;
        }
      }
      if (!promoted) pushTo(rankedWords, t9Literal_);
      for (const auto &w : rankedMain) pushTo(rankedWords, speltT9(w));
      pushTo(rankedWords, t9Literal_);
    } else {
      for (const auto &w : rankedMain) pushTo(rankedWords, speltT9(w));
    }

    if (t9AllLiteral_) {
      t9Preedit_ = rankedWords.empty() ? t9Literal_ : rankedWords.front();
    } else if (!t9Exact_.empty()) {
      t9Preedit_ = rankedWords.empty() ? t9Literal_ : rankedWords.front();
    } else if (!rankedWords.empty() && !t9Completions_.empty()) {
      t9Preedit_ = t9PrefixOf(rankedWords.front(), t9Steps_);
    } else {
      t9Preedit_ = t9Literal_;
    }

    strip_.clear();
    if (!rankedWords.empty()) pushTo(strip_, rankedWords.front());
    for (const auto &s : shortcuts_) pushTo(strip_, speltT9(s));
    for (size_t i = 1; i < rankedWords.size(); i++) pushTo(strip_, rankedWords[i]);
    for (const auto &w : tail) pushTo(strip_, speltT9(w));
    if (t9Exact_.empty() && !t9Literal_.empty()) pushTo(strip_, t9Literal_);
    if (t9Exact_.empty() && !t9AllLiteral_) {
      const std::string digits = t9DigitString(t9Steps_);
      if (!digits.empty()) pushTo(strip_, digits);
    }
    if (strip_.empty() && !t9Literal_.empty()) strip_.push_back(t9Literal_);

    correction_ = !strip_.empty() && strip_.front() == t9Preedit_;
  }

  void t9DecodeNow() {
    changed();
    decodePending_ = true;
    {
      std::lock_guard g(mutex_);
      rankPending_ = false;
      rankWanted_.reset();
    }
    modelStrip_ = false;
    domains_ = false;
    shortcuts_.clear();
    shortcutSpelling_.clear();
    t9Exact_.clear();
    t9Completions_.clear();
    t9AllLiteral_ = std::all_of(t9Steps_.begin(), t9Steps_.end(), [](const T9Step &s) { return s.literal != 0; });

    std::string bestPrefix = t9BestPrefix_;
    if (t9Steps_.size() < size_t(kMaxWordLength)) {
      bestPrefix.clear();
      for (const PersonalWord &w : personalWords_) {
        const auto sc = asciiApostrophes(codePoints(w.shortcut));
        if (sc.size() != t9Steps_.size()) continue;
        bool ok = true;
        for (size_t i = 0; i < sc.size(); i++)
          if (!en::t9StepMatches(t9Steps_[i], sc[i])) {
            ok = false;
            break;
          }
        if (ok) {
          const std::string key = asciiApostrophes(w.word);
          if (std::find(shortcuts_.begin(), shortcuts_.end(), key) == shortcuts_.end()) shortcuts_.push_back(key);
          shortcutSpelling_.emplace(key, w.word);
        }
      }

      std::map<std::string, T9Candidate> exactByWord, compByLower;
      auto merge = [&](const std::vector<T9Candidate> &cands) {
        for (const T9Candidate &c : cands) {
          if (c.shortcut) {
            if (std::find(shortcuts_.begin(), shortcuts_.end(), c.word) == shortcuts_.end()) shortcuts_.push_back(c.word);
            continue;
          }
          auto &bucket = c.exact ? exactByWord : compByLower;
          const std::string key = c.exact ? c.word : lowerCaseWord(c.word);
          auto it = bucket.find(key);
          if (it == bucket.end()) {
            bucket.emplace(key, c);
          } else {
            auto &cur = it->second;
            cur.fromUser |= c.fromUser;
            cur.fromMain |= c.fromMain;
            if ((c.fromUser && !cur.fromMain) || c.prob > cur.prob) {
              cur.word = c.word;
              cur.prob = std::max(cur.prob, c.prob);
            }
          }
        }
      };

      if (main_.valid()) {
        const auto context = ngramContext(asciiApostrophes(context_));
        const int64_t now = static_cast<int64_t>(std::time(nullptr));
        const en::FreqCallback histFreq = [&](std::string_view w, uint8_t f) {
          return history_.contextFreq(context, w, f, now);
        };
        merge(en::t9SuggestEnDict(main_, t9Steps_, &bestPrefix));
        if (!history_.trie().empty()) merge(en::t9SuggestMemoryTrie(history_.trie(), t9Steps_, histFreq, &bestPrefix));
        if (!personal_.empty()) merge(en::t9SuggestMemoryTrie(personal_.trie(), t9Steps_, nullptr, &bestPrefix));
      }

      auto rankScore = [](const T9Candidate &c) {
        return c.prob + (c.fromUser && !c.fromMain ? 20 : c.fromUser ? 10 : 0);
      };
      std::unordered_set<std::string> exactLowers;
      for (auto &[k, c] : exactByWord) {
        exactLowers.insert(lowerCaseWord(c.word));
        t9Exact_.push_back(std::move(c));
      }
      std::sort(t9Exact_.begin(), t9Exact_.end(), [&](const T9Candidate &a, const T9Candidate &b) {
        const int sa = rankScore(a), sb = rankScore(b);
        if (sa != sb) return sa > sb;
        return a.word < b.word;
      });
      for (auto &[k, c] : compByLower) {
        if (exactLowers.find(k) == exactLowers.end()) t9Completions_.push_back(std::move(c));
      }
      std::sort(t9Completions_.begin(), t9Completions_.end(), [&](const T9Candidate &a, const T9Candidate &b) {
        const int sa = rankScore(a), sb = rankScore(b);
        if (sa != sb) return sa > sb;
        return a.word < b.word;
      });
      t9BestPrefix_ = !t9Exact_.empty() ? t9Exact_.front().word : bestPrefix;
    }

    t9Literal_ = t9LiteralString(t9Steps_, bestPrefix);
    std::vector<std::string> mainList, tailList;
    for (const auto &c : t9Exact_) mainList.push_back(c.word);
    for (const auto &c : t9Completions_) {
      if (t9Exact_.empty()) mainList.push_back(c.word);
      else tailList.push_back(c.word);
    }
    showT9(mainList, tailList);
  }

  std::string effectiveLmContext() const {
    if (field_ != Field::Text || !recent_ || recentScope_.empty()) return context_;
    const std::string rec = recent_->recentText(recentScope_, kContextChars);
    return RecentContext::composeContext(rec, context_, kContextChars);
  }

  void t9DispatchLm() {
    if (!model_ready_ || t9Steps_.empty() || t9Steps_.size() >= size_t(kMaxWordLength)) return;
    constexpr size_t kMaxLmExact = 12;
    constexpr size_t kMaxLmCompletions = 8;
    const auto &pool = !t9Exact_.empty() ? t9Exact_ : t9Completions_;
    if (pool.size() < 2) return;
    const size_t limit = !t9Exact_.empty() ? kMaxLmExact : kMaxLmCompletions;

    Rank rank{};
    rank.t9 = true;
    rank.context = effectiveLmContext();
    rank.t9FirstUpper = t9Steps_[0].upper;
    // Sentence-start capitalization MUST reflect live on-screen context_ only, never cross-turn RecentContext.
    const auto liveEnd = context_.find_last_not_of(" \n\t");
    rank.t9CapStart = t9Steps_[0].upper || liveEnd == std::string::npos || context_[liveEnd] == '\n' ||
                      context_[liveEnd] == '!' || context_[liveEnd] == '?' ||
                      (context_[liveEnd] == '.' && !isNonSentencePeriod(context_, liveEnd));
    for (size_t i = 0; i < pool.size(); i++) {
      if (i < limit) rank.t9Candidates.push_back(pool[i]);
      else rank.t9Tail.push_back(pool[i].word);
    }
    if (!t9Exact_.empty()) {
      for (const auto &c : t9Completions_) rank.t9Tail.push_back(c.word);
    }
    std::lock_guard g(mutex_);
    rank.gen = gen_;
    rankWanted_ = std::move(rank);
    rankPending_ = true;
    wake_.notify_all();
  }

  // The strip and the correction for the letters typed so far.
  void decodeTyped() {
    decodePending_ = false;
    const std::vector<char32_t> letters = asciiApostrophes(typed_);
    const std::string typed = utf8(letters);
    correction_ = false, modelStrip_ = false;
    strip_.clear();
    // Right after "@" (an address typed in a text field): domains, never a correction.
    domains_ = !context_.empty() && context_.back() == '@';
    if (domains_) {
      strip_ = domains(typed);
      return;
    }
    if (!main_.valid()) return;
    const auto context = ngramContext(asciiApostrophes(context_));
    const int64_t now = static_cast<int64_t>(std::time(nullptr));
    const en::FreqCallback histFreq = [&](std::string_view w, uint8_t f) {
      return history_.contextFreq(context, w, f, now);
    };
    const bool hasHistCtx = history_.hasContext(context);
    std::unordered_map<std::string, float> sessionBoosts;
    if (field_ == Field::Text && learning_ && recent_ && !recentScope_.empty()) {
      sessionBoosts = recent_->sessionWeights(recentScope_, Lang::English);
    }
    en::ContextBoostCallback dictCtxBoost;
    if (hasHistCtx || !sessionBoosts.empty()) {
      dictCtxBoost = [&](std::string_view w) -> float {
        float boost = 0.0f;
        if (hasHistCtx) {
          const uint8_t cf = history_.contextFreq(context, w, 0, now);
          if (cf > 0) boost = std::max(boost, std::min(1.0f, static_cast<float>(cf) / 250.0f));
        }
        if (!sessionBoosts.empty()) {
          std::string lw;
          lw.reserve(w.size());
          for (unsigned char c : w) lw.push_back((c >= 'A' && c <= 'Z') ? static_cast<char>(c - 'A' + 'a') : static_cast<char>(c));
          if (const auto it = sessionBoosts.find(lw); it != sessionBoosts.end()) {
            boost = std::max(boost, 0.85f * it->second);
          }
        }
        return boost;
      };
    }
    std::vector<DecoderWord> personalHits, historyHits;
    const auto recordHit = [](std::vector<DecoderWord> &dst, const DecoderWord &w) {
      for (auto &e : dst) {
        if (e.word == w.word) {
          if (w.score > e.score) e = w;
          return;
        }
      }
      dst.push_back(w);
    };
    const auto suggest = [&](const std::vector<char32_t> &input) {
      std::vector<DecoderWord> out;
      for (const DecoderWord &w : en::suggestEnDict(main_, prox_, input, xs_, ys_, kMaxResults, dictCtxBoost))
        addResult(out, w, kMaxResults);
      std::unordered_map<std::string, std::string> personalMixedByLower;
      if (!personal_.empty()) {
        for (const DecoderWord &w : en::suggestMemoryTrie(personal_.trie(), prox_, input, xs_, ys_, nullptr, kMaxResults)) {
          addResult(out, w, kMaxResults);
          recordHit(personalHits, w);
          if (isCamelCase(codePoints(w.word))) personalMixedByLower.emplace(lowerCaseWord(w.word), w.word);
        }
      }
      if (!history_.trie().empty()) {
        for (DecoderWord w : en::suggestMemoryTrie(history_.trie(), prox_, input, xs_, ys_, histFreq, kMaxResults)) {
          // If Personal Dictionary ("My words") defines an explicit mixed-case spelling (e.g. SebType),
          // never let an older plain-case history entry (sebtype) compete with or override it (#858).
          if (!main_.has(w.word) && !isCamelCase(codePoints(w.word))) {
            if (const auto it = personalMixedByLower.find(lowerCaseWord(w.word)); it != personalMixedByLower.end()) {
              w.word = it->second;
            }
          }
          addResult(out, w, kMaxResults);
          recordHit(historyHits, w);
        }
      }
      return out;
    };
    const std::vector<DecoderWord> results = suggest(letters);

    const auto lower = [](std::vector<char32_t> cps) {
      for (char32_t &c : cps) c = lowerCase(c);
      return cps;
    };
    const auto typedLower = lower(letters);
    shortcuts_.clear(), shortcutSpelling_.clear();
    const auto add = [&](const std::string &word) {
      if (std::find(shortcuts_.begin(), shortcuts_.end(), word) == shortcuts_.end()) shortcuts_.push_back(word);
    };
    // A shortcut's word shows as saved with it, though another word of the same letters is saved otherwise
    // (rock'n'roll and rock’n’roll, #583).
    for (const PersonalWord &w : personalWords_)
      if (lower(asciiApostrophes(codePoints(w.shortcut))) == typedLower) {
        add(asciiApostrophes(w.word));
        shortcutSpelling_.emplace(asciiApostrophes(w.word), w.word);
      }
    if (!results.empty() && results.front().kind == CandidateKind::Shortcut) add(results.front().word);

    const std::string typedLowerText = lowerCaseWord(typed);
    const bool typedCamel = isCamelCase(letters);
    const bool mainHasLower = main_.has(typedLowerText);
    // 1-commit same-app SessionCache entity supply & autocorrect shield (#815):
    // Words committed 1-2 times in this app session are injected on prefix match and shielded from autocorrect
    // without polluting persistent en_history.tsv.
    std::vector<std::string> sessionWords;
    bool sessionExact = false;
    if (field_ == Field::Text && learning_ && recent_ && !recentScope_.empty() && !typedLowerText.empty()) {
      for (const auto &m : recent_->matchingEntries(recentScope_, typedLowerText, 6, Lang::English)) {
        const std::string w = asciiApostrophes(m.text);
        const auto wcps = codePoints(w);
        if (wcps.size() < 2 || wcps.size() >= size_t(kMaxWordLength)) continue;
        if (!std::all_of(wcps.begin(), wcps.end(), [](char32_t c) { return isLetter(c) || c == '\''; })) continue;
        if (main_.offensive(w) || main_.offensive(lowerCaseWord(w))) continue;
        const std::string wl = lowerCaseWord(w);
        if (!wl.starts_with(typedLowerText)) continue;
        if (wl == typedLowerText) sessionExact = true;
        if (std::find(sessionWords.begin(), sessionWords.end(), w) == sessionWords.end()) sessionWords.push_back(w);
      }
    }

    // Non-LM autocorrect rule (used before the model loads or if a ranking times out).
    std::string committed = typed;
    std::vector<std::string> strip;
    bool typedFound = sessionExact;
    for (const DecoderWord &w : results) {
      if (w.word == typed) {
        typedFound = true;
      } else {
        // Never suggest a plain-case duplicate (e.g. stale history "sebtype" -> "Sebtype") against an
        // intentionally typed camelCase word like "SebType" (#858).
        if (typedCamel && !mainHasLower && lowerCaseWord(w.word) == typedLowerText &&
            !isCamelCase(codePoints(w.word)))
          continue;
        if (std::find(strip.begin(), strip.end(), w.word) == strip.end()) strip.push_back(w.word);
      }
    }
    if (typedLowerText.size() >= 2) {
      size_t addedUser = 0;
      for (const auto *hits : {&personalHits, &historyHits}) {
        for (const DecoderWord &w : *hits) {
          if (addedUser >= 2) break;
          if (!isCamelCase(codePoints(w.word))) continue;
          const std::string wl = lowerCaseWord(w.word);
          if (wl == typedLowerText || !wl.starts_with(typedLowerText) || main_.has(w.word)) continue;
          if (std::find(strip.begin(), strip.end(), w.word) == strip.end()) {
            strip.insert(strip.begin() + static_cast<ptrdiff_t>(std::min<size_t>(strip.size(), 1 + addedUser)), w.word);
            ++addedUser;
          }
        }
      }
    }
    for (const std::string &sw : sessionWords) {
      if (lowerCaseWord(sw) != typedLowerText && std::find(strip.begin(), strip.end(), sw) == strip.end())
        strip.push_back(sw);
    }
    if (!results.empty() && !strip.empty()) {
      const DecoderWord &first = results.front();
      const bool whitelisted = first.kind == CandidateKind::Whitelist;
      // Intentional camelCase on a non-dictionary word (e.g. SebType, ChatGPT) must not be autocorrected
      // to a plain-case or lookalike word (Sebtype, Subtype), while held-Shift typos (TEh, BEcuase, DOnt)
      // and canonical mixed-case dictionary words (MacOS -> macOS, GitHbu -> GitHub) still correct (#858).
      const bool firstIsMainCamel = main_.has(first.word) && isCamelCase(codePoints(first.word));
      const bool preserveMixed = typedCamel && !mainHasLower && !firstIsMainCamel;
      const bool allowed = whitelisted || (letters.size() > 1 && !typedFound && !preserveMixed);
      const bool strong = whitelisted || (first.appropriateForAutocorrect &&
                                          en::normalizedScore(std::u32string_view(letters.data(), letters.size()),
                                                              first.word, first.score) >= kAutocorrectThreshold);
      if (allowed && first.kind != CandidateKind::Shortcut && strong) committed = strip.front();
    }
    show(strip, committed);
    if (!model_ready_ || letters.empty() || letters.size() >= size_t(kMaxWordLength)) return;

    const std::vector<DecoderWord> lowered = typed != typedLowerText ? suggest(typedLower) : std::vector<DecoderWord>{};
    const std::vector<DecoderWord> &ranked = typed != typedLowerText ? lowered : results;

    const auto userHas = [&](const std::string &w) { return history_.has(w) || personal_.has(w); };
    const auto allCaps = [](const std::string &w) { return inCapitals(codePoints(w)); };
    auto pickUserCase = [&](const std::vector<DecoderWord> &pool, auto &&hasFn) -> std::string {
      std::string mixedMatch, plainMatch;
      for (const DecoderWord &dw : pool) {
        const std::string &w = dw.word;
        if (lowerCaseWord(w) != typedLowerText || allCaps(w) || !hasFn(w)) continue;
        if (isCamelCase(codePoints(w))) {
          if (mixedMatch.empty()) mixedMatch = w;
        } else if (plainMatch.empty()) {
          plainMatch = w;
        }
      }
      if (!mixedMatch.empty()) return withCase(mixedMatch, letters);
      if (!plainMatch.empty()) return typedCamel ? typed : withCase(plainMatch, letters);
      return {};
    };
    std::string learned;
    if (!main_.has(typed)) {
      if (personal_.has(typed)) {
        learned = typed;
      } else if (!mainHasLower) {
        learned = pickUserCase(personalHits, [&](const std::string &w) { return personal_.has(w); });
      }
      if (learned.empty() && history_.has(typed)) {
        if (!typedCamel && !mainHasLower) {
          for (const DecoderWord &dw : historyHits) {
            if (lowerCaseWord(dw.word) == typedLowerText && isCamelCase(codePoints(dw.word)) &&
                history_.has(dw.word)) {
              learned = withCase(dw.word, letters);
              break;
            }
          }
        }
        if (learned.empty()) learned = typed;
      }
      if (learned.empty() && !mainHasLower) {
        learned = pickUserCase(historyHits, [&](const std::string &w) { return history_.has(w); });
        if (learned.empty() && sessionExact) {
          std::string mixedSession, plainSession;
          for (const std::string &w : sessionWords) {
            if (lowerCaseWord(w) != typedLowerText) continue;
            if (w == typed) {
              learned = typed;
              break;
            }
            if (allCaps(w)) continue;
            if (isCamelCase(codePoints(w))) {
              if (mixedSession.empty()) mixedSession = w;
            } else if (plainSession.empty()) {
              plainSession = w;
            }
          }
          if (learned.empty()) {
            if (!mixedSession.empty()) learned = withCase(mixedSession, letters);
            else if (!plainSession.empty()) learned = typedCamel ? typed : withCase(plainSession, letters);
            else learned = typed;
          }
        }
      }
    }

    const auto &scoreAgainst = typed != typedLowerText ? typedLower : letters;
    const std::u32string_view scoreAgainstView(scoreAgainst.data(), scoreAgainst.size());

    // Detect canonical mixed-case main-dictionary words (e.g. macOS for MacOS, GitHub for GItHub/GitHbu,
    // iPhone for IPhone, eBay for EBay) so stray-Shift or sentence-start variants still normalize to them (#858).
    const bool stray = std::any_of(letters.begin() + 1, letters.end(), [](char32_t c) { return c != lowerCase(c); });
    std::string mainCamelExact;
    bool hasMainCamelCand = false;
    if (stray && learned.empty() && !main_.has(typed) && !mainHasLower && !allCaps(typed)) {
      for (size_t i = 0; i < ranked.size(); ++i) {
        const DecoderWord &r = ranked[i];
        if (!isCamelCase(codePoints(r.word)) || !main_.has(r.word)) continue;
        if (lowerCaseWord(r.word) == typedLowerText) {
          if (mainCamelExact.empty()) mainCamelExact = r.word;
          hasMainCamelCand = true;
          break;
        }
        if (i == 0 && en::normalizedScore(scoreAgainstView, r.word, r.score) >= kAutocorrectThreshold) {
          hasMainCamelCand = true;
        }
      }
    }

    const bool readSmall = learned.empty() && !main_.has(typed) && stray && !allCaps(typed) && mainHasLower;
    const bool readMainCamel = learned.empty() && stray && !mainCamelExact.empty();
    const std::vector<char32_t> &cased = readSmall ? typedLower : letters;
    const std::string word = !learned.empty() ? learned : readMainCamel ? mainCamelExact : utf8(cased);
    const bool wordCamel = isCamelCase(codePoints(word));
    const auto has = [&](const std::string &w) {
      return std::any_of(ranked.begin(), ranked.end(), [&](const DecoderWord &r) { return r.word == w; });
    };

    // Preserve intentionally typed camelCase words whose lowercase form is not in the main dictionary
    // (e.g. SebType, ChatGPT), unless a canonical mixed-case main-dictionary word matches (#858).
    const bool preserveTyped = !learned.empty() || (typedCamel && !mainHasLower && !hasMainCamelCand);
    Rank rank{effectiveLmContext(), word, {}, false, preserveTyped, 0};
    for (const DecoderWord &w : ranked) {
      const bool same = w.word == word || withCase(w.word, cased) == word;
      rank.typedIsWord |= same;
      if (std::find(shortcuts_.begin(), shortcuts_.end(), w.word) != shortcuts_.end()) continue;
      const std::string small = lowerCaseWord(w.word);
      if (!same && small == typedLowerText && !main_.has(w.word) && !isCamelCase(codePoints(w.word)) &&
          (typedCamel || wordCamel))
        continue;
      if (!same && small != w.word && !allCaps(w.word) && small.find('\'') != std::string::npos && has(small))
        continue;
      rank.candidates.push_back({same ? word : w.word,
                                 en::normalizedScore(scoreAgainstView, w.word, w.score),
                                 !same && small.starts_with(typedLowerText) && !main_.has(w.word) && userHas(w.word)});
    }
    // Ensure up to 2 learned/personal mixed-case exact-prefix completions (e.g. "sebt" -> "SebType") stay
    // inside sebtype_lm's scored pool even when >6 dictionary neighbors outscore their prefix prior (#858).
    if (typedLowerText.size() >= 2) {
      size_t userPromoted = 0;
      size_t userInsertPos = std::min<size_t>(rank.candidates.size(), 1);
      auto ensurePrefixCandidate = [&](const DecoderWord &dw) {
        if (userPromoted >= 2) return;
        if (!isCamelCase(codePoints(dw.word))) return;
        const std::string wl = lowerCaseWord(dw.word);
        if (wl == typedLowerText || !wl.starts_with(typedLowerText) || main_.has(dw.word) || !userHas(dw.word)) return;
        if (std::find(shortcuts_.begin(), shortcuts_.end(), dw.word) != shortcuts_.end()) return;
        for (size_t i = 0; i < rank.candidates.size(); ++i) {
          if (lowerCaseWord(rank.candidates[i].word) != wl) continue;
          if (rank.candidates[i].word != dw.word) return;  // another spelling already placed
          if (i > userInsertPos) {
            sebtype_lm::Candidate cand = std::move(rank.candidates[i]);
            rank.candidates.erase(rank.candidates.begin() + static_cast<ptrdiff_t>(i));
            rank.candidates.insert(rank.candidates.begin() + static_cast<ptrdiff_t>(userInsertPos), std::move(cand));
            ++userInsertPos;
          } else {
            userInsertPos = std::max(userInsertPos, i + 1);
          }
          ++userPromoted;
          return;
        }
        rank.candidates.insert(rank.candidates.begin() + static_cast<ptrdiff_t>(userInsertPos),
                               {dw.word, en::normalizedScore(scoreAgainstView, dw.word, dw.score), true});
        ++userInsertPos;
        ++userPromoted;
      };
      for (const DecoderWord &dw : personalHits) ensurePrefixCandidate(dw);
      for (const DecoderWord &dw : historyHits) ensurePrefixCandidate(dw);
    }
    // Inject up to 2 recent SessionCache prefix completions near the front (within sebtype_lm's SCORED_CANDIDATES)
    // so they are scored and surfaced in the strip without displacing the top autocorrect candidate.
    size_t injected = 0;
    size_t insertPos = std::min<size_t>(rank.candidates.size(), 1);
    for (const std::string &sw : sessionWords) {
      if (injected >= 2) break;
      const std::string swLower = lowerCaseWord(sw);
      if (swLower == typedLowerText) continue;
      const bool dup = std::any_of(rank.candidates.begin(), rank.candidates.end(),
                                   [&](const sebtype_lm::Candidate &c) { return lowerCaseWord(c.word) == swLower; });
      if (dup) continue;
      rank.candidates.insert(rank.candidates.begin() + static_cast<ptrdiff_t>(insertPos),
                             {sw, 1.0f, !main_.has(sw)});
      ++insertPos;
      ++injected;
    }
    std::lock_guard g(mutex_);
    rank.gen = gen_;
    rankWanted_ = std::move(rank);
    rankPending_ = true;
    wake_.notify_all();
  }

  void show(std::vector<std::string> strip, std::string committed) {
    const std::string typed = utf8(typed_), letters = asciiApostrophes(typed);
    const char before = context_.empty() ? ' ' : context_.back();
    if (!autocorrect_ || resumed_ || before == '.' || before == '/' || before == ':' ||
        std::isdigit(static_cast<unsigned char>(before))) {
      // When autocorrect is suppressed (e.g. autocorrect off or reopened word), still offer a mixed-case
      // recase of the same letters (e.g. sebtype -> SebType) in the tappable strip (#858).
      if (committed != letters && lowerCaseWord(committed) == lowerCaseWord(letters) &&
          isCamelCase(codePoints(committed)) && std::find(strip.begin(), strip.end(), committed) == strip.end())
        strip.insert(strip.begin(), committed);
      committed = letters;
    }
    const auto &ps = personal_.spellings();
    const auto spelt = [&](const std::string &w) {
      if (w == letters) return typed;
      for (const auto *spellings : {&std::as_const(shortcutSpelling_), &ps})
        if (const auto saved = spellings->find(w); saved != spellings->end()) return withCase(saved->second, typed_);
      return withCase(typed != letters ? curlyApostrophes(w) : w, typed_);
    };
    for (auto &w : strip) w = spelt(w);
    committed = spelt(committed);
    strip_.clear();
    correction_ = committed != typed;
    if (correction_) strip_.push_back(committed);
    strip_.push_back(typed);
    for (const auto &w : strip)
      if (std::find(strip_.begin(), strip_.end(), w) == strip_.end() && w != typed) strip_.push_back(w);
  }

  void takeRanking() {
    std::optional<sebtype_lm::Ranked> ranked;
    {
      std::lock_guard g(mutex_);
      ranked = posted();
    }
    if (ranked) showRanking(*ranked);
  }

  void takeRankingForSpace() {
    TraceSection section("SebType space");
    const char *outcome;
    std::optional<sebtype_lm::Ranked> ranked;
    {
      std::unique_lock l(mutex_);
      if (!rankPending_) outcome = modelStrip_ ? "ready" : "none";
      else if (rankedGen_ == gen_) outcome = "ready";
      else if (expectedIn(rankTime_) > kRankWait) outcome = "skipped";
      else outcome = ranked_.wait_for(l, kRankWait, [&] { return rankedGen_ == gen_; }) ? "waited" : "late";
      ranked = posted();
    }
    if (ranked) showRanking(*ranked);
    TraceSection mark(outcome);
  }

  std::optional<sebtype_lm::Ranked> posted() {
    if (!rankPending_ || rankedGen_ != gen_) return std::nullopt;
    rankPending_ = false;
    return std::move(rankedWords_);
  }
  void showRanking(const sebtype_lm::Ranked &ranked) {
    if (t9Composing()) {
      showT9(ranked.strip, {});
      modelStrip_ = true;
      return;
    }
    auto strip = shortcuts_;
    strip.insert(strip.end(), ranked.strip.begin(), ranked.strip.end());
    show(strip, shortcuts_.empty() ? ranked.committed : asciiApostrophes(utf8(typed_)));
    modelStrip_ = true;
  }

  std::chrono::steady_clock::duration expectedIn(std::chrono::steady_clock::duration time) const {
    using Duration = std::chrono::steady_clock::duration;
    const auto now = std::chrono::steady_clock::now();
    const Duration left = !busy_ ? Duration{} : busyUntil_ > now ? busyUntil_ - now : busyUntil_ - busyStart_;
    return busy_ && rankingGen_ == gen_ ? left : left + time;
  }

  std::string decision() {
    if (t9Composing()) {
      if (decodePending_) {
        decodePending_ = false;
        t9DispatchLm();
      }
      takeRankingForSpace();
      return t9Preedit_;
    }
    if (decodePending_) decodeTyped();
    takeRankingForSpace();
    return correction_ ? strip_.front() : utf8(typed_);
  }

  void commitT9Decision() {
    const bool learnable = !t9Exact_.empty() || t9AllLiteral_;
    const std::string chosen = decision();
    if (learnable) {
      commitWord(chosen, false);
    } else {
      resetWord();
      commit_ += chosen;
      context_ += chosen;
    }
  }

  void commitTyped() {
    leaveTail();
    if (t9Composing()) {
      const std::string text = t9Preedit_;
      resetWord();
      commit_ += text;
      context_ += text;
      return;
    }
    if (typed_.empty()) return;
    const std::string typed = utf8(typed_);
    resetWord();
    commit_ += typed;
    context_ += typed;
  }

  std::string commitWord(const std::string &word, bool picked) {
    std::string learned = learn(word, picked);
    resetWord();
    commit_ += word;
    context_ += word;
    return learned;
  }

  std::string learn(const std::string &typed, bool picked) {
    const std::string word = asciiApostrophes(typed);
    const auto wordCps = codePoints(word);
    if (!learning_ || paths_.userDir.empty() || !main_.valid() || word.empty() ||
        wordCps.size() >= size_t(kMaxWordLength))
      return {};
    if (std::none_of(wordCps.begin(), wordCps.end(), [](char32_t c) { return isLetter(c); })) return {};
    if (main_.offensive(word) || main_.offensive(lowerCaseWord(word))) return {};
    std::string learned = word;
    const std::string lowerWord = lowerCaseWord(word);
    const auto end = context_.find_last_not_of(" \t");
    const bool sentenceStart = end == std::string::npos || context_[end] == '\n' || context_[end] == '!' ||
                               context_[end] == '?' || (context_[end] == '.' && !isNonSentencePeriod(context_, end));
    const bool allUpper = inCapitals(wordCps);
    const bool camel = isCamelCase(wordCps);
    const bool internalMixed =
        en::hasInternalUpperLatin(std::u32string_view(wordCps.data(), wordCps.size())) && !allUpper;
    const bool keepMixed = camel || (internalMixed && (picked || !main_.has(lowerWord)));
    const bool known = main_.has(word) || history_.has(word) || personal_.has(word);
    // Sentence-start auto-capitalization only uppercases the first letter: never flatten intentional
    // camelCase / mixed-case words (SebType, iPhone, macOS, LaTeX, QXpress) or unknown all-caps acronyms (#858).
    if (sentenceStart && !keepMixed && (main_.has(lowerWord) || (!known && !allUpper))) learned = lowerWord;
    const auto context = ngramContext(asciiApostrophes(context_));
    history_.learn(context, learned, known || picked, static_cast<int64_t>(std::time(nullptr)),
                   keepMixed && !main_.has(lowerWord));
    return learned;
  }

  bool revert(const Correction &last) {
    if (!paths_.userDir.empty() && !last.learned.empty()) history_.removeWord(last.learned);
    const std::string typed = utf8(last.typed);
    edit_.deleteBefore = int(codePoints(last.committed).size() + codePoints(last.separator).size());
    context_.erase(context_.size() - std::min(context_.size(), last.committed.size() + last.separator.size()));
    if (last.separator == " ") {
      typed_ = last.typed, xs_ = last.xs, ys_ = last.ys;
      resumed_ = phantomSpace_ = true;
      typedChanged();
    } else {
      commit_ += typed + last.separator;
      context_ += typed + last.separator;
      changed();
    }
    return true;
  }

  bool reopen(int deleted) {
    if (field_ != Field::Text || !main_.valid() || t9Active()) return false;
    auto isPart = [](char32_t c) { return isLetter(c) || asciiApostrophe(c) == '\''; };
    size_t reopenStart = context_.size() - std::min(context_.size(), size_t(4 * kMaxWordLength));
    while (reopenStart < context_.size() && (static_cast<unsigned char>(context_[reopenStart]) & 0xc0u) == 0x80u)
      ++reopenStart;
    const auto before = codePoints(context_.substr(reopenStart));
    auto start = before.end();
    while (start != before.begin() && isPart(start[-1])) --start;
    std::vector<char32_t> word(start, before.end());
    const auto afterCps = codePoints(after_.substr(0, 4 * kMaxWordLength));
    auto end = afterCps.begin();
    while (end != afterCps.end() && isPart(*end)) ++end;
    while (end != afterCps.begin() && !isLetter(end[-1])) --end;
    word.insert(word.end(), afterCps.begin(), end);
    const size_t leading = std::find_if(word.begin(), word.end(), [](char32_t c) { return isLetter(c); }) - word.begin();
    const size_t tail = end - afterCps.begin(), head = word.size() - tail;
    if (leading == word.size() || leading > head || word.size() >= size_t(kMaxWordLength)) return false;
    word.erase(word.begin(), word.begin() + leading);
    context_.erase(context_.size() - utf8(word).size() + utf8(std::vector(word.end() - tail, word.end())).size());
    after_.erase(0, utf8(std::vector(afterCps.begin(), end)).size());
    edit_.recompose = true;
    edit_.composeBefore = int(head - leading) + deleted;
    edit_.composeAfter = int(tail);
    typed_ = word;
    for (char32_t c : word) {
      const auto [x, y] = prox_.keyCenter(lowerCase(asciiApostrophe(c)));
      xs_.push_back(x), ys_.push_back(y);
    }
    tail_ = tail;
    resumed_ = true;
    loadModel();
    typedChanged();
    return true;
  }

  bool reopenBeforeDeleted() {
    if (selection_ || context_.size() < 2 || (!after_.empty() && isLetter(codePoints(after_.substr(0, 4))[0])))
      return false;
    const unsigned char last = context_.back();
    if (last >= 0x80 || isLetter(last) || last == '\'') return false;
    context_.pop_back();
    if (reopen(1)) return true;
    context_ += char(last);
    return false;
  }

  void leaveTail() {
    if (!tail_) return;
    after_.insert(0, utf8(std::vector(typed_.end() - tail_, typed_.end())));
    typed_.resize(typed_.size() - tail_), xs_.resize(typed_.size()), ys_.resize(typed_.size());
    tail_ = 0;
    edit_.recompose = true;
    edit_.composeBefore = int(typed_.size());
    edit_.composeAfter = 0;
    if (typed_.empty()) resetWord();
    else typedChanged();
  }

  void resetWord() {
    typed_.clear(), xs_.clear(), ys_.clear(), strip_.clear();
    t9Steps_.clear(), t9Exact_.clear(), t9Completions_.clear(), t9Preedit_.clear(), t9Literal_.clear(), t9BestPrefix_.clear();
    t9AllLiteral_ = false;
    correction_ = false, decodePending_ = false, resumed_ = false, phantomSpace_ = false;
    tail_ = 0;
    lastCorrection_.reset();
    std::lock_guard g(mutex_);
    rankPending_ = false;
    rankWanted_.reset();
  }

  void dropLastChar() { RecentContext::popLastUtf8Char(context_); }

  void changed() {
    std::lock_guard g(mutex_);
    gen_++;
    next_.clear();
    if (field_ != Field::Text || !typed_.empty() || !t9Steps_.empty() || !(context_.empty() || context_.back() == ' '))
      return;
    nextWanted_ = {context_.empty() ? context_ : effectiveLmContext(), gen_};
    nextAsked_ = gen_;
    if (model_ready_) wake_.notify_all();
  }

  void loadModel() {
    std::lock_guard g(mutex_);
    if (loadAsked_ || paths_.model.empty()) return;
    loadAsked_ = true;
    wake_.notify_all();
  }

  std::chrono::steady_clock::time_point begin(std::chrono::steady_clock::duration time, uint64_t ranking) {
    const auto now = std::chrono::steady_clock::now();
    busy_ = true, busyStart_ = now, busyUntil_ = now + time, rankingGen_ = ranking;
    return now;
  }
  void end(std::chrono::steady_clock::duration &time, std::chrono::steady_clock::time_point start) {
    busy_ = false;
    const auto took = std::chrono::steady_clock::now() - start;
    time = time.count() ? (time + took) / 2 : took;
  }

  void work() {
#ifdef __ANDROID__
    setpriority(PRIO_PROCESS, 0, 5);
#endif
    std::unique_lock l(mutex_);
    for (;;) {
      wake_.wait(l, [&] { return stop_ || (loadAsked_ && !loadTried_) || ((rankWanted_ || nextWanted_) && model_ready_); });
      if (stop_) return;
      if (loadAsked_ && !loadTried_) {
        loadTried_ = true;
        l.unlock();
        try {
          TraceSection section("SebType load");
          const int threads = paths_.threads > 0 ? paths_.threads
                                                 : (std::thread::hardware_concurrency() > 1 ? 2 : 1);
          auto model = std::make_unique<sebtype_lm::Model>(paths_.model, threads, false,
                                                           paths_.modelOffset, paths_.modelLength);
          std::lock_guard g(modelMutex_);
          model_ = std::move(model);
          model_ready_ = true;
        } catch (const std::exception &e) {
          std::fprintf(stderr, "sebtype: %s\n", e.what());
        }
        l.lock();
        continue;
      }
      if (rankWanted_) {
        const Rank r = *std::exchange(rankWanted_, std::nullopt);
        const auto start = begin(rankTime_, r.gen);
        l.unlock();
        sebtype_lm::Ranked ranked;
        {
          TraceSection section("SebType rank");
          std::lock_guard g(modelMutex_);
          if (r.t9) {
            std::vector<std::string> lmWords;
            lmWords.reserve(r.t9Candidates.size());
            const bool capStart = r.t9CapStart;
            for (const auto &c : r.t9Candidates) {
              std::string w = c.word;
              if (capStart && !w.empty()) {
                auto cps = codePoints(w);
                if (!std::any_of(cps.begin() + std::min<size_t>(1, cps.size()), cps.end(),
                                 [](char32_t cp) { return cp != lowerCase(cp); })) {
                  cps[0] = upperCase(cps[0]);
                  w = utf8(cps);
                }
              }
              lmWords.push_back(std::move(w));
            }
            const auto logProbs = model_->scoreInContext(r.context, lmWords);
            std::vector<float> scores(r.t9Candidates.size(), -INFINITY);
            for (size_t i = 0; i < r.t9Candidates.size(); i++) {
              const auto &c = r.t9Candidates[i];
              const float userBonus = c.fromUser ? (!c.fromMain ? 2.5f : 0.6f) : 0.0f;
              scores[i] = logProbs[i] + 0.008f * float(c.prob) + userBonus;
            }
            std::vector<size_t> order(r.t9Candidates.size());
            for (size_t i = 0; i < order.size(); i++) order[i] = i;
            std::stable_sort(order.begin(), order.end(), [&](size_t a, size_t b) { return scores[a] > scores[b]; });
            for (size_t i : order) ranked.strip.push_back(r.t9Candidates[i].word);
            for (const auto &w : r.t9Tail) ranked.strip.push_back(w);
            ranked.committed = ranked.strip.empty() ? std::string{} : ranked.strip.front();
          } else {
            ranked = sebtype_lm::rank(*model_, r.context, r.typed, r.candidates, r.typedIsWord, r.typedIsLearned);
          }
        }
        std::this_thread::sleep_for(paths_.rankDelay);
        l.lock();
        end(rankTime_, start);
        if (r.gen != gen_) continue;
        rankedWords_ = std::move(ranked);
        rankedGen_ = r.gen;
        ranked_.notify_all();
        l.unlock();
        if (ready_) ready_();
        l.lock();
        continue;
      }
      const auto [context, gen] = *std::exchange(nextWanted_, std::nullopt);
      if (gen != gen_) continue;
      const auto start = begin(nextTime_, ~uint64_t{0});
      l.unlock();
      std::vector<sebtype_lm::Word> words;
      {
        TraceSection section("SebType next");
        std::lock_guard g(modelMutex_);
        words = model_->nextWords(context, kNextWords);
      }
      l.lock();
      end(nextTime_, start);
      if (gen != gen_) continue;
      next_ = std::move(words);
      nextGen_ = gen;
      l.unlock();
      if (ready_) ready_();
      l.lock();
    }
  }

  EnglishPaths paths_;
  std::function<void()> ready_;
  en::EnDict main_;
  en::EnHistoryStore history_;
  en::EnPersonalStore personal_;
  std::vector<PersonalWord> personalWords_;
  Layout layout_;
  en::ProximityMap prox_;
  Field field_ = Field::Text;
  Keys keysMode_ = Keys::Letters;
  bool learning_ = true;
  bool autocorrect_ = true, doubleSpacePeriod_ = false;
  const RecentContext *recent_ = nullptr;
  std::string recentScope_;
  std::chrono::steady_clock::time_point lastSpace_;

  std::vector<char32_t> typed_;
  std::vector<int> xs_, ys_;
  std::vector<T9Step> t9Steps_;
  std::vector<T9Candidate> t9Exact_, t9Completions_;
  std::string t9Preedit_, t9Literal_, t9BestPrefix_;
  bool t9AllLiteral_ = false;
  std::string context_;
  std::vector<std::string> strip_;
  std::vector<std::string> shortcuts_;
  std::map<std::string, std::string> shortcutSpelling_;
  bool correction_ = false;
  bool modelStrip_ = false;
  bool domains_ = false;
  bool afterPick_ = false;
  std::optional<Correction> lastCorrection_;
  bool phantomSpace_ = false;
  bool resumed_ = false;
  size_t tail_ = 0;
  std::string after_;
  bool selection_ = false;
  bool decodePending_ = false;
  std::vector<std::string> shown_;
  bool shownCorrection_ = false;
  bool shownComposing_ = false;
  uint64_t shownGen_ = 0;
  std::string commit_;
  Edit edit_;

  struct Rank {
    std::string context, typed;
    std::vector<sebtype_lm::Candidate> candidates;
    bool typedIsWord = false;
    bool typedIsLearned = false;
    uint64_t gen = 0;
    bool t9 = false;
    bool t9FirstUpper = false;
    bool t9CapStart = false;
    std::vector<T9Candidate> t9Candidates;
    std::vector<std::string> t9Tail;
  };
  std::thread worker_;
  std::mutex mutex_, modelMutex_;
  std::condition_variable wake_, ranked_;
  std::optional<Rank> rankWanted_;
  sebtype_lm::Ranked rankedWords_;
  uint64_t rankedGen_ = ~uint64_t{0};
  bool rankPending_ = false;
  bool busy_ = false;
  std::chrono::steady_clock::time_point busyStart_, busyUntil_;
  uint64_t rankingGen_ = ~uint64_t{0};
  std::chrono::steady_clock::duration rankTime_{}, nextTime_{};
  bool stop_ = false, loadAsked_ = false, loadTried_ = false;
  std::atomic<bool> model_ready_ = false;
  std::unique_ptr<sebtype_lm::Model> model_;
  uint64_t gen_ = 0, nextGen_ = ~uint64_t{0}, nextAsked_ = ~uint64_t{0};
  std::optional<std::pair<std::string, uint64_t>> nextWanted_;
  std::vector<sebtype_lm::Word> next_;
};

}  // namespace

std::unique_ptr<Engine> makeEnglish(const EnglishPaths &paths, std::function<void()> ready) {
  return std::make_unique<English>(paths, std::move(ready));
}

}  // namespace sebtype
