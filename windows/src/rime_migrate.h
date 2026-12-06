// SebType on Windows: one-time migration of legacy Rime user data (%APPDATA%\Rime) into
// SebType's own PinyinStore folder (%APPDATA%\SebType\chinese). Pure C++20 STL, zero external
// dependencies (reads Rime text snapshots, custom_phrase.txt, and uncompressed LevelDB *.userdb).
// Apache-2.0, SebType.
#pragma once

#include <algorithm>
#include <charconv>
#include <chrono>
#include <climits>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <functional>
#include <map>
#include <set>
#include <sstream>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

#ifdef _WIN32
#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <io.h>
#include <windows.h>
#else
#include <unistd.h>
#endif

namespace sebtype::win::migrate {

struct Result {
  bool ran = false;
  bool ok = true;
  size_t learnedCount = 0;
  size_t myWordsCount = 0;
  size_t syncedDevicesCount = 0;
};

namespace detail {

namespace fs = std::filesystem;

constexpr std::string_view kLearnedHeader = "# SebType zh_learned 1\n";
constexpr std::string_view kMyWordsMarker = "# SebType: My words";
constexpr int64_t kEarliestTime = 1577836800;  // 2020-01-01 (matches core/src/pinyin_store.h)
constexpr int64_t kMaxTickOffset = 86400LL * 365 * 5;
constexpr uint64_t kLevelDbTableMagic = 0xdb4775248b80fb57ULL;
constexpr size_t kLevelDbFooterSize = 48;
constexpr size_t kLevelDbWalBlockSize = 32768;

inline fs::path u8ToPath(std::string_view s) {
  return fs::path(std::u8string(reinterpret_cast<const char8_t *>(s.data()), s.size()));
}

inline std::string pathToU8(const fs::path &p) {
  const std::u8string u = p.u8string();
  return std::string(reinterpret_cast<const char *>(u.data()), u.size());
}

inline bool readAll(const fs::path &p, std::string &out) {
  std::ifstream in(p, std::ios::binary);
  if (!in) return false;
  std::ostringstream ss;
  ss << in.rdbuf();
  out = ss.str();
  return true;
}

inline bool atomicWrite(const fs::path &dst, std::string_view data) {
  std::error_code ec;
  fs::create_directories(dst.parent_path(), ec);
  if (ec) return false;
  fs::path tmp = dst;
  tmp += ".tmp";
  {
#ifdef _WIN32
    FILE *fp = _wfopen(tmp.c_str(), L"wb");
#else
    FILE *fp = std::fopen(tmp.c_str(), "wb");
#endif
    if (!fp) return false;
    const bool ok =
        (data.empty() || std::fwrite(data.data(), 1, data.size(), fp) == data.size()) && std::fflush(fp) == 0;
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
#ifdef _WIN32
  if (!MoveFileExW(tmp.c_str(), dst.c_str(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)) {
    fs::remove(tmp, ec);
    return false;
  }
  return true;
#else
  fs::rename(tmp, dst, ec);
  if (ec) {
    fs::remove(tmp, ec);
    return false;
  }
  return true;
#endif
}

inline std::string trim(std::string_view s) {
  while (!s.empty() && (s.front() == ' ' || s.front() == '\t' || s.front() == '\r' || s.front() == '\n'))
    s.remove_prefix(1);
  while (!s.empty() && (s.back() == ' ' || s.back() == '\t' || s.back() == '\r' || s.back() == '\n'))
    s.remove_suffix(1);
  return std::string(s);
}

inline bool hasControl(std::string_view s) {
  for (char c : s) {
    if (c == '\t' || c == '\n' || c == '\r' || c == '\0') return true;
  }
  return false;
}

inline bool parseInt64(std::string_view s, int64_t &out) {
  if (s.empty()) return false;
  const auto [ptr, ec] = std::from_chars(s.data(), s.data() + s.size(), out);
  return ec == std::errc() && ptr == s.data() + s.size();
}

inline std::string stripBom(std::string_view s) {
  if (s.size() >= 3 && static_cast<unsigned char>(s[0]) == 0xEF && static_cast<unsigned char>(s[1]) == 0xBB &&
      static_cast<unsigned char>(s[2]) == 0xBF) {
    s.remove_prefix(3);
  }
  return std::string(s);
}

inline uint32_t readU32LE(const uint8_t *p) {
  uint32_t v = 0;
  std::memcpy(&v, p, sizeof(v));
  return v;
}

inline uint64_t readU64LE(const uint8_t *p) {
  uint64_t v = 0;
  std::memcpy(&v, p, sizeof(v));
  return v;
}

inline bool decodeVarint32(const uint8_t *&p, const uint8_t *end, uint32_t &out) {
  uint32_t result = 0;
  for (uint32_t shift = 0; shift <= 28 && p < end; shift += 7) {
    const uint8_t b = *p++;
    result |= static_cast<uint32_t>(b & 0x7Fu) << shift;
    if ((b & 0x80u) == 0) {
      out = result;
      return true;
    }
  }
  return false;
}

inline bool decodeVarint64(const uint8_t *&p, const uint8_t *end, uint64_t &out) {
  uint64_t result = 0;
  for (uint32_t shift = 0; shift <= 63 && p < end; shift += 7) {
    const uint8_t b = *p++;
    result |= static_cast<uint64_t>(b & 0x7Fu) << shift;
    if ((b & 0x80u) == 0) {
      out = result;
      return true;
    }
  }
  return false;
}

inline bool iequalsAscii(std::string_view a, std::string_view b) {
  if (a.size() != b.size()) return false;
  for (size_t i = 0; i < a.size(); ++i) {
    const unsigned char ca = static_cast<unsigned char>(a[i]);
    const unsigned char cb = static_cast<unsigned char>(b[i]);
    const char la = (ca >= 'A' && ca <= 'Z') ? static_cast<char>(ca + 32) : static_cast<char>(ca);
    const char lb = (cb >= 'A' && cb <= 'Z') ? static_cast<char>(cb + 32) : static_cast<char>(cb);
    if (la != lb) return false;
  }
  return true;
}

inline bool endsWithCase(std::string_view s, std::string_view suffix) {
  return s.size() >= suffix.size() && iequalsAscii(s.substr(s.size() - suffix.size()), suffix);
}

struct LearnedRow {
  std::string code;
  std::string text;
  int32_t commits = 0;
  int64_t lastTime = 0;
  bool deleted = false;
};

struct RimeRawEntry {
  int32_t commits = 0;
  int64_t tick = 0;
  bool deleted = false;
};

inline bool parseRimeValue(std::string_view meta, int32_t &commits, int64_t &tick, bool &deleted) {
  int64_t c = 0, t = 0;
  bool sawC = false;
  size_t pos = 0;
  while (pos < meta.size()) {
    while (pos < meta.size() && (meta[pos] == ' ' || meta[pos] == '\r' || meta[pos] == '\t')) ++pos;
    size_t end = meta.find(' ', pos);
    if (end == std::string_view::npos) end = meta.size();
    std::string_view kv = meta.substr(pos, end - pos);
    while (!kv.empty() && (kv.back() == '\r' || kv.back() == '\t')) kv.remove_suffix(1);
    if (kv.starts_with("c=") && parseInt64(kv.substr(2), c)) sawC = true;
    else if (kv.starts_with("t=")) parseInt64(kv.substr(2), t);
    pos = end;
  }
  if (!sawC) return false;
  deleted = (c <= 0);
  commits = deleted ? 0 : static_cast<int32_t>(std::clamp<int64_t>(c, 1, INT32_MAX));
  tick = t;
  return true;
}

inline void mergeRimeEntry(std::map<std::pair<std::string, std::string>, RimeRawEntry> &dst, std::string code,
                           std::string text, int32_t commits, int64_t tick, bool deleted) {
  if (code.empty() || text.empty() || hasControl(code) || hasControl(text)) return;
  auto key = std::make_pair(std::move(code), std::move(text));
  auto it = dst.find(key);
  if (it == dst.end()) {
    dst.emplace(std::move(key), RimeRawEntry{commits, tick, deleted});
  } else if (tick > it->second.tick) {
    it->second = RimeRawEntry{commits, tick, deleted};
  } else if (tick == it->second.tick) {
    if (deleted || it->second.deleted) {
      it->second = RimeRawEntry{0, tick, true};
    } else {
      it->second.commits = std::max(it->second.commits, commits);
    }
  }
}

inline void parseRimeSnapshotText(std::string_view content,
                                  std::map<std::pair<std::string, std::string>, RimeRawEntry> &out) {
  if (content.size() >= 3 && static_cast<unsigned char>(content[0]) == 0xEF &&
      static_cast<unsigned char>(content[1]) == 0xBB && static_cast<unsigned char>(content[2]) == 0xBF) {
    content.remove_prefix(3);
  }
  size_t pos = 0;
  while (pos < content.size()) {
    const size_t nl = content.find('\n', pos);
    std::string_view line = content.substr(pos, nl == std::string_view::npos ? content.size() - pos : nl - pos);
    pos = nl == std::string_view::npos ? content.size() : nl + 1;
    if (!line.empty() && line.back() == '\r') line.remove_suffix(1);
    if (line.empty() || line.front() == '#' || line.front() == '\x01') continue;
    const size_t t1 = line.find('\t');
    const size_t t2 = t1 == std::string_view::npos ? t1 : line.find('\t', t1 + 1);
    if (t2 == std::string_view::npos) continue;
    std::string code = trim(line.substr(0, t1));
    std::string text(line.substr(t1 + 1, t2 - t1 - 1));
    int32_t c = 0;
    int64_t t = 0;
    bool del = false;
    if (parseRimeValue(line.substr(t2 + 1), c, t, del)) {
      mergeRimeEntry(out, std::move(code), std::move(text), c, t, del);
    }
  }
}

inline bool isRimeSnapshotFile(const fs::path &p) {
  std::ifstream in(p, std::ios::binary);
  std::string line;
  if (!std::getline(in, line)) return false;
  line = stripBom(line);
  if (!line.empty() && line.back() == '\r') line.pop_back();
  return line == "# Rime user dictionary";
}

struct LevelRec {
  uint64_t seq = 0;
  bool deleted = false;
  std::string value;
};

inline void recordLevelOp(std::map<std::string, LevelRec> &recs, std::string key, uint64_t seq, bool deleted,
                          std::string value) {
  auto it = recs.find(key);
  if (it == recs.end() || seq >= it->second.seq) {
    recs[std::move(key)] = {seq, deleted, std::move(value)};
  }
}

inline void parseLevelBlock(const uint8_t *block, size_t blockSize,
                            const std::function<void(std::string_view key, std::string_view val)> &emit) {
  if (blockSize < 4) return;
  const uint32_t numRestarts = readU32LE(block + blockSize - 4);
  if (numRestarts == 0 || static_cast<size_t>(numRestarts) > (blockSize - 4) / 4) return;
  const size_t limit = blockSize - (static_cast<size_t>(numRestarts) + 1) * 4;
  const uint8_t *p = block;
  const uint8_t *end = block + limit;
  std::string key;
  while (p < end) {
    uint32_t shared = 0, nonShared = 0, valLen = 0;
    if (!decodeVarint32(p, end, shared) || !decodeVarint32(p, end, nonShared) || !decodeVarint32(p, end, valLen))
      return;
    if (shared > key.size() || static_cast<size_t>(nonShared) > static_cast<size_t>(end - p)) return;
    key.resize(shared);
    key.append(reinterpret_cast<const char *>(p), nonShared);
    p += nonShared;
    if (static_cast<size_t>(valLen) > static_cast<size_t>(end - p)) return;
    std::string_view val(reinterpret_cast<const char *>(p), valLen);
    p += valLen;
    emit(key, val);
  }
}

inline void readLevelSst(const fs::path &p, std::map<std::string, LevelRec> &recs) {
  std::string buf;
  if (!readAll(p, buf) || buf.size() < kLevelDbFooterSize) return;
  const uint8_t *base = reinterpret_cast<const uint8_t *>(buf.data());
  const size_t sz = buf.size();
  const uint8_t *footer = base + (sz - kLevelDbFooterSize);
  if (readU64LE(footer + 40) != kLevelDbTableMagic) return;

  const uint8_t *fp = footer;
  const uint8_t *fend = footer + 40;
  uint64_t metaOff = 0, metaSz = 0, idxOff = 0, idxSz = 0;
  if (!decodeVarint64(fp, fend, metaOff) || !decodeVarint64(fp, fend, metaSz) || !decodeVarint64(fp, fend, idxOff) ||
      !decodeVarint64(fp, fend, idxSz)) {
    return;
  }
  if (idxOff > sz || idxSz > sz - idxOff || sz - idxOff - idxSz < 5) return;
  // Byte after block is compression type: 0 = kNoCompression (Windows librime builds LevelDB without Snappy).
  if (base[idxOff + idxSz] != 0) return;

  std::vector<std::pair<uint64_t, uint64_t>> dataBlocks;
  parseLevelBlock(base + idxOff, static_cast<size_t>(idxSz), [&](std::string_view, std::string_view handle) {
    const uint8_t *hp = reinterpret_cast<const uint8_t *>(handle.data());
    const uint8_t *hend = hp + handle.size();
    uint64_t off = 0, len = 0;
    if (decodeVarint64(hp, hend, off) && decodeVarint64(hp, hend, len)) {
      dataBlocks.emplace_back(off, len);
    }
  });

  for (const auto &[off, len] : dataBlocks) {
    if (off > sz || len > sz - off || sz - off - len < 5) continue;
    if (base[off + len] != 0) continue;  // skip compressed blocks safely
    parseLevelBlock(base + off, static_cast<size_t>(len), [&](std::string_view ikey, std::string_view val) {
      if (ikey.size() < 8) return;
      const uint64_t tag = readU64LE(reinterpret_cast<const uint8_t *>(ikey.data() + ikey.size() - 8));
      const uint8_t type = static_cast<uint8_t>(tag & 0xFFu);
      const uint64_t seq = tag >> 8;
      if (type != 0 && type != 1) return;
      recordLevelOp(recs, std::string(ikey.substr(0, ikey.size() - 8)), seq, type == 0, std::string(val));
    });
  }
}

inline void parseWriteBatch(std::string_view batch, std::map<std::string, LevelRec> &recs) {
  if (batch.size() < 12) return;
  const uint8_t *p = reinterpret_cast<const uint8_t *>(batch.data());
  const uint8_t *end = p + batch.size();
  uint64_t seq = readU64LE(p);
  const uint32_t count = readU32LE(p + 8);
  p += 12;
  for (uint32_t i = 0; i < count && p < end; ++i) {
    const uint8_t tag = *p++;
    uint32_t klen = 0;
    if (!decodeVarint32(p, end, klen) || static_cast<size_t>(klen) > static_cast<size_t>(end - p)) return;
    std::string key(reinterpret_cast<const char *>(p), klen);
    p += klen;
    if (tag == 1) {
      uint32_t vlen = 0;
      if (!decodeVarint32(p, end, vlen) || static_cast<size_t>(vlen) > static_cast<size_t>(end - p)) return;
      std::string val(reinterpret_cast<const char *>(p), vlen);
      p += vlen;
      recordLevelOp(recs, std::move(key), seq + i, false, std::move(val));
    } else if (tag == 0) {
      recordLevelOp(recs, std::move(key), seq + i, true, {});
    } else {
      return;
    }
  }
}

inline void readLevelWal(const fs::path &p, std::map<std::string, LevelRec> &recs) {
  std::string buf;
  if (!readAll(p, buf)) return;
  const uint8_t *base = reinterpret_cast<const uint8_t *>(buf.data());
  const size_t sz = buf.size();
  std::string assembled;
  bool inFrag = false;
  for (size_t blockOff = 0; blockOff < sz; blockOff += kLevelDbWalBlockSize) {
    const size_t blockEnd = std::min(sz, blockOff + kLevelDbWalBlockSize);
    size_t pos = blockOff;
    while (pos + 7 <= blockEnd) {
      const uint16_t len = static_cast<uint16_t>(base[pos + 4]) | (static_cast<uint16_t>(base[pos + 5]) << 8);
      const uint8_t type = base[pos + 6];
      pos += 7;
      if (type == 0 && len == 0) break;  // zero-padded tail of block
      if (len > blockEnd - pos) break;
      const std::string_view frag(reinterpret_cast<const char *>(base + pos), len);
      pos += len;
      if (type == 1) {  // FULL
        inFrag = false;
        assembled.clear();
        parseWriteBatch(frag, recs);
      } else if (type == 2) {  // FIRST
        assembled.assign(frag);
        inFrag = true;
      } else if (type == 3) {  // MIDDLE
        if (inFrag) assembled.append(frag);
      } else if (type == 4) {  // LAST
        if (inFrag) {
          assembled.append(frag);
          parseWriteBatch(assembled, recs);
          assembled.clear();
          inFrag = false;
        }
      } else {
        inFrag = false;
        assembled.clear();
        break;
      }
    }
  }
}

inline void readLevelDbDir(const fs::path &dir, std::map<std::pair<std::string, std::string>, RimeRawEntry> &out) {
  std::map<std::string, LevelRec> recs;
  std::error_code ec;
  for (fs::directory_iterator it(dir, ec); !ec && it != fs::directory_iterator(); it.increment(ec)) {
    if (!it->is_regular_file(ec)) continue;
    const std::string name = pathToU8(it->path().filename());
    if (endsWithCase(name, ".ldb") || endsWithCase(name, ".sst")) {
      readLevelSst(it->path(), recs);
    } else if (endsWithCase(name, ".log")) {
      readLevelWal(it->path(), recs);
    }
  }
  for (const auto &[key, rec] : recs) {
    if (rec.deleted || key.empty() || key.front() == '\x01') continue;
    const size_t tab = key.find('\t');
    if (tab == std::string::npos) continue;
    std::string code = trim(std::string_view(key).substr(0, tab));
    std::string text = key.substr(tab + 1);
    int32_t c = 0;
    int64_t t = 0;
    bool del = false;
    if (parseRimeValue(rec.value, c, t, del)) {
      mergeRimeEntry(out, std::move(code), std::move(text), c, t, del);
    }
  }
}

struct InstallationInfo {
  std::string id;
  fs::path syncDir;
};

inline std::string unquoteYamlScalar(std::string_view raw) {
  std::string s = trim(raw);
  if (s.size() >= 2 && s.front() == '"' && s.back() == '"') {
    std::string out;
    out.reserve(s.size() - 2);
    for (size_t i = 1; i + 1 < s.size(); ++i) {
      if (s[i] == '\\' && i + 2 < s.size()) {
        ++i;
        switch (s[i]) {
          case '\\': out.push_back('\\'); break;
          case '"': out.push_back('"'); break;
          case 'n': out.push_back('\n'); break;
          case 't': out.push_back('\t'); break;
          default: out.push_back(s[i]); break;
        }
      } else {
        out.push_back(s[i]);
      }
    }
    return out;
  }
  if (s.size() >= 2 && s.front() == '\'' && s.back() == '\'') {
    std::string out;
    out.reserve(s.size() - 2);
    for (size_t i = 1; i + 1 < s.size(); ++i) {
      if (s[i] == '\'' && i + 2 < s.size() && s[i + 1] == '\'') {
        out.push_back('\'');
        ++i;
      } else {
        out.push_back(s[i]);
      }
    }
    return out;
  }
  // Unquoted: strip trailing inline comment (" #...")
  const size_t hash = s.find(" #");
  if (hash != std::string::npos) s = trim(std::string_view(s).substr(0, hash));
  return s;
}

inline InstallationInfo parseInstallationYaml(const fs::path &rimeDir) {
  InstallationInfo info;
  info.syncDir = rimeDir / "sync";
  std::string content;
  if (!readAll(rimeDir / "installation.yaml", content)) return info;
  content = stripBom(content);
  std::istringstream in(content);
  for (std::string line; std::getline(in, line);) {
    if (!line.empty() && line.back() == '\r') line.pop_back();
    if (line.empty() || line.front() == ' ' || line.front() == '\t' || line.front() == '#') continue;
    const size_t colon = line.find(':');
    if (colon == std::string::npos) continue;
    const std::string key = trim(std::string_view(line).substr(0, colon));
    const std::string val = unquoteYamlScalar(std::string_view(line).substr(colon + 1));
    if (key == "installation_id" && !val.empty()) {
      info.id = val;
    } else if (key == "sync_dir" && !val.empty()) {
      const fs::path p = u8ToPath(val);
      if (p.is_absolute()) info.syncDir = p;
    }
  }
  return info;
}

inline std::vector<LearnedRow> parseExistingLearnedTsv(std::string_view content) {
  std::vector<LearnedRow> out;
  size_t pos = 0;
  while (pos < content.size()) {
    const size_t nl = content.find('\n', pos);
    if (nl == std::string_view::npos) break;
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
    std::string text(line.substr(t1 + 1, t2 - t1 - 1));
    int64_t commits = 0, lastTime = 0, del = 0;
    if (code.empty() || text.empty()) continue;
    if (!parseInt64(line.substr(t2 + 1, t3 - t2 - 1), commits)) continue;
    if (!parseInt64(line.substr(t3 + 1, t4 - t3 - 1), lastTime)) continue;
    if (!parseInt64(line.substr(t4 + 1), del)) continue;
    out.push_back({std::move(code), std::move(text), static_cast<int32_t>(std::clamp<int64_t>(commits, 0, INT32_MAX)),
                   lastTime, del != 0});
  }
  return out;
}

inline std::string formatLearnedTsv(const std::map<std::pair<std::string, std::string>, LearnedRow> &rows) {
  std::string out(kLearnedHeader);
  out.reserve(kLearnedHeader.size() + rows.size() * 48);
  for (const auto &[k, r] : rows) {
    out += r.code;
    out += '\t';
    out += r.text;
    out += '\t';
    out += std::to_string(r.commits);
    out += '\t';
    out += std::to_string(r.lastTime);
    out += '\t';
    out += (r.deleted ? '1' : '0');
    out += '\n';
  }
  return out;
}

struct MyWordLine {
  std::string word;
  std::string code;
  std::string weight;  // optional
};

inline std::vector<MyWordLine> parseCustomPhrases(std::string_view raw) {
  std::vector<MyWordLine> out;
  const std::string text = stripBom(raw);
  std::vector<std::string> lines;
  {
    std::istringstream in(text);
    for (std::string l; std::getline(in, l);) {
      if (!l.empty() && l.back() == '\r') l.pop_back();
      lines.push_back(std::move(l));
    }
  }
  size_t startIdx = 0;
  bool foundMarker = false;
  bool looksStockRimeIce = false;
  for (size_t i = 0; i < lines.size(); ++i) {
    if (lines[i] == kMyWordsMarker) {
      foundMarker = true;
      startIdx = i + 1;
      break;
    }
    if (lines[i].find("rime-ice") != std::string::npos || lines[i].find("iDvel") != std::string::npos) {
      looksStockRimeIce = true;
    }
  }
  if (!foundMarker && looksStockRimeIce) return out;

  for (size_t i = startIdx; i < lines.size(); ++i) {
    const std::string_view l = lines[i];
    if (l.empty() || l.front() == '#') continue;
    const size_t t1 = l.find('\t');
    if (t1 == std::string_view::npos) continue;
    const size_t t2 = l.find('\t', t1 + 1);
    std::string word = trim(l.substr(0, t1));
    std::string code = trim(l.substr(t1 + 1, (t2 == std::string_view::npos ? l.size() : t2) - t1 - 1));
    if (word.empty() || code.empty() || hasControl(word) || hasControl(code)) continue;
    std::string weight;
    if (t2 != std::string_view::npos) {
      const std::string w = trim(l.substr(t2 + 1));
      int64_t parsed = 0;
      if (parseInt64(w, parsed)) weight = std::to_string(parsed);
    }
    out.push_back({std::move(word), std::move(code), std::move(weight)});
  }
  return out;
}

}  // namespace detail

// Migrates legacy Rime user data (rimeDir, e.g. %APPDATA%\Rime) into SebType's PinyinStore
// directory (destDir, e.g. %APPDATA%\SebType\chinese) once, recorded by destDir/zh_migrated.stamp.
inline Result migrateFromRime(const std::filesystem::path &rimeDir, const std::filesystem::path &destDir,
                              int64_t nowSec = 0) {
  using namespace detail;
  Result res;
  std::error_code ec;
  const fs::path stamp = destDir / "zh_migrated.stamp";
  if (fs::exists(stamp, ec)) return res;

  res.ran = true;
  fs::create_directories(destDir, ec);
  if (ec) {
    res.ok = false;
    return res;
  }

  if (!fs::is_directory(rimeDir, ec)) {
    res.ok = atomicWrite(stamp, "migrated=1\nsource=none\n");
    return res;
  }

  if (nowSec <= 0) {
    nowSec =
        std::chrono::duration_cast<std::chrono::seconds>(std::chrono::system_clock::now().time_since_epoch()).count();
  }

  bool allOk = true;

  // 1. Migrate My words (custom_phrase.txt -> zh_my_words.tsv)
  {
    std::string cpContent;
    if (readAll(rimeDir / "custom_phrase.txt", cpContent)) {
      const auto migrated = parseCustomPhrases(cpContent);
      if (!migrated.empty()) {
        std::string existing;
        const fs::path dstPath = destDir / "zh_my_words.tsv";
        readAll(dstPath, existing);
        std::set<std::pair<std::string, std::string>> seen;
        {
          std::istringstream in(stripBom(existing));
          for (std::string l; std::getline(in, l);) {
            if (!l.empty() && l.back() == '\r') l.pop_back();
            if (l.empty() || l.front() == '#') continue;
            const size_t t1 = l.find('\t');
            if (t1 == std::string::npos) continue;
            const size_t t2 = l.find('\t', t1 + 1);
            seen.emplace(trim(std::string_view(l).substr(0, t1)),
                         trim(std::string_view(l).substr(t1 + 1, (t2 == std::string::npos ? l.size() : t2) - t1 - 1)));
          }
        }
        std::string out = existing;
        if (!out.empty() && out.back() != '\n') out.push_back('\n');
        for (const auto &w : migrated) {
          if (!seen.emplace(w.word, w.code).second) continue;
          out += w.word + "\t" + w.code;
          if (!w.weight.empty()) out += "\t" + w.weight;
          out += "\n";
          ++res.myWordsCount;
        }
        if (res.myWordsCount > 0) {
          allOk &= atomicWrite(dstPath, out);
        }
      }
    }
  }

  // 2. Migrate Rime learned words (userdb LevelDB + *.userdb.txt + sync/<dev>/*.userdb.txt)
  const InstallationInfo inst = parseInstallationYaml(rimeDir);
  std::map<std::pair<std::string, std::string>, RimeRawEntry> rimeEntries;

  // 2a. Top-level *.userdb directories (LevelDB) and *.userdb.txt snapshots in rimeDir
  for (fs::directory_iterator it(rimeDir, ec); !ec && it != fs::directory_iterator(); it.increment(ec)) {
    const std::string name = pathToU8(it->path().filename());
    if (it->is_directory(ec) && endsWithCase(name, ".userdb")) {
      readLevelDbDir(it->path(), rimeEntries);
    } else if (it->is_regular_file(ec) && endsWithCase(name, ".userdb.txt") &&
               !iequalsAscii(name, "zh_my_words.userdb.txt")) {
      std::string txt;
      if (readAll(it->path(), txt)) parseRimeSnapshotText(txt, rimeEntries);
    }
  }

  // 2b. Rime sync folder (<sync_dir>/<device>/*.userdb.txt)
  if (fs::is_directory(inst.syncDir, ec)) {
    for (fs::directory_iterator devIt(inst.syncDir, ec); !ec && devIt != fs::directory_iterator();
         devIt.increment(ec)) {
      if (!devIt->is_directory(ec)) continue;
      const std::string dev = pathToU8(devIt->path().filename());
      if (dev.empty()) continue;
      const bool isOwnDevice = inst.id.empty() || iequalsAscii(dev, inst.id);
      for (fs::directory_iterator fIt(devIt->path(), ec); !ec && fIt != fs::directory_iterator(); fIt.increment(ec)) {
        if (!fIt->is_regular_file(ec)) continue;
        const std::string fname = pathToU8(fIt->path().filename());
        if (!endsWithCase(fname, ".userdb.txt") || iequalsAscii(fname, "zh_my_words.userdb.txt")) continue;
        if (!isRimeSnapshotFile(fIt->path())) continue;
        std::string txt;
        if (!readAll(fIt->path(), txt)) continue;
        if (isOwnDevice) {
          parseRimeSnapshotText(txt, rimeEntries);
        } else if (iequalsAscii(fname, "rime_ice.userdb.txt")) {
          const fs::path dstSync = destDir / "sync" / devIt->path().filename() / "rime_ice.userdb.txt";
          if (!fs::exists(dstSync, ec)) {
            if (atomicWrite(dstSync, txt)) ++res.syncedDevicesCount;
            else allOk = false;
          }
        } else {
          // Non-rime_ice schema snapshot from another device: fold into own entries so nothing is lost.
          parseRimeSnapshotText(txt, rimeEntries);
        }
      }
    }
  }

  // 2c. Merge into destDir/zh_learned.tsv preserving any pre-existing zh_learned.tsv / .wal entries
  if (!rimeEntries.empty()) {
    std::map<std::pair<std::string, std::string>, LearnedRow> merged;
    std::string existingTsv, existingWal;
    if (readAll(destDir / "zh_learned.tsv", existingTsv)) {
      for (auto &r : parseExistingLearnedTsv(existingTsv)) {
        auto key = std::make_pair(r.code, r.text);
        auto it = merged.find(key);
        if (it == merged.end() || r.lastTime >= it->second.lastTime) merged[std::move(key)] = std::move(r);
      }
    }
    if (readAll(destDir / "zh_learned.wal", existingWal)) {
      for (auto &r : parseExistingLearnedTsv(existingWal)) {
        merged[{r.code, r.text}] = std::move(r);
      }
    }
    for (const auto &[key, raw] : rimeEntries) {
      if (raw.deleted || raw.commits <= 0) continue;
      if (merged.find(key) != merged.end()) continue;  // keep existing SebType entry or tombstone
      int64_t normTime =
          (raw.tick >= kEarliestTime && raw.tick <= nowSec)
              ? raw.tick
              : std::min(nowSec, kEarliestTime + std::clamp<int64_t>(raw.tick, 1, kMaxTickOffset));
      if (normTime < kEarliestTime) normTime = kEarliestTime;
      merged.emplace(key, LearnedRow{key.first, key.second, raw.commits, normTime, false});
      ++res.learnedCount;
    }
    if (res.learnedCount > 0) {
      if (atomicWrite(destDir / "zh_learned.tsv", formatLearnedTsv(merged))) {
        fs::remove(destDir / "zh_learned.wal", ec);
      } else {
        allOk = false;
      }
    }
  }

  if (allOk) {
    std::string stampText = "migrated=1\nlearned=" + std::to_string(res.learnedCount) +
                            "\nmy_words=" + std::to_string(res.myWordsCount) +
                            "\nsynced_devices=" + std::to_string(res.syncedDevicesCount) + "\n";
    allOk = atomicWrite(stamp, stampText);
  }
  res.ok = allOk;
  return res;
}

}  // namespace sebtype::win::migrate
