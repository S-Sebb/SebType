// SebType core: Wubi 86 user learning store, My words integration, and CRDT sync merge. Apache-2.0, SebType.
#include "wubi_store.h"

#include "wubi_dict.h"

#include <algorithm>
#include <charconv>
#include <chrono>
#include <climits>
#include <cstdio>
#include <filesystem>
#include <fstream>
#include <sstream>
#include <unordered_set>

#ifdef _WIN32
#define NOMINMAX
#include <io.h>
#include <windows.h>
#else
#include <fcntl.h>
#include <sys/file.h>
#include <unistd.h>
#endif

namespace sebtype::wubi {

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
    fs::create_directories(dir, ec);
    const fs::path lockPath = dir / "wb86_learned.lock";
#ifdef _WIN32
    handle_ = CreateFileW(lockPath.c_str(), GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, nullptr,
                          OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL, nullptr);
    if (handle_ != INVALID_HANDLE_VALUE) {
      OVERLAPPED ov{};
      if (LockFileEx(handle_, LOCKFILE_EXCLUSIVE_LOCK, 0, MAXDWORD, MAXDWORD, &ov)) {
        locked_ = true;
      }
    }
#else
    fd_ = ::open(lockPath.c_str(), O_CREAT | O_RDWR | O_CLOEXEC, 0600);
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

void mergeEntryInto(std::map<std::pair<std::string, std::string>, LearnedEntry> &dst, const LearnedEntry &e) {
  auto key = std::make_pair(e.code, e.text);
  auto it = dst.find(key);
  if (it == dst.end()) {
    dst.emplace(std::move(key), e);
    return;
  }
  auto &cur = it->second;
  if (e.lastTime > cur.lastTime) {
    cur = e;
  } else if (e.lastTime == cur.lastTime) {
    if (e.deleted && !cur.deleted) cur = e;
    else if (e.deleted == cur.deleted && e.commits > cur.commits) cur.commits = e.commits;
  }
}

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

bool wildcardMatches(std::string_view code, std::string_view pattern) {
  if (code.size() < pattern.size()) return false;
  for (size_t i = 0; i < pattern.size(); ++i) {
    if (pattern[i] != 'z' && code[i] != pattern[i]) return false;
  }
  return true;
}

void sortMatches(std::vector<UserMatch> &v) {
  std::sort(v.begin(), v.end(), [](const UserMatch &a, const UserMatch &b) {
    if (a.myWord != b.myWord) return a.myWord > b.myWord;
    if (a.myWord) return a.weight != b.weight ? a.weight > b.weight : a.text < b.text;
    if (a.learned != b.learned) return a.learned > b.learned;
    if (a.lastTime != b.lastTime) return a.lastTime > b.lastTime;
    if (a.commits != b.commits) return a.commits > b.commits;
    if (a.weight != b.weight) return a.weight > b.weight;
    return a.text < b.text;
  });
}

}  // namespace

int64_t WubiStore::nowSec() const {
  if (clock_) return clock_();
  return std::chrono::duration_cast<std::chrono::seconds>(std::chrono::system_clock::now().time_since_epoch()).count();
}

void WubiStore::init(const std::string &userDir, const WubiDict *dict, std::function<int64_t()> clock) {
  userDir_ = userDir;
  dict_ = dict;
  clock_ = std::move(clock);
  reload();
}

std::vector<LearnedEntry> WubiStore::parseLearnedTsv(std::string_view content) {
  std::vector<LearnedEntry> out;
  size_t pos = 0;
  while (pos < content.size()) {
    const size_t nl = content.find('\n', pos);
    if (nl == std::string_view::npos) break;  // ignore truncated trailing line without newline
    std::string_view line = content.substr(pos, nl - pos);
    pos = nl + 1;
    if (!line.empty() && line.back() == '\r') line.remove_suffix(1);
    if (line.empty() || line.front() == '#') continue;
    const size_t t1 = line.find('\t');
    const size_t t2 = t1 == std::string_view::npos ? t1 : line.find('\t', t1 + 1);
    const size_t t3 = t2 == std::string_view::npos ? t2 : line.find('\t', t2 + 1);
    const size_t t4 = t3 == std::string_view::npos ? t3 : line.find('\t', t3 + 1);
    if (t4 == std::string_view::npos) continue;
    std::string code = trim(line.substr(0, t1));
    std::string text = std::string(line.substr(t1 + 1, t2 - t1 - 1));
    int64_t commits = 0, lastTime = 0, del = 0;
    if (!isValidWubiCode(code) || text.empty()) continue;
    if (!parseInt64(line.substr(t2 + 1, t3 - t2 - 1), commits)) continue;
    if (!parseInt64(line.substr(t3 + 1, t4 - t3 - 1), lastTime)) continue;
    if (!parseInt64(line.substr(t4 + 1), del)) continue;
    out.push_back({std::move(code), std::move(text),
                   static_cast<int32_t>(std::clamp<int64_t>(commits, 0, INT32_MAX)), lastTime, del != 0});
  }
  return out;
}

