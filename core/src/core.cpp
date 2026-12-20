// SebType core: languages and switching, the hotkeys, the tray menu and the settings. Apache-2.0, SebType.
#include <sebtype/core.h>

#include <algorithm>
#include <array>
#include <cctype>
#include <charconv>
#include <sstream>
#include <utility>

namespace sebtype {

namespace {
namespace ks {
constexpr uint32_t space = 0x20, grave = 0x60, F = 0x46, f = 0x66;
constexpr uint32_t BackSpace = 0xff08, Return = 0xff0d, KP_Enter = 0xff8d;
constexpr uint32_t Shift_L = 0xffe1, Shift_R = 0xffe2, Caps_Lock = 0xffe5;
}  // namespace ks

char32_t nextUtf8(std::string_view s, size_t &pos) {
  if (pos >= s.size()) return 0;
  const unsigned char c = static_cast<unsigned char>(s[pos]);
  if (c < 0x80) {
    pos += 1;
    return c;
  }
  if ((c >> 5) == 0x6 && pos + 1 < s.size()) {
    const unsigned char c1 = static_cast<unsigned char>(s[pos + 1]);
    if ((c1 & 0xc0) == 0x80) {
      pos += 2;
      return ((c & 0x1f) << 6) | (c1 & 0x3f);
    }
  }
  if ((c >> 4) == 0xe && pos + 2 < s.size()) {
    const unsigned char c1 = static_cast<unsigned char>(s[pos + 1]);
    const unsigned char c2 = static_cast<unsigned char>(s[pos + 2]);
    if ((c1 & 0xc0) == 0x80 && (c2 & 0xc0) == 0x80) {
      pos += 3;
      return ((c & 0x0f) << 12) | ((c1 & 0x3f) << 6) | (c2 & 0x3f);
    }
  }
  if ((c >> 3) == 0x1e && pos + 3 < s.size()) {
    const unsigned char c1 = static_cast<unsigned char>(s[pos + 1]);
    const unsigned char c2 = static_cast<unsigned char>(s[pos + 2]);
    const unsigned char c3 = static_cast<unsigned char>(s[pos + 3]);
    if ((c1 & 0xc0) == 0x80 && (c2 & 0xc0) == 0x80 && (c3 & 0xc0) == 0x80) {
      pos += 4;
      return ((c & 0x07) << 18) | ((c1 & 0x3f) << 12) | ((c2 & 0x3f) << 6) | (c3 & 0x3f);
    }
  }
  pos += 1;
  return 0;
}

bool hasSessionWordChar(std::string_view s) {
  for (size_t pos = 0; pos < s.size();) {
    const char32_t cp = nextUtf8(s, pos);
    if ((cp >= 'a' && cp <= 'z') || (cp >= 'A' && cp <= 'Z') ||
        (cp >= 0x3400 && cp <= 0x4dbf) || (cp >= 0x4e00 && cp <= 0x9fff) ||
        (cp >= 0x20000 && cp <= 0x3134f) ||
        (cp >= 0x3041 && cp <= 0x3096) || (cp >= 0x30a1 && cp <= 0x30f6)) {
      return true;
    }
  }
  return false;
}

bool isEnglishWordChar(unsigned char c) {
  return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || c == '\'';
}

std::string asciiLower(std::string_view s) {
  std::string out;
  out.reserve(s.size());
  for (unsigned char c : s) {
    out.push_back(c >= 'A' && c <= 'Z' ? static_cast<char>(c - 'A' + 'a') : static_cast<char>(c));
  }
  return out;
}

// Rime's limit for a Shift tap (ascii_composer.cc): a longer press is Shift held, not a switch.
constexpr auto kShiftTap = std::chrono::milliseconds(500);

bool isShift(uint32_t sym) { return sym == ks::Shift_L || sym == ks::Shift_R; }

// The popup's mode words in English, 中文 and 日本語 (#205), worded as the Configurator words them where it
// names the same mode: English letters (英文字母, 英字) and hiragana (平假名, ひらがな).
struct Words {
  const char *en, *zh, *ja;
  const char *in(Lang ui) const { return ui == Lang::Chinese ? zh : ui == Lang::Japanese ? ja : en; }
};
constexpr Words kZhLatin{"Latin Mode", "英文字母", "英字"}, kJaLatin{"Direct", "英文字母", "英字"},
    kKatakana{"Full Katakana", "片假名", "カタカナ"}, kHiragana{"Hiragana", "平假名", "ひらがな"};

constexpr std::array<std::pair<const char *, uint16_t>, 12> kFuzzyNames{{
    {"z_zh", fuzzy::Z_ZH},
    {"c_ch", fuzzy::C_CH},
    {"s_sh", fuzzy::S_SH},
    {"l_n", fuzzy::L_N},
    {"f_h", fuzzy::F_H},
    {"r_l", fuzzy::R_L},
    {"k_g", fuzzy::K_G},
    {"an_ang", fuzzy::AN_ANG},
    {"en_eng", fuzzy::EN_ENG},
    {"in_ing", fuzzy::IN_ING},
    {"ian_iang", fuzzy::IAN_IANG},
    {"uan_uang", fuzzy::UAN_UANG},
}};

uint16_t parseFuzzy(std::string_view value) {
  uint16_t mask = 0;
  size_t pos = 0;
  while (pos < value.size()) {
    size_t comma = value.find(',', pos);
    if (comma == std::string_view::npos) comma = value.size();
    std::string_view tok = value.substr(pos, comma - pos);
    while (!tok.empty() && std::isspace(static_cast<unsigned char>(tok.front()))) tok.remove_prefix(1);
    while (!tok.empty() && std::isspace(static_cast<unsigned char>(tok.back()))) tok.remove_suffix(1);
    std::string lower(tok.size(), '\0');
    std::ranges::transform(tok, lower.begin(), [](unsigned char c) { return static_cast<char>(std::tolower(c)); });
    for (const auto &[name, bit] : kFuzzyNames) {
      if (lower == name) {
        mask |= bit;
        break;
      }
    }
    pos = comma + 1;
  }
  return mask;
}

std::string serializeFuzzy(uint16_t mask) {
  std::string out;
  for (const auto &[name, bit] : kFuzzyNames) {
    if (mask & bit) out += (out.empty() ? "" : ",") + std::string(name);
  }
  return out;
}

ChineseScheme parseChineseScheme(std::string_view value) {
  while (!value.empty() && std::isspace(static_cast<unsigned char>(value.front()))) value.remove_prefix(1);
  while (!value.empty() && std::isspace(static_cast<unsigned char>(value.back()))) value.remove_suffix(1);
  std::string lower(value.size(), '\0');
  std::ranges::transform(value, lower.begin(), [](unsigned char c) { return static_cast<char>(std::tolower(c)); });
  if (lower == "wubi86") return ChineseScheme::Wubi86;
  return ChineseScheme::Pinyin;
}
}  // namespace

const char *langId(Lang lang) {
  switch (lang) {
    case Lang::Chinese: return "zh";
    case Lang::Japanese: return "ja";
    default: return "en";
  }
}

std::string langName(Lang lang) {
  switch (lang) {
    case Lang::Chinese: return "中文";
    case Lang::Japanese: return "日本語";
    default: return "English";
  }
}

Lang systemLanguage(const std::function<const char *(const char *)> &getenv) {
  for (const char *var : {"LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"}) {
    const char *v = getenv(var);
    std::string_view locale = v ? v : "";
    locale = locale.substr(0, locale.find(':'));  // LANGUAGE lists several, the first preferred
    if (locale.empty()) continue;
    return locale.starts_with("zh") ? Lang::Chinese : locale.starts_with("ja") ? Lang::Japanese : Lang::English;
  }
  return Lang::English;
}

Settings Settings::parse(std::string_view ini) {
  Settings s;
  std::istringstream in{std::string(ini)};
  std::string line, section;
  auto flag = [](std::string_view v) { return v == "true"; };
  while (std::getline(in, line)) {
    if (!line.empty() && line.back() == '\r') line.pop_back();
    if (line.size() > 1 && line.front() == '[' && line.back() == ']') {
      section = line.substr(1, line.size() - 2);
      continue;
    }
    const auto eq = line.find('=');
    if (eq == std::string::npos) continue;
    const std::string key = line.substr(0, eq), value = line.substr(eq + 1);
    if (section == "Languages" && key == "Order") {
      s.languages.clear();
      std::istringstream ids(value);
      for (std::string id; std::getline(ids, id, ',');) {
        for (Lang l : {Lang::English, Lang::Chinese, Lang::Japanese}) {
          if (id == langId(l) && std::ranges::find(s.languages, l) == s.languages.end()) s.languages.push_back(l);
        }
      }
      if (s.languages.empty()) s.languages.push_back(Lang::English);
    } else if (section == "Chinese") {
      if (key == "Traditional") s.traditional = flag(value);
      else if (key == "FullWidthPunctuation") s.fullWidthPunctuation = flag(value);
      else if (key == "Emoji") s.emoji = flag(value);
      else if (key == "Fuzzy") s.fuzzyPinyin = parseFuzzy(value);
      else if (key == "Scheme") s.chineseScheme = parseChineseScheme(value);
    } else if (section == "Japanese" && key == "HalfWidthSpace") {
      s.halfWidthSpace = flag(value);
    } else if (section == "Candidates") {
      if (key == "PinyinRow") s.pinyinRow = value != "0";
      else if (key == "PageSize") {
        int n = 0;
        const auto [at, ec] = std::from_chars(value.data(), value.data() + value.size(), n);
        if (ec == std::errc() && at == value.data() + value.size() && n >= 1 && n <= 128) s.pageSize = n;
      }
    } else if (section == "Learning" && key == "On") {
      s.learning = flag(value);
    }
  }
  return s;
}

std::string Settings::serialize() const {
  std::string order;
  for (Lang l : languages) order += (order.empty() ? "" : ",") + std::string(langId(l));
  std::string out = "[Languages]\nOrder=" + order + "\n", chinese;
  auto put = [&](const char *key, const std::optional<bool> &v) {
    if (v) chinese += std::string(key) + "=" + (*v ? "true" : "false") + "\n";
  };
  put("Traditional", traditional);
  put("FullWidthPunctuation", fullWidthPunctuation);
  put("Emoji", emoji);
  if (fuzzyPinyin != 0) chinese += "Fuzzy=" + serializeFuzzy(fuzzyPinyin) + "\n";
  if (chineseScheme != ChineseScheme::Pinyin) chinese += "Scheme=" + std::string(chineseSchemeId(chineseScheme)) + "\n";
  if (!chinese.empty()) out += "[Chinese]\n" + chinese;
  if (halfWidthSpace) out += std::string("[Japanese]\nHalfWidthSpace=") + (*halfWidthSpace ? "true" : "false") + "\n";
  std::string candidates;
  if (!pinyinRow) candidates += "PinyinRow=0\n";
  if (pageSize != 6) candidates += "PageSize=" + std::to_string(pageSize) + "\n";
  if (!candidates.empty()) out += "[Candidates]\n" + candidates;
  if (!learning) out += "[Learning]\nOn=false\n";
  return out;
}

Core::Core(EngineFactory factory, Settings settings, Clock clock)
    : factory_(std::move(factory)), clock_(std::move(clock)), recent_(clock_), lastKey_(clock_()) {
  setSettings(std::move(settings));
  lang_ = settings_.languages.front();
}

bool Core::canRecordRecent() const {
  return settings_.learning && fieldLearning_ && field_ == Field::Text && !scope_.empty();
}

std::string Core::effectiveScope() const { return canRecordRecent() ? scope_ : std::string{}; }

std::string Core::activeScope() const { return effectiveScope(); }

void Core::syncRecentContext() {
  const std::string eff = effectiveScope();
  forEachEngine([&](Engine &e) { e.setRecentContext(&recent_, eff); });
}

void Core::setScope(const std::string &scope, bool named) {
  const bool valid = named && !scope.empty() && scope != "wayland-unknown";
  const std::string nextScope = valid ? scope : std::string{};
  if (nextScope == scope_) return;
  flushPendingTurn();
  scope_ = nextScope;
  syncRecentContext();
}

void Core::clearRecentContext() {
  recent_.clearAll();
  pendingTurn_.clear();
}

void Core::forget() {
  clearRecentContext();
  forEachEngine([](Engine &e) { e.forget(); });
}

void Core::forget(Lang lang) {
  clearRecentContext();
  if (auto *e = engine(lang)) e->forget();
}

std::string Core::captureCommitReading(Engine *e) const {
  if (!canRecordRecent() || !e || !e->composing()) return {};
  if (lang_ == Lang::Chinese) {
    const Preedit p = e->preedit();
    // Skip reading when a locked prefix segment exists (partial pick: segments.size() > 1) so the remaining
    // segment's syllables are never paired with the full committed phrase.
    if (p.segments.size() != 1 || !p.segments[0].highlight) return {};
    const std::string &active = p.segments[0].text;
    bool allPinyinLike = !active.empty();
    for (unsigned char c : active) {
      if (!((c >= 'a' && c <= 'z') || c == ' ' || c == '\'')) {
        allPinyinLike = false;
        break;
      }
    }
    return allPinyinLike ? active : e->activeInput();
  }
  if (lang_ == Lang::Japanese) return e->input();
  return {};
}

void Core::collectEdit(Engine *e) {
  if (!e) return;
  const Edit ed = e->takeEdit();
  if (ed.deleteBefore > 0) {
    for (int i = 0; i < ed.deleteBefore && !pendingTurn_.empty(); ++i) {
      RecentContext::popLastUtf8Char(pendingTurn_);
    }
  }
  if (ed.recompose && ed.composeBefore > 0) {
    for (int i = 0; i < ed.composeBefore && !pendingTurn_.empty(); ++i) {
      RecentContext::popLastUtf8Char(pendingTurn_);
    }
  }
  if (ed.deleteBefore != 0 || ed.deleteAfter != 0 || ed.cursor != 0 || ed.recompose ||
      ed.composeBefore != 0 || ed.composeAfter != 0) {
    edit_ = ed;
  }
}

void Core::flushPendingTurn() {
  if (pendingTurn_.empty()) return;
  if (canRecordRecent()) recent_.recordTurn(scope_, pendingTurn_, clock_());
  pendingTurn_.clear();
}

void Core::observeCommit(const std::string &committed, const std::string &reading, bool recordSession) {
  if (committed.empty() || !canRecordRecent()) return;
  const auto now = clock_();
  if (recordSession) {
    if (lang_ == Lang::English) {
      size_t i = 0;
      while (i < committed.size()) {
        while (i < committed.size() && !isEnglishWordChar(static_cast<unsigned char>(committed[i]))) ++i;
        const size_t start = i;
        while (i < committed.size() && isEnglishWordChar(static_cast<unsigned char>(committed[i]))) ++i;
        std::string_view word(committed.data() + start, i - start);
        while (!word.empty() && word.front() == '\'') word.remove_prefix(1);
        while (!word.empty() && word.back() == '\'') word.remove_suffix(1);
        if (word.size() >= 2 && hasSessionWordChar(word)) {
          recent_.recordCommit(scope_, word, asciiLower(word), now, Lang::English);
        }
      }
    } else {
      std::string_view tok = committed;
      while (!tok.empty() && (tok.front() == ' ' || tok.front() == '\t' || tok.front() == '\r' || tok.front() == '\n'))
        tok.remove_prefix(1);
      while (!tok.empty() && (tok.back() == ' ' || tok.back() == '\t' || tok.back() == '\r' || tok.back() == '\n'))
        tok.remove_suffix(1);
      if (!tok.empty() && hasSessionWordChar(tok)) {
        recent_.recordCommit(scope_, tok, reading, now, lang_);
      }
    }
  }

  for (size_t i = 0; i < committed.size();) {
    if (committed[i] == '\n' || committed[i] == '\r') {
      flushPendingTurn();
      while (i < committed.size() && (committed[i] == '\n' || committed[i] == '\r')) ++i;
    } else {
      const size_t start = i;
      while (i < committed.size() && committed[i] != '\n' && committed[i] != '\r') ++i;
      pendingTurn_.append(committed, start, i - start);
      if (pendingTurn_.size() > RecentContext::kMaxTurnBytesPerScope) {
        pendingTurn_ = RecentContext::utf8Tail(pendingTurn_, RecentContext::kMaxTurnBytesPerScope);
      }
    }
  }
}

void Core::setSettings(Settings settings) {
  settings_ = std::move(settings);
  if (!settings_.learning) {
    clearRecentContext();
  }
  const std::string eff = effectiveScope();
  forEachEngine([&](Engine &e) {
    e.setRecentContext(&recent_, eff);
    e.applySettings(settings_, settings_.learning && fieldLearning_);
  });
  if (settings_.languages.empty()) settings_.languages.push_back(Lang::English);
  const auto &on = settings_.languages;
  const Lang home = on.front();
  if (!isOther(recentOther_)) recentOther_ = on.size() > 1 ? on[1] : home;
  if (!isOther(lastOther_)) lastOther_ = recentOther_;
  if (std::ranges::find(on, lang_) == on.end()) switchTo(home);
}

bool Core::isOther(Lang lang) const {
  const auto &on = settings_.languages;
  return lang != on.front() && std::ranges::find(on, lang) != on.end();
}

Engine *Core::engine(Lang lang) {
  auto &e = engines_[lang];
  if (!e) {
    e = factory_(lang);
    if (!e) return nullptr;
    e->applySettings(settings_, settings_.learning && fieldLearning_);
    e->setField(field_);
    e->setKeys(keys_, landscape_);
    e->setRecentContext(&recent_, effectiveScope());
    if (!layout_.keys.empty()) e->setLayout(layout_);
  }
  return e.get();
}

Engine *Core::running(Lang lang) {
  auto it = engines_.find(lang);
  return it == engines_.end() ? nullptr : it->second.get();
}

void Core::forEachEngine(const std::function<void(Engine &)> &fn) {
  for (auto &[lang, e] : engines_)
    if (e) fn(*e);
}

void Core::switchTo(Lang lang) {
  if (lang == lang_) return;
  shiftDown_ = 0;
  capsDown_ = false;
  // The PCs type in what focus moving away does (#301): pinyin as its letters, Japanese as converted.
  if (settings_.commitOnSwitch) {
    const std::string unf = unfinished();
    commit_ += unf;
    observeCommit(unf, {}, /*recordSession=*/false);
  }
  if (auto *e = running(lang_)) e->clear();
  endLatin(lang_);
  lang_ = lang;
  if (lang != settings_.languages.front()) lastOther_ = recentOther_ = lang, ownOther_ = true;
  notice_ = true;
  warned_ = false;  // the new language says its own state
}

void Core::focusApp(const std::string &app, bool preserveShift) {
  if (!preserveShift) {
    shiftDown_ = 0;
    capsDown_ = false;
  }
  swallow_.clear();
  if (app == app_) {
    focusedEntry_ = {lang_, ownOther_ ? std::optional(lastOther_) : std::nullopt};
    hasFocusedEntry_ = true;
    return;
  }
  if (!app_.empty()) apps_[app_] = {lang_, ownOther_ ? std::optional(lastOther_) : std::nullopt};
  flushPendingTurn();
  app_ = app;
  // Scope is strictly opt-in via setScope(id, named) so untrusted/sentinel IDs (e.g. "wayland-unknown")
  // never silently share a RecentContext bucket across unrelated apps.
  scope_.clear();
  syncRecentContext();
  const Lang home = settings_.languages.front();
  AppLanguages next{home, std::nullopt};
  if (auto it = apps_.find(app); it != apps_.end()) next = it->second;
  // Languages turned off or made home since the app was left.
  if (std::ranges::find(settings_.languages, next.lang) == settings_.languages.end()) next.lang = home;
  ownOther_ = next.lastOther && isOther(*next.lastOther);
  lastOther_ = ownOther_ ? *next.lastOther : recentOther_;
  // Switching apps always clears any leftover composition, live field context, and temporary Shift-English (#778),
  // even when both apps use the same language.
  if (auto *e = running(lang_)) e->clear();
  forEachEngine([](Engine &e) { e.setContext({}, {}, false); });
  edit_ = {};
  endLatin(lang_);  // as a switch ends it (#489): the engine is every app's
  if (next.lang != lang_) {
    lang_ = next.lang;
    warned_ = false;
  }
  focusedEntry_ = {lang_, ownOther_ ? std::optional(lastOther_) : std::nullopt};
  hasFocusedEntry_ = true;
}

void Core::rebindApp(const std::string &app) {
  if (app == app_) return;
  if (!app_.empty()) {
    apps_[app_] = hasFocusedEntry_
                      ? focusedEntry_
                      : AppLanguages{lang_, ownOther_ ? std::optional(lastOther_) : std::nullopt};
  }
  flushPendingTurn();
  app_ = app;
  scope_.clear();
  syncRecentContext();
  const Lang home = settings_.languages.front();
  if (lang_ == home) {
    if (auto it = apps_.find(app); it != apps_.end() && it->second.lastOther && isOther(*it->second.lastOther)) {
      ownOther_ = true;
      lastOther_ = *it->second.lastOther;
    } else {
      ownOther_ = false;
      lastOther_ = recentOther_;
    }
  } else if (isOther(lang_)) {
    ownOther_ = true;
    lastOther_ = lang_;
  }
  focusedEntry_ = {lang_, ownOther_ ? std::optional(lastOther_) : std::nullopt};
  hasFocusedEntry_ = true;
}

void Core::forgetApp(const std::string &app) {
  apps_.erase(app);
  recent_.clearScope(app);
  const bool matchesFocused = !app.empty() && app == app_;
  if (matchesFocused && !scope_.empty()) recent_.clearScope(scope_);
  if (app == scope_ || matchesFocused) {
    scope_.clear();
    pendingTurn_.clear();
    syncRecentContext();
  }
  if (app == app_) {
    app_.clear();
    hasFocusedEntry_ = false;
  }
}

void Core::endLatin(Lang lang) {
  if (lang == Lang::Chinese) latinBeforeCaps_ = false;
  if (auto *e = running(lang); e && e->latin()) e->setLatin(false);
}

void Core::cancelShift() {
  shiftDown_ = 0;
  capsDown_ = false;
}

void Core::setCapsLock(bool on) {
  const bool wasCaps = capsLock_;
  capsLock_ = on;
  capsDown_ = false;
  if (!wasCaps && on) {
    auto *zh = running(Lang::Chinese);
    latinBeforeCaps_ = (lang_ == Lang::Chinese && zh && zh->latin());
  } else if (wasCaps && !on) {
    // If OS Caps Lock turned off while unfocused, restore whatever Chinese mode (中文 or Shift-English abc)
    // was active before Caps Lock turned on.
    const bool restore = latinBeforeCaps_;
    latinBeforeCaps_ = false;
    if (auto *zh = running(Lang::Chinese); zh && zh->latin() != restore) zh->setLatin(restore);
  }
}

void Core::selectLanguage(Lang lang) { switchTo(lang); }

void Core::toggleLanguage() {
  const Lang home = settings_.languages.front();
  if (lang_ != home) switchTo(home);
  else if (lastOther_ != home) switchTo(lastOther_);
}

void Core::flush() {
  if (auto *e = running(lang_)) {
    const std::string preReading = captureCommitReading(e);
    e->flush();
    collectEdit(e);
    const std::string committed = e->takeCommit();
    commit_ += committed;
    observeCommit(committed, preReading, !e->composing());
  }
}

void Core::flushInput() {
  if (auto *e = running(lang_)) {
    e->flushInput();
    collectEdit(e);
    const std::string committed = e->takeCommit();
    commit_ += committed;
    observeCommit(committed, {}, /*recordSession=*/false);
  }
}

std::vector<Candidate> Core::candidates(int max) {
  auto *e = current();
  return e ? e->candidates(max) : std::vector<Candidate>{};
}

std::vector<Candidate> Core::candidateWindow(int offset, int maxCount, bool &hasMore) {
  hasMore = false;
  if (offset < 0 || maxCount <= 0) return {};
  auto *e = current();
  if (!e) return {};
  auto all = e->candidates(offset + maxCount + 1);
  if (static_cast<int>(all.size()) <= offset) return {};
  hasMore = static_cast<int>(all.size()) > offset + maxCount;
  const size_t end = std::min(all.size(), static_cast<size_t>(offset + maxCount));
  std::vector<Candidate> out;
  out.reserve(end - static_cast<size_t>(offset));
  for (size_t i = static_cast<size_t>(offset); i < end; ++i) {
    Candidate c = std::move(all[i]);
    // Match JapaneseEngine::page() bracketed description style in PC expanded view.
    if (lang_ == Lang::Japanese && !c.comment.empty() && c.comment.front() != '[') {
      c.comment = "[" + c.comment + "]";
    }
    out.push_back(std::move(c));
  }
  return out;
}

int Core::pageSize() {
  auto *e = current();
  const int ps = e ? e->pageSize() : settings_.pageSize;
  return ps > 0 ? ps : settings_.pageSize;
}

bool Core::settle() {
  auto *e = current();
  return e && e->settle();
}

int Core::highlighted() {
  auto *e = current();
  return e ? e->highlighted() : -1;
}

void Core::selectCandidate(int index) {
  if (auto *e = current()) {
    const std::string preReading = captureCommitReading(e);
    e->selectAt(index);
    // In PC Japanese single-segment Conversion, selectAt() updates the segment's selectedIndex without
    // committing; forwarding select(index % pageSize) matches clicking a candidate on the single-row page
    // (commits single-segment conversion, keeps multi-segment open, and is a no-op in touch mode).
    if (lang_ == Lang::Japanese && e->composing() && index >= 0) {
      const int ps = std::max(e->pageSize(), 1);
      e->select(index % ps);
    }
    collectEdit(e);
    const std::string committed = e->takeCommit();
    commit_ += committed;
    observeCommit(committed, preReading, !e->composing());
  }
}

void Core::highlightCandidate(int index) {
  if (index < 0) return;
  if (auto *e = current()) e->highlightAt(index);
}

void Core::setField(Field field, bool learning) {
  field_ = field;
  fieldLearning_ = learning;
  if (!canRecordRecent()) pendingTurn_.clear();
  const std::string eff = effectiveScope();
  forEachEngine([&](Engine &e) {
    // Push updated/revoked scope BEFORE setField()/applySettings() so engine transitions never schedule
    // LM work under a stale scope.
    e.setRecentContext(&recent_, eff);
    e.setField(field);
    e.applySettings(settings_, settings_.learning && learning);
  });
}

Edit Core::takeEdit() {
  if (auto *e = running(lang_)) collectEdit(e);
  return std::exchange(edit_, {});
}

void Core::moveCursor(int chars) {
  if (auto *e = current()) e->moveCursor(chars);
}

void Core::setKeys(Keys keys, bool landscape) {
  keys_ = keys;
  landscape_ = landscape;
  forEachEngine([&](Engine &e) { e.setKeys(keys, landscape); });
}

std::vector<std::string> Core::syllablePrefixes() {
  auto *e = current();
  return e ? e->syllablePrefixes() : std::vector<std::string>{};
}

bool Core::selectSyllablePrefix(int index) {
  auto *e = current();
  return e && e->selectSyllablePrefix(index);
}

void Core::setLayout(const Layout &layout) {
  layout_ = layout;
  forEachEngine([&](Engine &e) { e.setLayout(layout); });
}

void Core::setContext(const std::string &before, const std::string &after, bool selection) {
  if (before.empty() && !selection && !pendingTurn_.empty()) flushPendingTurn();
  if (auto *e = current()) {
    if (before.empty() || before.back() < '0' || before.back() > '9') e->resetDigitSeparator();
    e->setContext(before, after, selection);
    collectEdit(e);
  }
}

bool Core::undo() {
  auto *e = current();
  if (!e || !e->undo()) return false;
  collectEdit(e);
  commit_ += e->takeCommit();
  return true;
}

void Core::stop(Lang lang) { engines_.erase(lang); }

void Core::whenIdle(Chore chore, std::function<void()> work) { chores_[chore] = std::move(work); }

bool Core::runChores() {
  if (chores_.empty()) return false;
  bool busy = clock_() - lastKey_ < kIdle;
  // One at a time, each after the one before is done: a Rime deploy skips itself while Rime saves.
  forEachEngine([&](Engine &e) { busy = busy || e.composing() || e.busy(); });
  if (busy) return true;
  auto first = chores_.extract(chores_.begin());
  first.mapped()();
  return !chores_.empty();
}

bool Core::key(const Key &k) {
  Engine *e = current();
  lastKey_ = clock_();

  if (k.sym == ks::Caps_Lock) {
    if (k.release) {
      capsDown_ = false;
      return false;
    }
    shiftDown_ = 0;
    if (capsDown_) return false;  // ignore Caps Lock auto-repeat while held (#778)
    capsDown_ = true;
    if (k.mods & (mod::Ctrl | mod::Alt | mod::Super)) return false;
    const bool wasCaps = capsLock_;
    capsLock_ = !(k.mods & mod::Lock);  // the state before this press -> state after
    if (!wasCaps && capsLock_) {
      auto *zh = running(Lang::Chinese);
      latinBeforeCaps_ = (lang_ == Lang::Chinese && zh && zh->latin());
    }
    bool restoreLatin = false;
    if (wasCaps && !capsLock_) {
      restoreLatin = latinBeforeCaps_;
      latinBeforeCaps_ = false;
    }
    if (!e) return false;
    const bool wasLatin = e->latin();
    const bool taken = e->key(k);
    if (lang_ == Lang::Chinese) e->setLatin(capsLock_ ? true : restoreLatin);
    const std::string committed = e->takeCommit();
    commit_ += committed;
    observeCommit(committed, {}, /*recordSession=*/false);
    if (lang_ == Lang::Chinese && readiness() == Readiness::Ready && (capsLock_ != wasCaps || e->latin() != wasLatin))
      notice_ = true;
    return taken;
  }

  capsDown_ = false;
  if (!k.release) {
    const bool wasCaps = capsLock_;
    capsLock_ = (k.mods & mod::Lock) != 0;
    if (!wasCaps && capsLock_) {
      auto *zh = running(Lang::Chinese);
      latinBeforeCaps_ = (lang_ == Lang::Chinese && zh && zh->latin());
    } else if (wasCaps && !capsLock_) {
      // If OS Caps Lock was turned off externally (without delivering Caps_Lock), restore the Chinese
      // mode (中文 or Shift-English abc) that was active before Caps Lock turned on.
      const bool restore = latinBeforeCaps_;
      latinBeforeCaps_ = false;
      if (lang_ == Lang::Chinese && e) e->setLatin(restore);
    }
  }

  constexpr uint32_t kCancelShiftMods = mod::Ctrl | mod::Alt | mod::Super | mod::NoTap;
  if (k.release) {
    auto it = std::ranges::find(swallow_, k.sym);
    if (it == swallow_.end() && (k.sym == ks::F || k.sym == ks::f)) {
      it = std::ranges::find(swallow_, k.sym == ks::F ? ks::f : ks::F);
    }
    if (it != swallow_.end()) {
      swallow_.erase(it);
      return true;
    }
    if (isShift(k.sym)) {
      const uint32_t armed = std::exchange(shiftDown_, 0);
      if (armed == k.sym && e && !(k.mods & kCancelShiftMods) &&
          !(lang_ == Lang::Chinese && (capsLock_ || (k.mods & mod::Lock))) &&
          clock_() - shiftAt_ <= kShiftTap && e->shiftTapSwitches(k.sym)) {
        e->setLatin(!e->latin());
        const std::string committed = e->takeCommit();
        commit_ += committed;
        observeCommit(committed, {}, /*recordSession=*/false);
        notice_ = lang_ == Lang::Chinese;
        return true;
      }
      return false;
    }
  } else if (isShift(k.sym)) {
    if (k.mods & kCancelShiftMods) {
      shiftDown_ = 0;
    } else if (shiftDown_ == k.sym) {
      // Auto-repeat of the held Shift key: preserve shiftAt_ so holding past kShiftTap never fires (#778).
    } else if (shiftDown_ != 0) {
      shiftDown_ = 0;  // both Shift keys pressed together
    } else {
      shiftDown_ = k.sym;
      shiftAt_ = clock_();
    }
  } else {
    shiftDown_ = 0;
  }

  auto take = [&] {
    if (std::ranges::find(swallow_, k.sym) == swallow_.end()) swallow_.push_back(k.sym);
    return true;
  };
  const uint32_t chord = k.mods & (mod::Shift | mod::Ctrl | mod::Alt | mod::Super);
  if (!k.release) {
    if (k.sym == ks::space && (k.mods & mod::Super)) {
      if (k.repeat) return true;
      toggleLanguage();
      return take();
    }
    // 简/繁 at any time, also in Chinese's English mode (#36).
    if (lang_ == Lang::Chinese && e && (k.sym == ks::F || k.sym == ks::f) && chord == (mod::Ctrl | mod::Shift)) {
      if (k.repeat) return true;
      setAlternate(!e->alternate());
      return take();
    }
    // あ ⇄ ア before typing; English letters stay English (Decisions #2, menu hotkeys).
    if (lang_ == Lang::Japanese && e && k.sym == ks::grave && chord == mod::Alt && !e->latin() && !e->composing()) {
      if (k.repeat) return true;
      setAlternate(!e->alternate());
      return take();
    }
  }
  if (!e || isModifier(k.sym)) return false;
  // A typed key while the language isn't ready goes to the app as typed; the popup says why, once (#275).
  if (!k.release && !(k.mods & (mod::Ctrl | mod::Alt | mod::Super))) {
    const Readiness r = readiness();
    if (r == Readiness::Ready) {
      warned_ = false;
    } else if (!std::exchange(warned_, true)) {
      notReady_ = r;
      notice_ = true;
    }
  }
  const bool wasLatin = e->latin();
  const bool wasComposing = e->composing();
  const std::string preReading = captureCommitReading(e);
  const bool taken = e->key(k);
  collectEdit(e);
  const std::string committed = e->takeCommit();
  commit_ += committed;
  observeCommit(committed, preReading, !e->composing());
  if (!k.release && !taken && !isModifier(k.sym)) {
    const bool plain = !(k.mods & (mod::Ctrl | mod::Alt | mod::Super));
    if (plain && (k.sym == ks::Return || k.sym == ks::KP_Enter)) {
      // Flush turn on unconsumed Enter even if the key just committed a composing word (e.g. English Enter).
      flushPendingTurn();
    } else if (!wasComposing) {
      if (plain && k.sym == ks::BackSpace) {
        RecentContext::popLastUtf8Char(pendingTurn_);
      } else if (plain && k.sym >= 0x20 && k.sym < 0x7f) {
        if (canRecordRecent()) {
          pendingTurn_.push_back(static_cast<char>(k.sym));
          if (pendingTurn_.size() > RecentContext::kMaxTurnBytesPerScope) {
            pendingTurn_ = RecentContext::utf8Tail(pendingTurn_, RecentContext::kMaxTurnBytesPerScope);
          }
        }
      } else {
        pendingTurn_.clear();
      }
    }
  }
  if (e->latin() != wasLatin && lang_ == Lang::Chinese) notice_ = true;  // Rime's Caps Lock switch
  return taken;
}

// Language/mode pill text shown briefly after a switch: the short label in compact mode, else the
// language name with submode in brackets. Only 中文's English mode has a short submode label ("abc"/"ABC").
std::string Core::takeNotice(bool compact) {
  if (!std::exchange(notice_, false)) return {};
  if (const Readiness r = std::exchange(notReady_, Readiness::Ready); r != Readiness::Ready)
    return notReadyNotice(lang_, r, ui_);
  Engine *e = current();
  std::string name = compact ? (lang_ == Lang::English ? "en" : lang_ == Lang::Japanese ? "あ" : "中文") : langName(lang_);
  const Words *subMode = nullptr;
  if (e && lang_ == Lang::Chinese && (e->latin() || capsLock_)) {
    if (compact) return capsLock_ ? "ABC" : "abc";
    subMode = &kZhLatin;
  } else if (e && lang_ == Lang::Japanese) {
    subMode = e->latin() ? &kJaLatin : e->alternate() ? &kKatakana : &kHiragana;
  }
  if (!subMode) return name;
  // Full-width brackets in 中文 and 日本語, as the Configurator writes 读音（平假名）.
  return ui_ == Lang::English ? name + " (" + subMode->en + ")" : name + "（" + subMode->in(ui_) + "）";
}

std::string Core::takeCommit() { return std::exchange(commit_, {}); }

Preedit Core::preedit() {
  auto *e = current();
  return e ? e->preedit() : Preedit{};
}

Page Core::page() {
  auto *e = current();
  return e ? e->page() : Page{};
}

std::string Core::aux() {
  auto *e = current();
  return e ? e->aux() : std::string{};
}

void Core::select(int indexOnPage) {
  if (auto *e = current()) {
    const std::string preReading = captureCommitReading(e);
    e->select(indexOnPage);
    collectEdit(e);
    const std::string committed = e->takeCommit();
    commit_ += committed;
    observeCommit(committed, preReading, !e->composing());
  }
}

void Core::changePage(bool next) {
  if (auto *e = current()) e->changePage(next);
}

void Core::focusOut() {
  const std::string unf = unfinished();
  commit_ += unf;
  observeCommit(unf, {}, /*recordSession=*/false);
  flushPendingTurn();
  clear();
}

std::string Core::unfinished() {
  auto *e = running(lang_);
  return e ? e->unfinished() : std::string{};
}

void Core::clear() {
  flushPendingTurn();
  shiftDown_ = 0;
  capsDown_ = false;
  swallow_.clear();
  if (auto *e = running(lang_)) e->clear();
}

bool Core::latin() {
  auto *e = current();
  return e && (e->latin() || (lang_ == Lang::Chinese && capsLock_));
}

bool Core::alternate() {
  auto *e = current();
  return e && e->alternate();
}

void Core::setAlternate(bool on) {
  if (auto *e = current()) {
    e->setAlternate(on);
    const std::string committed = e->takeCommit();
    commit_ += committed;
    observeCommit(committed, {}, /*recordSession=*/false);
  }
}

namespace {
Readiness readinessOf(Engine *e) {
  if (!e) return Readiness::Ready;
  if (e->busy()) return Readiness::Preparing;
  return e->available() ? Readiness::Ready : Readiness::Unavailable;
}
}  // namespace

Readiness Core::readiness() { return readinessOf(current()); }

std::string Core::icon() { return icon(lang_, current()); }

std::string Core::icon(Lang lang) { return icon(lang, running(lang)); }

std::string Core::icon(Lang lang, Engine *e) {
  if (const Readiness r = readinessOf(e); r != Readiness::Ready) return notReadyIcon(lang, r);
  switch (lang) {
    case Lang::Chinese:
      if (capsLock_) return "zh-caps";
      if (e && e->latin()) return "zh-a";
      return "zh";
    case Lang::Japanese:
      if (e && e->latin()) return capsLock_ ? "ja-caps" : "ja-a";
      return e && e->alternate() ? "kata" : "hira";
    default:
      return "en";
  }
}

std::vector<MenuItem> Core::menu() {
  std::vector<MenuItem> items;
  for (Lang l : settings_.languages) {
    items.push_back({MenuItem::Language, langName(l), l == Lang::Chinese ? "zh" : l == Lang::Japanese ? "hira" : "en",
                     l == lang_, l});
  }
  items.push_back({});
  // The language's one switch with its key (#117).
  std::string label;
  if (lang_ == Lang::Chinese) label = alternate() ? "繁 → 简\tCtrl+Shift+F" : "简 → 繁\tCtrl+Shift+F";
  if (lang_ == Lang::Japanese) label = alternate() ? "ア → あ\tAlt+`" : "あ → ア\tAlt+`";
  if (!label.empty()) {
    items.push_back({MenuItem::Switch, label});
    items.push_back({});
  }
  return items;
}

void Core::activate(const MenuItem &item) {
  if (item.kind == MenuItem::Language) selectLanguage(item.lang);
  else if (item.kind == MenuItem::Switch) setAlternate(!alternate());
}

}  // namespace sebtype
