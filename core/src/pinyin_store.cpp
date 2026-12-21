// SebType core: Chinese user learning store, My words, imported word lists, and CRDT sync merge. Apache-2.0, SebType.
#include "pinyin_store.h"

#include "pinyin_dict.h"

#include <algorithm>
#include <charconv>
#include <chrono>
#include <climits>
#include <cstdio>
#include <filesystem>
#include <fstream>
#include <sstream>

#ifdef _WIN32
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <io.h>
#include <windows.h>
#else
#include <fcntl.h>
#include <sys/file.h>
#include <unistd.h>
#endif

namespace sebtype::pinyin {

namespace fs = std::filesystem;

namespace {

fs::path u8path(const std::string &s) {
  return fs::path(std::u8string(reinterpret_cast<const char8_t *>(s.data()), s.size()));
}

std::string pathToUtf8(const fs::path &p) {
  const std::u8string u = p.u8string();
  return std::string(reinterpret_cast<const char *>(u.data()), u.size());
}

std::string readFile(const fs::path &p) {
  std::ifstream in(p, std::ios::binary);
  if (!in) return {};
  std::ostringstream ss;
  ss << in.rdbuf();
  return ss.str();
}

bool atomicWriteFile(const fs::path &p, std::string_view data) {
  std::error_code ec;
  fs::create_directories(p.parent_path(), ec);
  fs::path tmp = p;
  tmp += ".tmp";
  {
#ifdef _WIN32
    FILE *fp = _wfopen(tmp.c_str(), L"wb");
#else
    FILE *fp = std::fopen(tmp.c_str(), "wb");
#endif
    if (!fp) return false;
    const bool ok = (data.empty() || std::fwrite(data.data(), 1, data.size(), fp) == data.size()) &&
                    std::fflush(fp) == 0;
    if (ok) {
#ifdef _WIN32
      _commit(_fileno(fp));
#else
      ::fsync(fileno(fp));
#endif
    }
    std::fclose(fp);
    if (!ok) {
      fs::remove(tmp, ec);
      return false;
    }
  }
  fs::rename(tmp, p, ec);
  if (ec) {
    fs::remove(tmp, ec);
    return false;
  }
  return true;
}

// Per-profile advisory file lock serializing WAL appends, compaction, reload, and forget across processes/instances.
class ProfileLock {
 public:
  explicit ProfileLock(const std::string &userDir) {
    if (userDir.empty()) return;
    std::error_code ec;
    const fs::path dir = u8path(userDir);
    const fs::path lockPath = dir / "zh_learned.lock";
#ifdef _WIN32
    handle_ = CreateFileW(lockPath.c_str(), GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, nullptr,
                          OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL, nullptr);
    if (handle_ == INVALID_HANDLE_VALUE) {
      fs::create_directories(dir, ec);
      handle_ = CreateFileW(lockPath.c_str(), GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, nullptr,
                            OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL, nullptr);
    }
    if (handle_ != INVALID_HANDLE_VALUE) {
      OVERLAPPED ov{};
      if (LockFileEx(handle_, LOCKFILE_EXCLUSIVE_LOCK, 0, MAXDWORD, MAXDWORD, &ov)) {
        locked_ = true;
      }
    }
#else
    fd_ = ::open(lockPath.c_str(), O_CREAT | O_RDWR | O_CLOEXEC, 0600);
    if (fd_ < 0) {
      fs::create_directories(dir, ec);
      fd_ = ::open(lockPath.c_str(), O_CREAT | O_RDWR | O_CLOEXEC, 0600);
    }
    if (fd_ >= 0 && ::flock(fd_, LOCK_EX) == 0) {
      locked_ = true;
    }
#endif
  }

  ~ProfileLock() {
#ifdef _WIN32
    if (handle_ != INVALID_HANDLE_VALUE) {
      if (locked_) {
        OVERLAPPED ov{};
        UnlockFileEx(handle_, 0, MAXDWORD, MAXDWORD, &ov);
      }
      CloseHandle(handle_);
    }
#else
    if (fd_ >= 0) {
      if (locked_) ::flock(fd_, LOCK_UN);
      ::close(fd_);
    }
#endif
  }

  ProfileLock(const ProfileLock &) = delete;
  ProfileLock &operator=(const ProfileLock &) = delete;