std::string WubiStore::formatLearnedTsv(const std::vector<LearnedEntry> &entries) {
  std::vector<const LearnedEntry *> sorted;
  sorted.reserve(entries.size());
  for (const auto &e : entries) sorted.push_back(&e);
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

ForgottenState WubiStore::parseForgotten(std::string_view content) {
  ForgottenState f;
  bool first = true;
  size_t pos = 0;
  while (pos < content.size()) {
    const size_t nl = content.find('\n', pos);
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

std::string WubiStore::formatForgotten(const ForgottenState &state) {
  std::string out = std::to_string(state.here) + "\n";
  for (const auto &[dev, t] : state.devices) {
    out += dev + "\t" + std::to_string(t) + "\n";
  }
  return out;
}

void WubiStore::reload() {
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

  const fs::path dir = u8path(userDir_);
  ProfileLock lock(userDir_);

  // 1. Forgotten watermarks
  const std::string forgData = readFile(dir / "wb86_learned.forgotten");
  if (!forgData.empty()) forgotten_ = parseForgotten(forgData);

  // 2. Own wb86_learned.tsv + WAL replay
  for (const auto &e : parseLearnedTsv(readFile(dir / "wb86_learned.tsv"))) {
    mergeEntryInto(own_, e);
  }
  const std::string walData = readFile(dir / "wb86_learned.wal");
  const bool hadWal = !walData.empty();
  for (const auto &e : parseLearnedTsv(walData)) {
    mergeEntryInto(own_, e);
  }
  if (hadWal) saveLocked();

  // 3. Synced devices' wb86_learned.txt
  std::error_code ec;
  const fs::path syncRoot = dir / "sync";
  if (fs::is_directory(syncRoot, ec)) {
    for (fs::directory_iterator it(syncRoot, ec); !ec && it != fs::directory_iterator(); it.increment(ec)) {
      if (!it->is_directory(ec)) continue;
      const std::string dev = pathToUtf8(it->path().filename());
      if (dev.empty()) continue;
      const std::string wbTxt = readFile(it->path() / "wb86_learned.txt");
      if (!wbTxt.empty()) {
        auto parsed = parseLearnedTsv(wbTxt);
        auto &vec = synced_[dev];
        vec.insert(vec.end(), parsed.begin(), parsed.end());
      }
    }
  }

  // 4. My words (explicit Wubi + shared zh_my_words.tsv) & imported user words
  loadMyWords();
  loadSharedZhMyWords();
  loadUserWords();

  rebuildIndex();
}

void WubiStore::loadMyWords() {
  if (userDir_.empty()) return;
  const std::string content = readFile(u8path(userDir_) / "wb86_my_words.tsv");
  size_t pos = 0;
  while (pos < content.size()) {
    const size_t nl = content.find('\n', pos);
    std::string_view line(content.data() + pos, (nl == std::string_view::npos ? content.size() : nl) - pos);
    pos = nl == std::string_view::npos ? content.size() : nl + 1;
    if (!line.empty() && line.back() == '\r') line.remove_suffix(1);
    if (line.empty() || line.front() == '#') continue;
    const size_t t1 = line.find('\t');
    std::string word = trim(t1 == std::string_view::npos ? line : line.substr(0, t1));
    std::string code;
    int64_t weight = 1000;
    if (t1 != std::string_view::npos) {
      const size_t t2 = line.find('\t', t1 + 1);
      code = trim(line.substr(t1 + 1, (t2 == std::string_view::npos ? line.size() : t2) - t1 - 1));
      if (t2 != std::string_view::npos) {
        int64_t parsed = 0;
        if (parseInt64(trim(line.substr(t2 + 1)), parsed)) weight = parsed;
      }
    }
    if (word.empty()) continue;
    if (!isValidWubiCode(code)) {
      if (dict_) code = dict_->encodePhrase(word);
      if (!isValidWubiCode(code)) continue;
    }
    myWords_.push_back({std::move(code), std::move(word),
                        static_cast<int32_t>(std::clamp<int64_t>(weight, 0, INT32_MAX)), true});
  }
}

void WubiStore::loadSharedZhMyWords() {
  if (userDir_.empty()) return;
  const std::string content = readFile(u8path(userDir_) / "zh_my_words.tsv");
  size_t pos = 0;
  while (pos < content.size()) {
    const size_t nl = content.find('\n', pos);
    std::string_view line(content.data() + pos, (nl == std::string_view::npos ? content.size() : nl) - pos);
    pos = nl == std::string_view::npos ? content.size() : nl + 1;
    if (!line.empty() && line.back() == '\r') line.remove_suffix(1);
    if (line.empty() || line.front() == '#') continue;
    const size_t t1 = line.find('\t');
    if (t1 == std::string_view::npos) continue;
    const size_t t2 = line.find('\t', t1 + 1);
    std::string word = trim(line.substr(0, t1));
    std::string rawCode = trim(line.substr(t1 + 1, (t2 == std::string_view::npos ? line.size() : t2) - t1 - 1));
    if (word.empty()) continue;
    int64_t weight = 1000;
    if (t2 != std::string_view::npos) {
      int64_t parsed = 0;
      if (parseInt64(trim(line.substr(t2 + 1)), parsed)) weight = parsed;
    }
    // Derive the canonical Wubi 86 code for Han phrases so shared My words work seamlessly in Wubi mode.
    // Never interpret zh_my_words.tsv's Pinyin column as a Wubi code (explicit Wubi shortcuts belong in wb86_my_words.tsv).
    if (!dict_ || !isAllHan(word)) continue;
    std::string code = dict_->encodePhrase(word);
    if (!isValidWubiCode(code)) continue;
    myWords_.push_back({std::move(code), std::move(word),
                        static_cast<int32_t>(std::clamp<int64_t>(weight, 0, INT32_MAX)), true});
  }
}

void WubiStore::loadUserWords() {
  if (userDir_.empty()) return;
  const std::string content = readFile(u8path(userDir_) / "wb86_user_words.tsv");
  size_t pos = 0;
  if (content.starts_with("---")) {
    const size_t dots = content.find("\n...\n");
    if (dots != std::string::npos) pos = dots + 5;
  }
  while (pos < content.size()) {
    const size_t nl = content.find('\n', pos);
    std::string_view line(content.data() + pos, (nl == std::string_view::npos ? content.size() : nl) - pos);
    pos = nl == std::string_view::npos ? content.size() : nl + 1;
    if (!line.empty() && line.back() == '\r') line.remove_suffix(1);
    if (line.empty() || line.front() == '#') continue;
    const size_t t1 = line.find('\t');
    if (t1 == std::string_view::npos) continue;
    const size_t t2 = line.find('\t', t1 + 1);
    std::string word = trim(line.substr(0, t1));
    std::string code = trim(line.substr(t1 + 1, (t2 == std::string_view::npos ? line.size() : t2) - t1 - 1));
    if (word.empty()) continue;
    int64_t weight = 100;
    if (t2 != std::string_view::npos) {
      int64_t parsed = 0;
      if (parseInt64(trim(line.substr(t2 + 1)), parsed)) weight = parsed;
    }
    if (!isValidWubiCode(code)) {
      if (dict_) code = dict_->encodePhrase(word);
      if (!isValidWubiCode(code)) continue;
    }
    userWords_.push_back({std::move(code), std::move(word),
                          static_cast<int32_t>(std::clamp<int64_t>(weight, 0, INT32_MAX)), false});
  }
}

void WubiStore::rebuildIndex() {
  byCode_.clear();
  syncedByCode_.clear();
  customByCode_.clear();

  for (const auto &[dev, entries] : synced_) {
    for (const auto &e : entries) syncedByCode_[e.code].emplace_back(dev, e);
  }
  for (const auto &ce : myWords_) customByCode_[ce.code].push_back(ce);
  for (const auto &ce : userWords_) customByCode_[ce.code].push_back(ce);

  std::unordered_set<std::string> allCodes;
  allCodes.reserve(own_.size() + syncedByCode_.size() + customByCode_.size());
  for (const auto &[key, _] : own_) allCodes.insert(key.first);
  for (const auto &[code, _] : syncedByCode_) allCodes.insert(code);
  for (const auto &[code, _] : customByCode_) allCodes.insert(code);

  for (const auto &code : allCodes) updateCodeIndex(code);
}

void WubiStore::updateCodeIndex(const std::string &code) {
  const int64_t now = nowSec();
  const auto validTime = [&](int64_t t) { return t >= kEarliestTime && t <= now + kMaxFutureSkew; };

  struct SourceRec {
    int32_t commits = 0;
    int64_t lastTime = 0;
    bool deleted = false;
  };
  std::map<std::string, std::map<std::string, SourceRec>> merged;

  for (auto it = own_.lower_bound({code, ""}); it != own_.end() && it->first.first == code; ++it) {
    const auto &e = it->second;
    if (!validTime(e.lastTime) || e.lastTime <= forgotten_.here) continue;
    merged[e.text]["__own__"] = {e.commits, e.lastTime, e.deleted};
  }

  if (auto sit = syncedByCode_.find(code); sit != syncedByCode_.end()) {
    for (const auto &[dev, e] : sit->second) {
      if (!validTime(e.lastTime)) continue;
      if (auto fit = forgotten_.devices.find(dev); fit != forgotten_.devices.end() && e.lastTime <= fit->second)
        continue;
      auto &rec = merged[e.text][dev];
      if (e.lastTime >= rec.lastTime) rec = {e.commits, e.lastTime, e.deleted};
    }
  }

  std::vector<UserMatch> matches;
  for (const auto &[text, sources] : merged) {
    int64_t newestTime = 0;
    bool newestDeleted = false;
    int64_t sumCommits = 0;
    for (const auto &[dev, r] : sources) {
      if (r.lastTime > newestTime || (r.lastTime == newestTime && r.deleted)) {
        newestTime = r.lastTime;
        newestDeleted = r.deleted;
      }
      if (!r.deleted) sumCommits += r.commits;
    }
    if (newestDeleted || sumCommits <= 0) continue;
    matches.push_back({text, code, static_cast<int32_t>(std::min<int64_t>(sumCommits, INT32_MAX)), newestTime, 0, true,
                       false});
  }

  if (auto cit = customByCode_.find(code); cit != customByCode_.end()) {
    for (const auto &ce : cit->second) {
      auto it = std::ranges::find_if(matches, [&](const UserMatch &m) { return m.text == ce.text; });
      if (it != matches.end()) {
        if (ce.myWord) {
          it->myWord = true;
          it->learned = true;
          it->weight = std::max(it->weight, ce.weight);
        } else {
          it->weight = std::max(it->weight, ce.weight);
        }
      } else {
        matches.push_back({ce.text, code, 0, 0, ce.weight, ce.myWord, ce.myWord});
      }
    }
  }

  if (matches.empty()) {
    byCode_.erase(code);
  } else {
    sortMatches(matches);
    byCode_[code] = std::move(matches);
  }
}

void WubiStore::appendWal(const LearnedEntry &e) {
  if (userDir_.empty()) return;
  ProfileLock lock(userDir_);
  std::error_code ec;
  const fs::path dir = u8path(userDir_);
  fs::create_directories(dir, ec);
  const fs::path wal = dir / "wb86_learned.wal";
  std::ofstream out(wal, std::ios::binary | std::ios::app);
  if (!out) return;
  out << e.code << '\t' << e.text << '\t' << e.commits << '\t' << e.lastTime << '\t' << (e.deleted ? '1' : '0') << '\n';
  out.flush();
  ++walWrites_;
  if (walWrites_ >= kCompactThreshold) saveLocked();
}

void WubiStore::save() {
  if (userDir_.empty()) return;
  ProfileLock lock(userDir_);
  saveLocked();
}

void WubiStore::saveLocked() {
  if (userDir_.empty()) return;
  const fs::path dir = u8path(userDir_);

  // Merge any concurrent on-disk updates (.forgotten, .tsv, .wal) under the profile lock before compacting.
  const std::string forgData = readFile(dir / "wb86_learned.forgotten");
  if (!forgData.empty()) {
    const ForgottenState diskForg = parseForgotten(forgData);
    forgotten_.here = std::max(forgotten_.here, diskForg.here);
    for (const auto &[dev, t] : diskForg.devices) {
      forgotten_.devices[dev] = std::max(forgotten_.devices[dev], t);
    }
  }
  const size_t beforeSize = own_.size();
  bool mergedFromDisk = false;
  auto mergeDisk = [&](const std::vector<LearnedEntry> &entries) {
    for (const auto &e : entries) {
      if (e.lastTime <= forgotten_.here) continue;
      auto key = std::make_pair(e.code, e.text);
      auto it = own_.find(key);
      if (it == own_.end() || e.lastTime > it->second.lastTime ||
          (e.lastTime == it->second.lastTime && (e.deleted != it->second.deleted || e.commits > it->second.commits))) {
        mergeEntryInto(own_, e);
        mergedFromDisk = true;
      }
    }
  };
  mergeDisk(parseLearnedTsv(readFile(dir / "wb86_learned.tsv")));
  mergeDisk(parseLearnedTsv(readFile(dir / "wb86_learned.wal")));

  std::vector<LearnedEntry> live;
  std::vector<LearnedEntry> tombstones;
  live.reserve(own_.size());
  for (const auto &[k, e] : own_) {
    if (e.lastTime <= forgotten_.here) continue;
    if (e.deleted) tombstones.push_back(e);
    else live.push_back(e);
  }
  if (live.size() > kMaxLearned) {
    std::sort(live.begin(), live.end(), [](const LearnedEntry &a, const LearnedEntry &b) {
      return a.lastTime != b.lastTime ? a.lastTime > b.lastTime : a.commits > b.commits;
    });
    live.resize(kMaxLearned);
    own_.clear();
    for (const auto &e : live) own_[{e.code, e.text}] = e;
    for (const auto &e : tombstones) own_[{e.code, e.text}] = e;
  }
  std::vector<LearnedEntry> all;
  all.reserve(live.size() + tombstones.size());
  all.insert(all.end(), live.begin(), live.end());
  all.insert(all.end(), tombstones.begin(), tombstones.end());

  if (atomicWriteFile(dir / "wb86_learned.tsv", formatLearnedTsv(all))) {
    std::error_code ec;
    fs::remove(dir / "wb86_learned.wal", ec);
    walWrites_ = 0;
  }
  if (mergedFromDisk || own_.size() != beforeSize) {
    rebuildIndex();
  }
}

void WubiStore::learn(std::string_view rawCode, std::string_view simplifiedText, bool learning) {
  if (!learning || simplifiedText.empty() || hasControlChar(rawCode) || hasControlChar(simplifiedText)) return;
  std::string code(rawCode);
  if (!isValidWubiCode(code)) {
    if (!dict_) return;
    code = dict_->encodePhrase(simplifiedText);
    if (!isValidWubiCode(code)) return;
  }

  const int64_t now = nowSec();
  int64_t stamp = now;
  for (auto it = own_.lower_bound({code, ""}); it != own_.end() && it->first.first == code; ++it) {
    if (!it->second.deleted && it->second.lastTime >= stamp) stamp = it->second.lastTime + 1;
  }
  if (forgotten_.here > 0 && stamp <= forgotten_.here) stamp = forgotten_.here + 1;
  stamp = std::min(stamp, now + kMaxFutureSkew);

  auto key = std::make_pair(code, std::string(simplifiedText));
  auto &entry = own_[key];
  if (entry.code.empty()) {
    entry.code = code;
    entry.text = std::string(simplifiedText);
    entry.commits = 1;
    entry.lastTime = stamp;
    entry.deleted = false;
  } else {
    if (entry.deleted) {
      entry.commits = 1;
      stamp = std::min(std::max(stamp, entry.lastTime + 1), now + kMaxFutureSkew);
    } else if (entry.commits < INT32_MAX) {
      ++entry.commits;
    }
    entry.lastTime = std::max(stamp, entry.lastTime);
    entry.deleted = false;
  }
  appendWal(entry);
  updateCodeIndex(code);
}

bool WubiStore::removeLearned(std::string_view code, std::string_view simplifiedText) {
  if (!isValidWubiCode(code) || simplifiedText.empty()) return false;
  std::string codeStr(code);
  const auto matches = lookupExact(codeStr);
  const bool found = std::ranges::any_of(
      matches, [&](const UserMatch &m) { return m.text == simplifiedText && m.learned && !m.myWord; });
  if (!found) return false;

  const int64_t now = nowSec();
  int64_t maxAcceptedTime = 0;
  if (auto sit = syncedByCode_.find(codeStr); sit != syncedByCode_.end()) {
    for (const auto &[dev, se] : sit->second) {
      if (se.text != simplifiedText || se.deleted) continue;
      if (se.lastTime < kEarliestTime || se.lastTime > now + kMaxFutureSkew) continue;
      if (auto fit = forgotten_.devices.find(dev); fit != forgotten_.devices.end() && se.lastTime <= fit->second)
        continue;
      maxAcceptedTime = std::max(maxAcceptedTime, se.lastTime);
    }
  }
  auto key = std::make_pair(codeStr, std::string(simplifiedText));
  auto &entry = own_[key];
  entry.code = codeStr;
  entry.text = std::string(simplifiedText);
  entry.commits = 0;
  int64_t stamp = std::max({now, entry.lastTime + 1, maxAcceptedTime});
  if (forgotten_.here > 0 && stamp <= forgotten_.here) stamp = forgotten_.here + 1;
  entry.lastTime = std::min(stamp, now + kMaxFutureSkew);
  entry.deleted = true;
  appendWal(entry);
  updateCodeIndex(codeStr);
  return true;
}

void WubiStore::forget() {
  forgetError_.clear();
  ProfileLock lock(userDir_);
  const int64_t now = nowSec();
  int64_t maxOwnTime = now;
  for (const auto &[k, e] : own_) maxOwnTime = std::max(maxOwnTime, e.lastTime);

  if (!userDir_.empty()) {
    const fs::path dir = u8path(userDir_);
    const std::string forgData = readFile(dir / "wb86_learned.forgotten");
    if (!forgData.empty()) {
      const ForgottenState diskForg = parseForgotten(forgData);
      forgotten_.here = std::max(forgotten_.here, diskForg.here);
      for (const auto &[dev, t] : diskForg.devices) {
        forgotten_.devices[dev] = std::max(forgotten_.devices[dev], t);
      }
    }
    for (const auto &e : parseLearnedTsv(readFile(dir / "wb86_learned.tsv"))) {
      maxOwnTime = std::max(maxOwnTime, e.lastTime);
    }
    for (const auto &e : parseLearnedTsv(readFile(dir / "wb86_learned.wal"))) {
      maxOwnTime = std::max(maxOwnTime, e.lastTime);
    }
  }

  forgotten_.here = std::max({now, forgotten_.here + 1, maxOwnTime});
  for (const auto &[dev, entries] : synced_) {
    int64_t maxT = forgotten_.devices[dev];
    for (const auto &e : entries) maxT = std::max(maxT, e.lastTime);
    forgotten_.devices[dev] = maxT;
  }

  own_.clear();
  walWrites_ = 0;

  if (!userDir_.empty()) {
    const fs::path dir = u8path(userDir_);
    std::error_code ec;
    auto removeFile = [&](const fs::path &p) {
      if (fs::exists(p, ec)) {
        fs::remove(p, ec);
        if (ec && forgetError_.empty()) forgetError_ = "remove " + pathToUtf8(p) + ": " + ec.message();
      }
    };
    removeFile(dir / "wb86_learned.tsv");
    removeFile(dir / "wb86_learned.wal");
    if (!atomicWriteFile(dir / "wb86_learned.forgotten", formatForgotten(forgotten_)) && forgetError_.empty()) {
      forgetError_ = "write wb86_learned.forgotten failed";
    }
  }
  rebuildIndex();
}

std::vector<UserMatch> WubiStore::lookupExact(std::string_view code) const {
  auto it = byCode_.find(std::string(code));
  if (it == byCode_.end()) return {};
  return it->second;
}

std::vector<UserMatch> WubiStore::lookupPrefix(std::string_view prefix, size_t maxResults) const {
  std::vector<UserMatch> out;
  if (prefix.empty() || prefix.size() >= 4 || maxResults == 0) return out;
  for (const auto &[code, matches] : byCode_) {
    if (code.size() > prefix.size() && std::string_view(code).starts_with(prefix)) {
      out.insert(out.end(), matches.begin(), matches.end());
    }
  }
  sortMatches(out);
  if (out.size() > maxResults) out.resize(maxResults);
  return out;
}

std::vector<UserMatch> WubiStore::lookupWildcard(std::string_view pattern, size_t maxResults) const {
  std::vector<UserMatch> out;
  if (!isValidWubiPattern(pattern) || maxResults == 0) return out;
  for (const auto &[code, matches] : byCode_) {
    if (wildcardMatches(code, pattern)) {
      out.insert(out.end(), matches.begin(), matches.end());
    }
  }
  sortMatches(out);
  if (out.size() > maxResults) out.resize(maxResults);
  return out;
}

}  // namespace sebtype::wubi
