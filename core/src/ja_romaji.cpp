// SebType core: rule-driven Japanese romaji->kana FSM implementation. Apache-2.0, SebType.
#include "ja_romaji.h"

#include <algorithm>
#include <cctype>

namespace sebtype::ja {

namespace {

// Built-in fallback table covering all standard Mozc romanji-hiragana rules (used when a minimal
// test dictionary omits the ROMA section).
struct BuiltinRule {
  const char *in;
  const char *out;
  const char *next;
  bool desktopOnly;
};

constexpr BuiltinRule kBuiltinRules[] = {
    {"-", "ー", "", false},    {"~", "〜", "", true},     {".", "。", "", false},    {",", "、", "", false},
    {"[", "「", "", true},     {"]", "」", "", true},     {"z/", "・", "", false},   {"z.", "…", "", false},
    {"z,", "‥", "", false},    {"zh", "←", "", false},    {"zj", "↓", "", false},    {"zk", "↑", "", false},
    {"zl", "→", "", false},    {"z-", "〜", "", false},   {"z[", "『", "", false},   {"z]", "』", "", false},
    {"a", "あ", "", false},    {"i", "い", "", false},    {"u", "う", "", false},    {"e", "え", "", false},
    {"o", "お", "", false},    {"ka", "か", "", false},   {"ki", "き", "", false},   {"ku", "く", "", false},
    {"ke", "け", "", false},   {"ko", "こ", "", false},   {"sa", "さ", "", false},   {"si", "し", "", false},
    {"shi", "し", "", false},  {"su", "す", "", false},   {"se", "せ", "", false},   {"so", "そ", "", false},
    {"ta", "た", "", false},   {"ti", "ち", "", false},   {"chi", "ち", "", false},  {"tu", "つ", "", false},
    {"tsu", "つ", "", false},  {"te", "て", "", false},   {"to", "と", "", false},   {"na", "な", "", false},
    {"ni", "に", "", false},   {"nu", "ぬ", "", false},   {"ne", "ね", "", false},   {"no", "の", "", false},
    {"ha", "は", "", false},   {"hi", "ひ", "", false},   {"hu", "ふ", "", false},   {"fu", "ふ", "", false},
    {"he", "へ", "", false},   {"ho", "ほ", "", false},   {"ma", "ま", "", false},   {"mi", "み", "", false},
    {"mu", "む", "", false},   {"me", "め", "", false},   {"mo", "も", "", false},   {"ya", "や", "", false},
    {"yu", "ゆ", "", false},   {"yo", "よ", "", false},   {"ra", "ら", "", false},   {"ri", "り", "", false},
    {"ru", "る", "", false},   {"re", "れ", "", false},   {"ro", "ろ", "", false},   {"wa", "わ", "", false},
    {"wi", "うぃ", "", false}, {"we", "うぇ", "", false}, {"wo", "を", "", false},   {"nn", "ん", "", false},
    {"n'", "ん", "", false},   {"xn", "ん", "", false},   {"ga", "が", "", false},   {"gi", "ぎ", "", false},
    {"gu", "ぐ", "", false},   {"ge", "げ", "", false},   {"go", "ご", "", false},   {"za", "ざ", "", false},
    {"zi", "じ", "", false},   {"ji", "じ", "", false},   {"zu", "ず", "", false},   {"ze", "ぜ", "", false},
    {"zo", "ぞ", "", false},   {"da", "だ", "", false},   {"di", "ぢ", "", false},   {"du", "づ", "", false},
    {"de", "で", "", false},   {"do", "ど", "", false},   {"ba", "ば", "", false},   {"bi", "び", "", false},
    {"bu", "ぶ", "", false},   {"be", "べ", "", false},   {"bo", "ぼ", "", false},   {"pa", "ぱ", "", false},
    {"pi", "ぴ", "", false},   {"pu", "ぷ", "", false},   {"pe", "ぺ", "", false},   {"po", "ぽ", "", false},
    {"va", "ゔぁ", "", false}, {"vi", "ゔぃ", "", false}, {"vu", "ゔ", "", false},   {"ve", "ゔぇ", "", false},
    {"vo", "ゔぉ", "", false}, {"fa", "ふぁ", "", false}, {"fi", "ふぃ", "", false}, {"fe", "ふぇ", "", false},
    {"fo", "ふぉ", "", false}, {"xa", "ぁ", "", false},   {"xi", "ぃ", "", false},   {"xu", "ぅ", "", false},
    {"xe", "ぇ", "", false},   {"xo", "ぉ", "", false},   {"la", "ぁ", "", false},   {"li", "ぃ", "", false},
    {"lu", "ぅ", "", false},   {"le", "ぇ", "", false},   {"lo", "ぉ", "", false},   {"xtu", "っ", "", false},
    {"xtsu", "っ", "", false}, {"ltu", "っ", "", false},  {"ltsu", "っ", "", false}, {"xya", "ゃ", "", false},
    {"xyu", "ゅ", "", false},  {"xyo", "ょ", "", false},  {"lya", "ゃ", "", false},  {"lyu", "ゅ", "", false},
    {"lyo", "ょ", "", false},  {"xwa", "ゎ", "", false},  {"lwa", "ゎ", "", false},  {"xka", "ヵ", "", false},
    {"lka", "ヵ", "", false},  {"xke", "ヶ", "", false},  {"lke", "ヶ", "", false},  {"kya", "きゃ", "", false},
    {"kyi", "きぃ", "", false},{"kyu", "きゅ", "", false},{"kye", "きぇ", "", false},{"kyo", "きょ", "", false},
    {"gya", "ぎゃ", "", false},{"gyi", "ぎぃ", "", false},{"gyu", "ぎゅ", "", false},{"gye", "ぎぇ", "", false},
    {"gyo", "ぎょ", "", false},{"sya", "しゃ", "", false},{"syi", "しぃ", "", false},{"syu", "しゅ", "", false},
    {"sye", "しぇ", "", false},{"syo", "しょ", "", false},{"sha", "しゃ", "", false},{"shu", "しゅ", "", false},
    {"she", "しぇ", "", false},{"sho", "しょ", "", false},{"zya", "じゃ", "", false},{"zyi", "じぃ", "", false},
    {"zyu", "じゅ", "", false},{"zye", "じぇ", "", false},{"zyo", "じょ", "", false},{"ja", "じゃ", "", false},
    {"ju", "じゅ", "", false}, {"je", "じぇ", "", false}, {"jo", "じょ", "", false}, {"jya", "じゃ", "", false},
    {"jyi", "じぃ", "", false},{"jyu", "じゅ", "", false},{"jye", "じぇ", "", false},{"jyo", "じょ", "", false},
    {"tya", "ちゃ", "", false},{"tyi", "ちぃ", "", false},{"tyu", "ちゅ", "", false},{"tye", "ちぇ", "", false},
    {"tyo", "ちょ", "", false},{"cha", "ちゃ", "", false},{"chu", "ちゅ", "", false},{"che", "ちぇ", "", false},
    {"cho", "ちょ", "", false},{"cya", "ちゃ", "", false},{"cyi", "ちぃ", "", false},{"cyu", "ちゅ", "", false},
    {"cye", "ちぇ", "", false},{"cyo", "ちょ", "", false},{"dya", "ぢゃ", "", false},{"dyi", "ぢぃ", "", false},
    {"dyu", "ぢゅ", "", false},{"dye", "ぢぇ", "", false},{"dyo", "ぢょ", "", false},{"nya", "にゃ", "", false},
    {"nyi", "にぃ", "", false},{"nyu", "にゅ", "", false},{"nye", "にぇ", "", false},{"nyo", "にょ", "", false},
    {"hya", "ひゃ", "", false},{"hyi", "ひぃ", "", false},{"hyu", "ひゅ", "", false},{"hye", "ひぇ", "", false},
    {"hyo", "ひょ", "", false},{"bya", "びゃ", "", false},{"byi", "びぃ", "", false},{"byu", "びゅ", "", false},
    {"bye", "びぇ", "", false},{"byo", "びょ", "", false},{"pya", "ぴゃ", "", false},{"pyi", "ぴぃ", "", false},
    {"pyu", "ぴゅ", "", false},{"pye", "ぴぇ", "", false},{"pyo", "ぴょ", "", false},{"mya", "みゃ", "", false},
    {"myi", "みぃ", "", false},{"myu", "みゅ", "", false},{"mye", "みぇ", "", false},{"myo", "みょ", "", false},
    {"rya", "りゃ", "", false},{"ryi", "りぃ", "", false},{"ryu", "りゅ", "", false},{"rye", "りぇ", "", false},
    {"ryo", "りょ", "", false},{"tha", "てゃ", "", false},{"thi", "てぃ", "", false},{"thu", "てゅ", "", false},
    {"the", "てぇ", "", false},{"tho", "てょ", "", false},{"dha", "でゃ", "", false},{"dhi", "でぃ", "", false},
    {"dhu", "でゅ", "", false},{"dhe", "でぇ", "", false},{"dho", "でょ", "", false},{"tsa", "つぁ", "", false},
    {"tsi", "つぃ", "", false},{"tse", "つぇ", "", false},{"tso", "つぉ", "", false},{"whi", "うぃ", "", false},
    {"whe", "うぇ", "", false},{"who", "うぉ", "", false},{"t'i", "てぃ", "", false},{"d'i", "でぃ", "", false},
    {"t'u", "とぅ", "", false},{"d'u", "どぅ", "", false},{"t'yu", "てゅ", "", false},{"d'yu", "でゅ", "", false},
    {"kk", "っ", "k", false},  {"gg", "っ", "g", false},  {"ss", "っ", "s", false},  {"zz", "っ", "z", false},
    {"jj", "っ", "j", false},  {"tt", "っ", "t", false},  {"tch", "っ", "ch", false},{"dd", "っ", "d", false},
    {"hh", "っ", "h", false},  {"ff", "っ", "f", false},  {"bb", "っ", "b", false},  {"pp", "っ", "p", false},
    {"mm", "っ", "m", false},  {"yy", "っ", "y", false},  {"rr", "っ", "r", false},  {"ww", "っ", "w", false},
    {"www", "w", "ww", false}, {"cc", "っ", "c", false},  {"vv", "っ", "v", false},  {"qq", "っ", "q", false},
    {"xx", "っ", "x", false},  {"ll", "っ", "l", false},
};

std::string applyCaseCycle(std::string_view raw, int cycle) {
  std::string out(raw);
  const int c = ((cycle % 3) + 3) % 3;
  if (c == 0) return out;
  if (c == 1) {
    for (char &ch : out) {
      if (ch >= 'a' && ch <= 'z') ch = static_cast<char>(ch - 'a' + 'A');
    }
    return out;
  }
  // c == 2: Capitalized (first letter upper, rest lower)
  bool first = true;
  for (char &ch : out) {
    if (first && ch >= 'a' && ch <= 'z') {
      ch = static_cast<char>(ch - 'a' + 'A');
      first = false;
    } else if (!first && ch >= 'A' && ch <= 'Z') {
      ch = static_cast<char>(ch - 'A' + 'a');
    } else if ((ch >= 'A' && ch <= 'Z') || (ch >= 'a' && ch <= 'z')) {
      first = false;
    }
  }
  return out;
}

}  // namespace

// --- RomajiTable ---

void RomajiTable::clear() {
  nodes_.clear();
  rules_.clear();
  nodes_.emplace_back();
}

void RomajiTable::addRule(std::string_view in, std::string_view out, std::string_view next) {
  if (in.empty()) return;
  for (unsigned char ch : in) {
    if (ch >= 128) return;
  }
  int cur = 0;
  for (unsigned char ch : in) {
    if (nodes_[cur].children[ch] < 0) {
      nodes_[cur].children[ch] = static_cast<int>(nodes_.size());
      nodes_[cur].hasChild = true;
      nodes_.emplace_back();
    }
    cur = nodes_[cur].children[ch];
  }
  const int ridx = static_cast<int>(rules_.size());
  rules_.push_back({std::string(in), std::string(out), std::string(next)});
  nodes_[cur].ruleIdx = ridx;
}

void RomajiTable::loadFromDict(const JaDict *dict, bool touch) {
  if (!dict || !dict->valid() || dict->romaRuleCount() == 0) {
    loadBuiltin(touch);
    return;
  }
  clear();
  const uint32_t n = dict->romaRuleCount();
  for (uint32_t i = 0; i < n; ++i) {
    const RomaRuleView r = dict->romaRuleAt(i);
    if (r.input.empty()) continue;
    if (touch && r.desktopOnly) continue;
    addRule(r.input, r.output, r.next);
  }
}

void RomajiTable::loadBuiltin(bool touch) {
  clear();
  for (const auto &r : kBuiltinRules) {
    if (touch && r.desktopOnly) continue;
    addRule(r.in, r.out, r.next);
  }
}

RomajiTable::Match RomajiTable::lookup(std::string_view seq) const {
  Match m;
  if (nodes_.empty() || seq.empty()) return m;
  int cur = 0;
  for (unsigned char ch : seq) {
    if (ch >= 128) return m;
    const int nxt = nodes_[cur].children[ch];
    if (nxt < 0) return m;
    cur = nxt;
  }
  m.isPrefix = true;
  m.hasChildren = nodes_[cur].hasChild;
  if (nodes_[cur].ruleIdx >= 0) {
    m.hasExact = true;
    m.output = rules_[nodes_[cur].ruleIdx].output;
    m.next = rules_[nodes_[cur].ruleIdx].next;
  }
  return m;
}

// --- RomajiBuffer ---

void RomajiBuffer::init(const RomajiTable *table, bool touch) {
  table_ = table;
  touch_ = touch;
  clear();
}

void RomajiBuffer::clear() {
  atoms_.clear();
  cursor_ = 0;
  pending_.clear();
  latinRun_ = false;
}

void RomajiBuffer::restore(const Snapshot &s) {
  atoms_ = s.atoms;
  cursor_ = std::min(s.cursor, atoms_.size());
  pending_ = s.pending;
  latinRun_ = s.latinRun;
}

void RomajiBuffer::dropPrefixAtoms(size_t n) {
  if (n >= atoms_.size()) {
    atoms_.clear();
    cursor_ = 0;
    return;
  }
  atoms_.erase(atoms_.begin(), atoms_.begin() + static_cast<ptrdiff_t>(n));
  cursor_ = cursor_ > n ? cursor_ - n : 0;
}

void RomajiBuffer::insertAtom(std::string raw, std::string hira, bool latin) {
  atoms_.insert(atoms_.begin() + static_cast<ptrdiff_t>(cursor_),
                RomajiAtom{std::move(raw), std::move(hira), latin});
  ++cursor_;
}

void RomajiBuffer::emitStringAsAtoms(std::string_view raw, std::string_view hira, bool latin) {
  const auto cps = utf8Codepoints(hira);
  if (cps.empty()) return;
  if (cps.size() == 1) {
    insertAtom(std::string(raw), std::string(hira), latin);
    return;
  }
  // Multi-kana output (e.g. "kya" -> "きゃ"): split into per-character atoms so character-level
  // Backspace deletes 'ゃ' then 'き' cleanly while preserving the full raw sequence across atoms.
  for (size_t i = 0; i < cps.size(); ++i) {
    std::string chUtf8;
    appendUtf8(cps[i], chUtf8);
    // Attach raw prefix to first atom, rest empty (or proportional split) so rawAscii() is exact.
    std::string atomRaw;
    if (i == 0) {
      atomRaw = std::string(raw);
    }
    insertAtom(std::move(atomRaw), std::move(chUtf8), latin);
  }
}

void RomajiBuffer::insertChar(char32_t cp, bool shiftHeld) {
  // Non-ASCII character (e.g. direct kana/symbol tap on touch keyboard)
  if (cp >= 0x80) {
    finalizePending();
    latinRun_ = false;
    std::string utf8;
    appendUtf8(cp, utf8);
    std::string hira = katakanaToHiragana(utf8);
    insertAtom(utf8, std::move(hira), false);
    return;
  }
  const char c = static_cast<char>(cp);

  // Full/Half Alphanumeric modes insert ASCII directly.
  if (mode_ == InputMode::FullAlnum || mode_ == InputMode::HalfAlnum) {
    finalizePending();
    std::string s(1, c);
    insertAtom(s, s, true);
    return;
  }

  // PC Shift+letter Latin run (e.g. Shift+A followed by "pple" -> "Apple")
  if (!touch_) {
    const bool isUpper = (c >= 'A' && c <= 'Z');
    const bool isLower = (c >= 'a' && c <= 'z');
    if (isUpper && (shiftHeld || !latinRun_)) {
      finalizePending();
      latinRun_ = true;
      std::string s(1, c);
      insertAtom(s, s, true);
      return;
    }
    if (latinRun_) {
      if (isLower || isUpper || (c >= '0' && c <= '9') || c == '_' || c == '-' || c == '.' || c == '\'') {
        std::string s(1, c);
        insertAtom(s, s, true);
        return;
      }
      latinRun_ = false;
    }
  } else {
    // On mobile, uppercase letters fold to lowercase romaji.
    if (c >= 'A' && c <= 'Z') {
      feedRomajiByte(static_cast<char>(c - 'A' + 'a'));
      return;
    }
  }

  // Lowercase ASCII or punctuation -> feed romaji FSM
  feedRomajiByte(c);
}

void RomajiBuffer::feedRomajiByte(char c) {
  if (!table_) {
    std::string s(1, c);
    insertAtom(s, s, false);
    return;
  }
  pending_.push_back(c);

  // Guard against any pathological loop
  for (int guard = 0; guard < 16 && !pending_.empty(); ++guard) {
    const auto m = table_->lookup(pending_);
    if (m.hasExact && !m.hasChildren) {
      // Unambiguous exact rule match!
      std::string rawConsumed = pending_;
      if (!m.next.empty() && rawConsumed.size() >= m.next.size()) {
        rawConsumed.resize(rawConsumed.size() - m.next.size());
      }
      emitStringAsAtoms(rawConsumed, m.output, false);
      pending_ = std::string(m.next);
      return;
    }
    if (m.isPrefix) {
      // Valid prefix (or ambiguous prefix like "ww" / "n"): wait for next keystroke.
      return;
    }

    // Dead end: flush longest matching prefix in pending_ (or 'n' -> 'ん', or literal first char)
    // and continue processing the remainder!
    size_t bestLen = 0;
    RomajiTable::Match bestMatch;
    for (size_t len = pending_.size() - 1; len >= 1; --len) {
      auto pm = table_->lookup(std::string_view(pending_).substr(0, len));
      if (pm.hasExact) {
        bestLen = len;
        bestMatch = pm;
        break;
      }
    }
    if (bestLen > 0) {
      std::string rawConsumed = pending_.substr(0, bestLen);
      if (!bestMatch.next.empty() && rawConsumed.size() >= bestMatch.next.size()) {
        rawConsumed.resize(rawConsumed.size() - bestMatch.next.size());
      }
      emitStringAsAtoms(rawConsumed, bestMatch.output, false);
      std::string rest = std::string(bestMatch.next) + pending_.substr(bestLen);
      pending_ = std::move(rest);
      continue;
    }

    if (pending_[0] == 'n') {
      emitStringAsAtoms("n", "ん", false);
      pending_.erase(0, 1);
      continue;
    }

    // No rule matches pending_[0]: emit it as a literal atom and continue with the rest.
    std::string lit(1, pending_[0]);
    insertAtom(lit, lit, false);
    pending_.erase(0, 1);
  }
}

void RomajiBuffer::finalizePending() {
  if (pending_.empty()) return;
  // First check if pending_ itself is an exact rule (e.g. "ww" -> "っ" + "w")
  if (table_) {
    const auto m = table_->lookup(pending_);
    if (m.hasExact) {
      std::string rawConsumed = pending_;
      if (!m.next.empty() && rawConsumed.size() >= m.next.size()) {
        rawConsumed.resize(rawConsumed.size() - m.next.size());
      }
      emitStringAsAtoms(rawConsumed, m.output, false);
      pending_ = std::string(m.next);
    }
  }
  if (pending_ == "n") {
    emitStringAsAtoms("n", "ん", false);
    pending_.clear();
    return;
  }
  if (!pending_.empty()) {
    for (char ch : pending_) {
      std::string s(1, ch);
      insertAtom(s, s, false);
    }
    pending_.clear();
  }
}

bool RomajiBuffer::backspace() {
  if (!pending_.empty()) {
    pending_.pop_back();
    return true;
  }
  if (cursor_ == 0) return false;
  atoms_.erase(atoms_.begin() + static_cast<ptrdiff_t>(cursor_ - 1));
  --cursor_;
  if (atoms_.empty()) latinRun_ = false;
  return true;
}

bool RomajiBuffer::del() {
  if (!pending_.empty()) finalizePending();
  if (cursor_ >= atoms_.size()) return false;
  atoms_.erase(atoms_.begin() + static_cast<ptrdiff_t>(cursor_));
  if (atoms_.empty()) latinRun_ = false;
  return true;
}

void RomajiBuffer::moveCursorLeft() {
  finalizePending();
  if (cursor_ > 0) --cursor_;
}

void RomajiBuffer::moveCursorRight() {
  finalizePending();
  if (cursor_ < atoms_.size()) ++cursor_;
}

void RomajiBuffer::moveCursorHome() {
  finalizePending();
  cursor_ = 0;
}

void RomajiBuffer::moveCursorEnd() {
  finalizePending();
  cursor_ = atoms_.size();
}

void RomajiBuffer::moveCursorTo(size_t charPos) {
  finalizePending();
  cursor_ = std::min(charPos, atoms_.size());
}

std::string RomajiBuffer::reading(bool finalizeForQuery) const {
  std::string out;
  out.reserve(atoms_.size() * 3 + pending_.size() + 3);
  for (size_t i = 0; i < cursor_; ++i) out += atoms_[i].hira;
  if (!pending_.empty()) {
    if (finalizeForQuery && pending_ == "n") {
      out += "ん";
    } else if (finalizeForQuery && table_) {
      const auto m = table_->lookup(pending_);
      if (m.hasExact) {
        out += m.output;
        out += m.next;
      } else {
        out += pending_;
      }
    } else {
      out += pending_;
    }
  }
  for (size_t i = cursor_; i < atoms_.size(); ++i) out += atoms_[i].hira;
  return out;
}

std::string RomajiBuffer::rawAscii() const {
  std::string out;
  out.reserve(atoms_.size() * 2 + pending_.size());
  for (size_t i = 0; i < cursor_; ++i) out += atoms_[i].raw;
  out += pending_;
  for (size_t i = cursor_; i < atoms_.size(); ++i) out += atoms_[i].raw;
  return out;
}

std::string RomajiBuffer::readingSlice(size_t startAtom, size_t endAtom) const {
  std::string out;
  endAtom = std::min(endAtom, atoms_.size());
  for (size_t i = startAtom; i < endAtom; ++i) out += atoms_[i].hira;
  return out;
}

std::string RomajiBuffer::rawSlice(size_t startAtom, size_t endAtom) const {
  std::string out;
  endAtom = std::min(endAtom, atoms_.size());
  for (size_t i = startAtom; i < endAtom; ++i) out += atoms_[i].raw;
  return out;
}

std::string RomajiBuffer::displayText(int *cursorByteOut) const {
  auto renderAtom = [&](const RomajiAtom &a) -> std::string {
    if (a.latin) {
      if (mode_ == InputMode::FullAlnum) return toFullWidthAscii(a.raw);
      return a.raw;
    }
    switch (mode_) {
      case InputMode::Hiragana: return a.hira;
      case InputMode::FullKatakana: return hiraganaToKatakana(a.hira);
      case InputMode::HalfKatakana: return toHalfWidthKatakana(a.hira);
      case InputMode::FullAlnum: return toFullWidthAscii(a.raw.empty() ? a.hira : a.raw);
      case InputMode::HalfAlnum: return a.raw.empty() ? toHalfWidthAscii(a.hira) : a.raw;
    }
    return a.hira;
  };

  std::string out;
  out.reserve(atoms_.size() * 3 + pending_.size());
  for (size_t i = 0; i < cursor_; ++i) out += renderAtom(atoms_[i]);
  if (!pending_.empty()) {
    if (mode_ == InputMode::FullAlnum) out += toFullWidthAscii(pending_);
    else out += pending_;
  }
  const int curByte = static_cast<int>(out.size());
  for (size_t i = cursor_; i < atoms_.size(); ++i) out += renderAtom(atoms_[i]);
  if (cursorByteOut) *cursorByteOut = curByte;
  return out;
}

std::string RomajiBuffer::toHiragana(std::string_view reading) { return katakanaToHiragana(reading); }

std::string RomajiBuffer::toFullKatakana(std::string_view reading) { return hiraganaToKatakana(reading); }

std::string RomajiBuffer::toHalfWidth(std::string_view reading, std::string_view raw) {
  std::string hk = toHalfWidthKatakana(reading);
  if (!hk.empty()) return hk;
  return toHalfWidthAscii(raw);
}

std::string RomajiBuffer::toFullAlnum(std::string_view raw, int cycle) {
  return toFullWidthAscii(applyCaseCycle(raw, cycle));
}

std::string RomajiBuffer::toHalfAlnum(std::string_view raw, int cycle) {
  return toHalfWidthAscii(applyCaseCycle(raw, cycle));
}

}  // namespace sebtype::ja