 private:
#ifdef _WIN32
  HANDLE handle_ = INVALID_HANDLE_VALUE;
#else
  int fd_ = -1;
#endif
  bool locked_ = false;
};

bool hasControlChar(std::string_view s) {
  for (char c : s) {
    if (c == '\t' || c == '\n' || c == '\r' || c == '\0') return true;
  }
  return false;
}

bool parseInt64(std::string_view s, int64_t &out) {
  if (s.empty()) return false;
  const auto [ptr, ec] = std::from_chars(s.data(), s.data() + s.size(), out);
  return ec == std::errc() && ptr == s.data() + s.size();
}

std::string trim(std::string_view s) {
  while (!s.empty() && (s.front() == ' ' || s.front() == '\t' || s.front() == '\r' || s.front() == '\n'))
    s.remove_prefix(1);
  while (!s.empty() && (s.back() == ' ' || s.back() == '\t' || s.back() == '\r' || s.back() == '\n'))
    s.remove_suffix(1);
  return std::string(s);
}

std::vector<std::string> splitSpaces(std::string_view s) {
  std::vector<std::string> out;
  size_t i = 0;
  while (i < s.size()) {
    while (i < s.size() && (s[i] == ' ' || s[i] == '\'')) ++i;
    size_t start = i;
    while (i < s.size() && s[i] != ' ' && s[i] != '\'') ++i;
    if (i > start) out.emplace_back(s.substr(start, i - start));
  }
  return out;
}

std::string stripSpaces(std::string_view s) {
  std::string out;
  out.reserve(s.size());
  for (char c : s) {
    if (c != ' ' && c != '\'') out.push_back(c);
  }
  return out;
}

uint32_t abbrKeyOfCode(std::string_view spaceCode) {
  const auto parts = splitSpaces(spaceCode);
  if (parts.size() < 2 || parts.size() > 4) return 0;
  uint8_t inits[4] = {};
  for (size_t i = 0; i < parts.size(); ++i) {
    inits[i] = initialIdOf(parts[i]);
    if (inits[i] == 0) return 0;
  }
  return packAbbrKey(inits, parts.size());
}

}  // namespace

int64_t UserStore::nowSec() const {
  if (clock_) return clock_();
  return std::chrono::duration_cast<std::chrono::seconds>(std::chrono::system_clock::now().time_since_epoch()).count();
}

void UserStore::init(const std::string &userDir, const PinyinDict *dict, std::function<int64_t()> clock) {
  userDir_ = userDir;
  dict_ = dict;
  clock_ = std::move(clock);
  reload();
}

std::vector<LearnedEntry> UserStore::parseLearnedTsv(std::string_view content) {
  std::vector<LearnedEntry> out;
  size_t pos = 0;
  while (pos < content.size()) {
    size_t nl = content.find('\n', pos);
    if (nl == std::string_view::npos) break;  // ignore truncated trailing line without newline
    std::string_view line = content.substr(pos, nl - pos);
    pos = nl + 1;
    if (!line.empty() && line.back() == '\r') line.remove_suffix(1);
    if (line.empty() || line.front() == '#') continue;
    // code \t text \t commits \t last_time \t deleted
    const size_t t1 = line.find('\t');
    const size_t t2 = t1 == std::string_view::npos ? t1 : line.find('\t', t1 + 1);
    const size_t t3 = t2 == std::string_view::npos ? t2 : line.find('\t', t2 + 1);
    const size_t t4 = t3 == std::string_view::npos ? t3 : line.find('\t', t3 + 1);
    if (t4 == std::string_view::npos) continue;
    std::string code = trim(line.substr(0, t1));
    std::string text = std::string(line.substr(t1 + 1, t2 - t1 - 1));
    int64_t commits = 0, lastTime = 0, del = 0;
    if (code.empty() || text.empty()) continue;
    if (!parseInt64(line.substr(t2 + 1, t3 - t2 - 1), commits)) continue;
    if (!parseInt64(line.substr(t3 + 1, t4 - t3 - 1), lastTime)) continue;
    if (!parseInt64(line.substr(t4 + 1), del)) continue;
    out.push_back({std::move(code), std::move(text),
                   static_cast<int32_t>(std::clamp<int64_t>(commits, 0, INT32_MAX)), lastTime, del != 0});
  }
  return out;
}

std::vector<LearnedEntry> UserStore::parseRimeUserdbTxt(std::string_view content) {
  std::vector<LearnedEntry> out;
  size_t pos = 0;
  while (pos < content.size()) {
    size_t nl = content.find('\n', pos);
    const std::string_view line = content.substr(pos, nl == std::string_view::npos ? content.size() - pos : nl - pos);
    pos = nl == std::string_view::npos ? content.size() : nl + 1;
    if (line.empty() || line.front() == '#' || line.front() == '\x01') continue;
    const size_t t1 = line.find('\t');
    const size_t t2 = t1 == std::string_view::npos ? t1 : line.find('\t', t1 + 1);
    if (t2 == std::string_view::npos) continue;
    std::string code = trim(line.substr(0, t1));
    std::string text = std::string(line.substr(t1 + 1, t2 - t1 - 1));
    if (code.empty() || text.empty()) continue;
    std::string_view meta = line.substr(t2 + 1);
    int64_t c = 0, t = 0;
    size_t mpos = 0;
    while (mpos < meta.size()) {
      while (mpos < meta.size() && (meta[mpos] == ' ' || meta[mpos] == '\r')) ++mpos;
      size_t end = meta.find(' ', mpos);
      if (end == std::string_view::npos) end = meta.size();
      std::string_view kv = meta.substr(mpos, end - mpos);
      if (!kv.empty() && kv.back() == '\r') kv.remove_suffix(1);
      if (kv.starts_with("c=")) parseInt64(kv.substr(2), c);
      else if (kv.starts_with("t=")) parseInt64(kv.substr(2), t);
      mpos = end;
    }
    // Rime userdb uses logical tick t; if t < kEarliestTime, map to kEarliestTime + t so it's accepted during transition
    int64_t normTime = t >= kEarliestTime ? t : (kEarliestTime + std::max<int64_t>(1, t));
    out.push_back({std::move(code), std::move(text),
                   static_cast<int32_t>(std::clamp<int64_t>(c, 0, INT32_MAX)), normTime, c <= 0});
  }
  return out;
}

std::string UserStore::formatLearnedTsv(const std::vector<LearnedEntry> &entries) {
  std::vector<const LearnedEntry *> sorted;
  sorted.reserve(entries.size());
  for (const auto &e : entries) sorted.push_back(&e);
  // Canonical sort by (code, text) so SHA-256 doesn't churn when unchanged
  std::sort(sorted.begin(), sorted.end(), [](const LearnedEntry *a, const LearnedEntry *b) {
    return a->code != b->code ? a->code < b->code : a->text < b->text;
  });
  std::string out(kHeader);
  out.reserve(kHeader.size() + sorted.size() * 48);
  for (const LearnedEntry *e : sorted) {
    out += e->code;
    out += '\t';
    out += e->text;
    out += '\t';
    out += std::to_string(e->commits);
    out += '\t';
    out += std::to_string(e->lastTime);
    out += '\t';
    out += (e->deleted ? '1' : '0');
    out += '\n';
  }
  return out;
}

ForgottenState UserStore::parseForgotten(std::string_view content) {
  ForgottenState f;
  bool first = true;
  size_t pos = 0;
  while (pos < content.size()) {
    size_t nl = content.find('\n', pos);
    std::string_view line = content.substr(pos, nl == std::string_view::npos ? content.size() - pos : nl - pos);
    pos = nl == std::string_view::npos ? content.size() : nl + 1;
    if (!line.empty() && line.back() == '\r') line.remove_suffix(1);
    if (first) {
      first = false;
      int64_t t = 0;
      if (parseInt64(line, t)) f.here = t;
    } else {
      const size_t tab = line.find('\t');
      int64_t t = 0;
      if (tab != std::string_view::npos && tab > 0 && parseInt64(line.substr(tab + 1), t)) {
        f.devices[std::string(line.substr(0, tab))] = t;
      }
    }
  }
  return f;
}

std::string UserStore::formatForgotten(const ForgottenState &state) {
  std::string out = std::to_string(state.here) + "\n";
  for (const auto &[dev, t] : state.devices) {
    out += dev;
    out += '\t';
    out += std::to_string(t);
    out += '\n';
  }
  return out;
}

std::string UserStore::resolveCanonicalCode(const PinyinDict *dict, std::string_view rawCode,
                                            std::string_view simplifiedText) {
  auto parts = splitSpaces(rawCode);
  if (parts.empty()) return {};
  if (!dict || !dict->valid()) {
    std::string joined;
    for (const auto &p : parts) joined += (joined.empty() ? "" : " ") + p;
    return joined;
  }
  const auto cps = utf8Codepoints(simplifiedText);
  // If code was provided without spaces (e.g. "nihao" for "你好"), try splitting via the characters' readings.
  if (parts.size() == 1 && cps.size() > 1) {
    const std::string &flat = parts[0];
    std::vector<std::string> split;
    auto dfs = [&](auto &self, size_t idx, size_t pos) -> bool {
      if (idx == cps.size()) return pos == flat.size();
      const auto rids = dict->charReadingIds(cps[idx]);
      for (uint16_t sid : rids) {
        std::string_view r = dict->syllableText(sid);
        if (!r.empty() && flat.compare(pos, r.size(), r) == 0) {
          split.emplace_back(r);
          if (self(self, idx + 1, pos + r.size())) return true;
          split.pop_back();
        }
      }
      return false;
    };
    if (dfs(dfs, 0, 0)) parts = std::move(split);
  }
  if (parts.size() != cps.size()) {
    // Keep canonicalized parts if count doesn't match (e.g., custom phrase)
    std::string joined;
    for (const auto &p : parts) {
      uint16_t sid = dict->findSyllable(p);
      std::string tok = sid ? std::string(dict->syllableText(sid)) : p;
      joined += (joined.empty() ? "" : " ") + tok;
    }
    return joined;
  }
  std::string out;
  for (size_t i = 0; i < parts.size(); ++i) {
    std::string tok = parts[i];
    uint16_t sid = dict->findSyllable(tok);
    const auto readings = dict->charReadingIds(cps[i]);
    const bool exactForChar = sid != 0 && std::ranges::find(readings, sid) != readings.end();
    if (sid != 0 && (exactForChar || tok.size() > 1 || readings.empty())) {
      // Whole syllable: normalize aliases (lue->lve etc.), preserving multi-letter typo codes like "ya" for 要
      tok = std::string(dict->syllableText(sid));
    } else if (!readings.empty()) {
      // Initial or partial prefix (e.g. "w" + 我 -> "wo", "m" + 没 -> "mei", "n" + 你 -> "ni")
      for (uint16_t rsid : readings) {
        std::string_view rtxt = dict->syllableText(rsid);
        if (rtxt.starts_with(tok)) {
          tok = std::string(rtxt);
          break;
        }
      }
    }
    out += (out.empty() ? "" : " ") + tok;
  }
  return out;
}

void UserStore::reload() {
  own_.clear();
  synced_.clear();
  forgotten_ = {};
  myWords_.clear();
  userWords_.clear();
  walWrites_ = 0;

  if (userDir_.empty()) {
    rebuildIndex();
    return;
  }
  ProfileLock lock(userDir_);
  const fs::path dir = u8path(userDir_);

  // 1. Forgotten watermarks
  forgotten_ = parseForgotten(readFile(dir / "zh_learned.forgotten"));

  // 2. Own zh_learned.tsv + zh_learned.wal (replay WAL strictly in chronological append order)
  for (const auto &e : parseLearnedTsv(readFile(dir / "zh_learned.tsv"))) {
    auto key = std::make_pair(e.code, e.text);
    auto it = own_.find(key);
    if (it == own_.end() || e.lastTime >= it->second.lastTime) own_[key] = e;
  }
  const std::string walData = readFile(dir / "zh_learned.wal");
  bool hadWal = !walData.empty();
  for (const auto &e : parseLearnedTsv(walData)) {
    own_[{e.code, e.text}] = e;
  }
  if (hadWal) saveLocked();  // compact WAL on load under the profile lock

  // 3. Other devices' sync/<other>/zh_learned.txt and legacy rime_ice.userdb.txt
  std::error_code ec;
  const fs::path syncRoot = dir / "sync";
  if (fs::is_directory(syncRoot, ec)) {
    for (fs::directory_iterator it(syncRoot, ec); !ec && it != fs::directory_iterator(); it.increment(ec)) {
      if (!it->is_directory(ec)) continue;
      const std::string dev = pathToUtf8(it->path().filename());
      if (dev.empty()) continue;
      auto &vec = synced_[dev];
      const std::string zhTxt = readFile(it->path() / "zh_learned.txt");
      if (!zhTxt.empty()) {
        auto parsed = parseLearnedTsv(zhTxt);
        vec.insert(vec.end(), parsed.begin(), parsed.end());
      }
      const std::string rimeTxt = readFile(it->path() / "rime_ice.userdb.txt");
      if (!rimeTxt.empty()) {
        auto parsed = parseRimeUserdbTxt(rimeTxt);
        vec.insert(vec.end(), parsed.begin(), parsed.end());
      }
    }
  }

  // 4. My words & imported word lists
  loadMyWords();
  loadUserWords();

  rebuildIndex();
}

void UserStore::loadMyWords() {
  if (userDir_.empty()) return;
  const std::string content = readFile(u8path(userDir_) / "zh_my_words.tsv");
  size_t pos = 0;
  while (pos < content.size()) {
    size_t nl = content.find('\n', pos);
    std::string_view line(content.data() + pos, (nl == std::string::npos ? content.size() : nl) - pos);
    pos = nl == std::string::npos ? content.size() : nl + 1;
    if (!line.empty() && line.back() == '\r') line.remove_suffix(1);
    if (line.empty() || line.front() == '#') continue;
    const size_t t1 = line.find('\t');
    if (t1 == std::string_view::npos) continue;
    const size_t t2 = line.find('\t', t1 + 1);
    std::string word = trim(line.substr(0, t1));
    std::string code = trim(line.substr(t1 + 1, (t2 == std::string_view::npos ? line.size() : t2) - t1 - 1));
    if (word.empty() || code.empty()) continue;
    int64_t weight = 1000;
    if (t2 != std::string_view::npos) {
      int64_t parsed = 0;
      if (parseInt64(trim(line.substr(t2 + 1)), parsed)) weight = parsed;
    }
    const std::string canonical = resolveCanonicalCode(dict_, code, word);
    myWords_.push_back({canonical.empty() ? code : canonical, stripSpaces(code), word, static_cast<int32_t>(weight),
                        true});
  }
}

void UserStore::loadUserWords() {
  if (userDir_.empty()) return;
  const std::string content = readFile(u8path(userDir_) / "zh_user_words.tsv");
  size_t pos = 0;
  // Skip optional YAML frontmatter ending with "..."
  if (content.starts_with("---")) {
    const size_t dots = content.find("\n...\n");
    if (dots != std::string::npos) pos = dots + 5;
  }
  while (pos < content.size()) {
    size_t nl = content.find('\n', pos);
    std::string_view line(content.data() + pos, (nl == std::string::npos ? content.size() : nl) - pos);
    pos = nl == std::string::npos ? content.size() : nl + 1;
    if (!line.empty() && line.back() == '\r') line.remove_suffix(1);
    if (line.empty() || line.front() == '#') continue;
    const size_t t1 = line.find('\t');
    if (t1 == std::string_view::npos) continue;
    const size_t t2 = line.find('\t', t1 + 1);
    std::string word = trim(line.substr(0, t1));
    std::string code = trim(line.substr(t1 + 1, (t2 == std::string_view::npos ? line.size() : t2) - t1 - 1));
    if (word.empty() || code.empty()) continue;
    int64_t weight = 100;
    if (t2 != std::string_view::npos) {
      int64_t parsed = 0;
      if (parseInt64(trim(line.substr(t2 + 1)), parsed)) weight = parsed;
    }
    const std::string canonical = resolveCanonicalCode(dict_, code, word);
    userWords_.push_back({canonical.empty() ? code : canonical, stripSpaces(code), word, static_cast<int32_t>(weight),
                          false});
  }
}

void UserStore::rebuildIndex() {
  byCode_.clear();
  codePrefixes_.clear();
  byAbbr_.clear();
  byCompact_.clear();
  byNineKeyCompact_.clear();
  syncedByCode_.clear();
  customByCode_.clear();

  for (const auto &[dev, entries] : synced_) {
    for (const auto &e : entries) syncedByCode_[e.code].emplace_back(dev, e);
  }
  for (const auto &ce : myWords_) {
    customByCode_[ce.code].push_back(ce);
    UserMatch m{ce.text, ce.code, 0, 0, ce.weight, true, true};
    byCompact_[ce.compact].push_back(m);
    if (const std::string nk = toNineKeyDigits(ce.compact); !nk.empty()) byNineKeyCompact_[nk].push_back(m);
  }
  for (const auto &ce : userWords_) {
    customByCode_[ce.code].push_back(ce);
    UserMatch m{ce.text, ce.code, 0, 0, ce.weight, false, false};
    byCompact_[ce.compact].push_back(m);
    if (const std::string nk = toNineKeyDigits(ce.compact); !nk.empty()) byNineKeyCompact_[nk].push_back(m);
  }

  std::unordered_set<std::string> allCodes;
  allCodes.reserve(own_.size() + syncedByCode_.size() + customByCode_.size());
  for (const auto &[key, _] : own_) allCodes.insert(key.first);
  for (const auto &[code, _] : syncedByCode_) allCodes.insert(code);
  for (const auto &[code, _] : customByCode_) allCodes.insert(code);

  for (const auto &code : allCodes) updateCodeIndex(code);

  auto sortMatches = [](std::vector<UserMatch> &v) {
    std::sort(v.begin(), v.end(), [](const UserMatch &a, const UserMatch &b) {
      if (a.myWord != b.myWord) return a.myWord > b.myWord;
      if (a.myWord) return a.weight != b.weight ? a.weight > b.weight : a.text < b.text;
      if (a.learned != b.learned) return a.learned > b.learned;
      if (a.lastTime != b.lastTime) return a.lastTime > b.lastTime;
      if (a.commits != b.commits) return a.commits > b.commits;
      return a.text < b.text;
    });
  };
  for (auto &[k, v] : byCompact_) sortMatches(v);
  for (auto &[k, v] : byNineKeyCompact_) sortMatches(v);
}

void UserStore::updateCodeIndex(const std::string &code) {
  const int64_t now = nowSec();
  const auto validTime = [&](int64_t t) { return t >= kEarliestTime && t <= now + kMaxFutureSkew; };

  struct SourceRec {
    int32_t commits = 0;
    int64_t lastTime = 0;
    bool deleted = false;
  };
  std::map<std::string, std::map<std::string, SourceRec>> merged;  // text -> (dev -> SourceRec)

  // Own entries matching `code` via O(log N) lower_bound on ordered map
  for (auto it = own_.lower_bound({code, ""}); it != own_.end() && it->first.first == code; ++it) {
    const auto &e = it->second;
    if (!validTime(e.lastTime) || e.lastTime <= forgotten_.here) continue;
    merged[e.text][""] = {e.commits, e.lastTime, e.deleted};
  }
  if (auto sit = syncedByCode_.find(code); sit != syncedByCode_.end()) {
    for (const auto &[dev, e] : sit->second) {
      const auto fit = forgotten_.devices.find(dev);
      const int64_t wm = std::max(forgotten_.here, fit == forgotten_.devices.end() ? int64_t{0} : fit->second);
      if (!validTime(e.lastTime) || e.lastTime <= wm) continue;
      auto &rec = merged[e.text][dev];
      if (e.lastTime >= rec.lastTime) rec = {e.commits, e.lastTime, e.deleted};
    }
  }

  std::vector<UserMatch> matches;
  for (const auto &[text, sources] : merged) {
    int64_t maxDel = 0, maxAlive = 0;
    for (const auto &[dev, r] : sources) {
      if (r.deleted) maxDel = std::max(maxDel, r.lastTime);
      else if (r.commits > 0) maxAlive = std::max(maxAlive, r.lastTime);
    }
    if (maxDel > 0 && maxDel >= maxAlive) continue;
    if (maxAlive == 0) continue;
    int64_t totalCommits = 0;
    for (const auto &[dev, r] : sources) {
      if (!r.deleted && r.commits > 0 && r.lastTime > maxDel) totalCommits += r.commits;
    }
    if (totalCommits <= 0) continue;
    matches.push_back({text, code, static_cast<int32_t>(std::min<int64_t>(totalCommits, 1000000)), maxAlive, 0, true,
                       false});
  }
  if (auto cit = customByCode_.find(code); cit != customByCode_.end()) {
    for (const auto &ce : cit->second) {
      matches.push_back({ce.text, ce.code, 0, 0, ce.weight, ce.myWord, ce.myWord});
    }
  }

  auto sortMatches = [](std::vector<UserMatch> &v) {
    std::sort(v.begin(), v.end(), [](const UserMatch &a, const UserMatch &b) {
      if (a.myWord != b.myWord) return a.myWord > b.myWord;
      if (a.myWord) return a.weight != b.weight ? a.weight > b.weight : a.text < b.text;
      if (a.learned != b.learned) return a.learned > b.learned;
      if (a.lastTime != b.lastTime) return a.lastTime > b.lastTime;
      if (a.commits != b.commits) return a.commits > b.commits;
      return a.text < b.text;
    });
  };
  sortMatches(matches);

  if (matches.empty()) {
    byCode_.erase(code);
  } else {
    byCode_[code] = matches;
    for (size_t pos = 0; pos < code.size();) {
      size_t sp = code.find(' ', pos);
      if (sp == std::string::npos) {
        codePrefixes_.insert(code);
        break;
      }
      codePrefixes_.insert(code.substr(0, sp));
      pos = sp + 1;
    }
  }

  if (uint32_t ak = abbrKeyOfCode(code)) {
    auto &av = byAbbr_[ak];
    std::erase_if(av, [&](const UserMatch &m) { return m.code == code; });
    av.insert(av.end(), matches.begin(), matches.end());
    if (av.empty()) byAbbr_.erase(ak);
    else sortMatches(av);
  }
}

void UserStore::appendWal(const LearnedEntry &e) {
  if (userDir_.empty()) return;
  ProfileLock lock(userDir_);
  const fs::path dir = u8path(userDir_);
  const fs::path walPath = dir / "zh_learned.wal";
  std::ofstream out(walPath, std::ios::binary | std::ios::app);
  if (!out) {
    std::error_code ec;
    fs::create_directories(dir, ec);
    out.open(walPath, std::ios::binary | std::ios::app);
    if (!out) return;
  }
  out << e.code << '\t' << e.text << '\t' << e.commits << '\t' << e.lastTime << '\t' << (e.deleted ? '1' : '0') << '\n';
  out.flush();
  ++walWrites_;
#ifndef __ANDROID__
  if (walWrites_ >= kCompactThreshold) saveLocked();
#endif
  // On Android, defer full TSV compaction + fsync() to explicit save() (keyboard hide / idle / sync)
  // so typing commits never stall on flash fsync(). Reload replays any uncompacted WAL on startup.
}

void UserStore::save() {
  if (userDir_.empty()) return;
  ProfileLock lock(userDir_);
  saveLocked();
}

void UserStore::saveLocked() {
  if (userDir_.empty()) return;
  // Prune to kMaxLearned most recent entries (preferring to keep tombstones over oldest regular entries)
  if (own_.size() > kMaxLearned) {
    std::vector<std::tuple<bool, int64_t, std::pair<std::string, std::string>>> order;
    order.reserve(own_.size());
    for (const auto &[k, e] : own_) order.emplace_back(e.deleted, e.lastTime, k);
    std::sort(order.begin(), order.end());
    const size_t drop = own_.size() - kMaxLearned;
    for (size_t i = 0; i < drop; ++i) own_.erase(std::get<2>(order[i]));
  }
  std::vector<LearnedEntry> list;
  list.reserve(own_.size());
  for (const auto &[k, e] : own_) list.push_back(e);
  const fs::path dir = u8path(userDir_);
  if (atomicWriteFile(dir / "zh_learned.tsv", formatLearnedTsv(list))) {
    std::error_code ec;
    fs::remove(dir / "zh_learned.wal", ec);
    walWrites_ = 0;
  }
}

void UserStore::learn(std::string_view rawCode, std::string_view simplifiedText, bool learning) {
  if (!learning || rawCode.empty() || simplifiedText.empty()) return;
  if (hasControlChar(rawCode) || hasControlChar(simplifiedText)) return;
  const std::string code = resolveCanonicalCode(dict_, rawCode, simplifiedText);
  if (code.empty() || hasControlChar(code)) return;
  const int64_t now = nowSec();
  auto key = std::make_pair(code, std::string(simplifiedText));
  auto &e = own_[key];
  const bool wasDeleted = e.deleted;
  e.code = code;
  e.text = std::string(simplifiedText);
  if (wasDeleted) e.commits = 0;
  if (e.commits < INT32_MAX) e.commits += 1;
  int64_t stamp = std::max(now, wasDeleted ? e.lastTime + 1 : e.lastTime);
  if (forgotten_.here > 0 && stamp <= forgotten_.here) stamp = forgotten_.here + 1;
  e.lastTime = stamp;
  e.deleted = false;
  appendWal(e);
  updateCodeIndex(code);
}

bool UserStore::removeLearned(std::string_view rawCode, std::string_view simplifiedText) {
  if (rawCode.empty() || simplifiedText.empty()) return false;
  if (hasControlChar(rawCode) || hasControlChar(simplifiedText)) return false;
  const std::string code = resolveCanonicalCode(dict_, rawCode, simplifiedText);
  const auto existing = lookupExact(code);
  bool found = false;
  for (const auto &m : existing) {
    if (m.text == simplifiedText && m.learned && !m.myWord) {
      found = true;
      break;
    }
  }
  if (!found) return false;
  const int64_t now = nowSec();
  auto key = std::make_pair(code, std::string(simplifiedText));
  auto &e = own_[key];
  e.code = code;
  e.text = std::string(simplifiedText);
  e.commits = 0;
  e.lastTime = std::max(now, e.lastTime);
  if (forgotten_.here > 0 && e.lastTime <= forgotten_.here) e.lastTime = forgotten_.here + 1;
  e.deleted = true;
  appendWal(e);
  updateCodeIndex(code);
  return true;
}

void UserStore::forget() {
  forgetError_.clear();
  ProfileLock lock(userDir_);
  const int64_t now = nowSec();
  // Merge any external watermarks on disk (e.g. written by Configurator from bridge/on-disk snapshots)
  // under the profile lock so a second forget() before reload() never clobbers future-timestamp watermarks.
  if (!userDir_.empty()) {
    const fs::path dir = u8path(userDir_);
    const std::string forgData = readFile(dir / "zh_learned.forgotten");
    if (!forgData.empty()) {
      const ForgottenState diskForg = parseForgotten(forgData);
      forgotten_.here = std::max(forgotten_.here, diskForg.here);
      for (const auto &[dev, t] : diskForg.devices) {
        forgotten_.devices[dev] = std::max(forgotten_.devices[dev], t);
      }
    }
  }
  forgotten_.here = std::max(forgotten_.here, now);
  // Record per-device latest timestamps (including timestamps ahead of our clock) so sync never resurrects old picks
  for (const auto &[dev, entries] : synced_) {
    int64_t latest = forgotten_.devices[dev];
    for (const auto &e : entries) latest = std::max(latest, e.lastTime);
    forgotten_.devices[dev] = latest;
  }
  own_.clear();
  walWrites_ = 0;

  if (!userDir_.empty()) {
    const fs::path dir = u8path(userDir_);
    std::error_code ec;
    fs::create_directories(dir, ec);
    if (!atomicWriteFile(dir / "zh_learned.forgotten", formatForgotten(forgotten_))) {
      forgetError_ = pathToUtf8(dir / "zh_learned.forgotten") + ": write failed";
    }
    for (const char *name : {"zh_learned.tsv", "zh_learned.wal"}) {
      fs::remove(dir / name, ec);
      if (ec && forgetError_.empty()) forgetError_ = pathToUtf8(dir / name) + ": " + ec.message();
    }
  }
  rebuildIndex();
}

std::vector<UserMatch> UserStore::lookupExact(const std::string &spaceCode) const {
  auto it = byCode_.find(spaceCode);
  return it == byCode_.end() ? std::vector<UserMatch>{} : it->second;
}

std::vector<UserMatch> UserStore::lookupAbbr(uint32_t abbrKey) const {
  if (abbrKey == 0) return {};
  auto it = byAbbr_.find(abbrKey);
  return it == byAbbr_.end() ? std::vector<UserMatch>{} : it->second;
}

std::vector<UserMatch> UserStore::lookupCustomCode(const std::string &compactCode) const {
  auto it = byCompact_.find(compactCode);
  return it == byCompact_.end() ? std::vector<UserMatch>{} : it->second;
}

std::vector<UserMatch> UserStore::lookupNineKeyCustomCode(const std::string &digits) const {
  auto it = byNineKeyCompact_.find(digits);
  return it == byNineKeyCompact_.end() ? std::vector<UserMatch>{} : it->second;
}

}  // namespace sebtype::pinyin
