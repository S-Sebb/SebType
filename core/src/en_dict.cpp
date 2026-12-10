// SebType core: mmapped English binary lexicon (en_US.dict) and in-memory user trie. Apache-2.0, SebType.
#include "en_dict.h"

#include <algorithm>
#include <cstring>

#ifdef _WIN32
#define NOMINMAX
#include <windows.h>
#else
#include <fcntl.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>
#endif

namespace sebtype::en {
namespace {

constexpr uint8_t kMagic[4] = {0x9B, 0xC1, 0x3A, 0xFE};
constexpr uint16_t kVersion = 202;
constexpr uint8_t kFlagMulti = 0x20;
constexpr uint8_t kFlagTerminal = 0x10;
constexpr uint8_t kFlagShortcut = 0x08;
constexpr uint8_t kFlagBigram = 0x04;
constexpr uint8_t kFlagNotAWord = 0x02;
constexpr uint8_t kFlagOffensive = 0x01;
constexpr uint8_t kCharEnd = 0x1F;

uint16_t readBe16(const uint8_t *p) { return static_cast<uint16_t>((uint16_t(p[0]) << 8) | p[1]); }
uint32_t readBe24(const uint8_t *p) { return (uint32_t(p[0]) << 16) | (uint32_t(p[1]) << 8) | p[2]; }
uint32_t readBe32(const uint8_t *p) {
  return (uint32_t(p[0]) << 24) | (uint32_t(p[1]) << 16) | (uint32_t(p[2]) << 8) | p[3];
}

bool readRawChar(const uint8_t *buf, size_t len, size_t &pos, char32_t &out,
                 const std::vector<char32_t> *table) {
  if (pos >= len) return false;
  const uint8_t b = buf[pos];
  if (b < 0x20) {
    if (pos + 3 > len) return false;
    out = readBe24(buf + pos);
    pos += 3;
    return true;
  }
  ++pos;
  if (table && !table->empty() && size_t(b - 0x20) < table->size()) {
    out = (*table)[b - 0x20];
  } else {
    out = b;
  }
  return true;
}

bool readRawString(const uint8_t *buf, size_t len, size_t &pos, std::u32string &out,
                   const std::vector<char32_t> *table) {
  out.clear();
  while (pos < len) {
    if (buf[pos] == kCharEnd) {
      ++pos;
      return true;
    }
    char32_t cp = 0;
    if (!readRawChar(buf, len, pos, cp, table)) return false;
    out.push_back(cp);
  }
  return false;
}

}  // namespace

EnDict::~EnDict() { close(); }

void EnDict::close() {
  valid_ = false;
  data_ = nullptr;
  size_ = 0;
  body_ = nullptr;
  bodySize_ = 0;
  codePointTable_.clear();
  owned_.clear();
#ifdef _WIN32
  if (mapBase_) UnmapViewOfFile(mapBase_);
  if (mapHandle_) CloseHandle(static_cast<HANDLE>(mapHandle_));
  if (fileHandle_) CloseHandle(static_cast<HANDLE>(fileHandle_));
  mapBase_ = mapHandle_ = fileHandle_ = nullptr;
#else
  if (mapBase_) munmap(mapBase_, mapSize_);
  mapBase_ = nullptr;
  mapSize_ = 0;
#endif
}

bool EnDict::openBuffer(std::vector<uint8_t> bytes) {
  close();
  owned_ = std::move(bytes);
  if (owned_.empty()) return false;
  return parseMapped(owned_.data(), owned_.size());
}

bool EnDict::openFile(const std::string &path, int64_t offset, int64_t length) {
  close();
  if (path.empty() || offset < 0 || length < 0) return false;

#ifdef _WIN32
  int wlen = MultiByteToWideChar(CP_UTF8, 0, path.c_str(), -1, nullptr, 0);
  if (wlen <= 0) return false;
  std::wstring wpath(static_cast<size_t>(wlen), L'\0');
  MultiByteToWideChar(CP_UTF8, 0, path.c_str(), -1, wpath.data(), wlen);
  HANDLE fh = CreateFileW(wpath.c_str(), GENERIC_READ, FILE_SHARE_READ, nullptr, OPEN_EXISTING,
                          FILE_ATTRIBUTE_NORMAL, nullptr);
  if (fh == INVALID_HANDLE_VALUE) return false;
  LARGE_INTEGER fsize{};
  if (!GetFileSizeEx(fh, &fsize) || fsize.QuadPart <= offset) {
    CloseHandle(fh);
    return false;
  }
  const int64_t avail = fsize.QuadPart - offset;
  const size_t useLen = length > 0 ? static_cast<size_t>(std::min<int64_t>(length, avail))
                                   : static_cast<size_t>(avail);
  SYSTEM_INFO si{};
  GetSystemInfo(&si);
  const int64_t gran = si.dwAllocationGranularity > 0 ? si.dwAllocationGranularity : 65536;
  const int64_t mapOff = (offset / gran) * gran;
  const size_t delta = static_cast<size_t>(offset - mapOff);
  const size_t mapLen = delta + useLen;
  HANDLE mh = CreateFileMappingW(fh, nullptr, PAGE_READONLY, 0, 0, nullptr);
  if (!mh) {
    CloseHandle(fh);
    return false;
  }
  void *view = MapViewOfFile(mh, FILE_MAP_READ, static_cast<DWORD>(mapOff >> 32),
                             static_cast<DWORD>(mapOff & 0xFFFFFFFFu), mapLen);
  if (!view) {
    CloseHandle(mh);
    CloseHandle(fh);
    return false;
  }
  fileHandle_ = fh;
  mapHandle_ = mh;
  mapBase_ = view;
  mapSize_ = mapLen;
  if (!parseMapped(static_cast<const uint8_t *>(view) + delta, useLen)) {
    close();
    return false;
  }
  return true;
#else
  const int fd = ::open(path.c_str(), O_RDONLY);
  if (fd < 0) return false;
  struct stat st{};
  if (::fstat(fd, &st) != 0 || st.st_size <= offset) {
    ::close(fd);
    return false;
  }
  const int64_t avail = static_cast<int64_t>(st.st_size) - offset;
  const size_t useLen = length > 0 ? static_cast<size_t>(std::min<int64_t>(length, avail))
                                   : static_cast<size_t>(avail);
  const long page = ::sysconf(_SC_PAGESIZE);
  const int64_t pageSize = page > 0 ? page : 4096;
  const int64_t mapOff = (offset / pageSize) * pageSize;
  const size_t delta = static_cast<size_t>(offset - mapOff);
  const size_t mapLen = delta + useLen;
  void *view = ::mmap(nullptr, mapLen, PROT_READ, MAP_PRIVATE, fd, static_cast<off_t>(mapOff));
  ::close(fd);
  if (view == MAP_FAILED) return false;
  mapBase_ = view;
  mapSize_ = mapLen;
  if (!parseMapped(static_cast<const uint8_t *>(view) + delta, useLen)) {
    close();
    return false;
  }
  return true;
#endif
}

bool EnDict::parseMapped(const uint8_t *base, size_t size) {
  if (!base || size < 12) return false;
  if (std::memcmp(base, kMagic, 4) != 0) return false;
  if (readBe16(base + 4) != kVersion) return false;
  const uint32_t headerSize = readBe32(base + 8);
  if (headerSize < 12 || headerSize > size) return false;

  // Parse header key/value attributes to extract optional codePointTable.
  size_t pos = 12;
  std::u32string key, val;
  while (pos < headerSize) {
    if (!readRawString(base, headerSize, pos, key, nullptr)) return false;
    if (!readRawString(base, headerSize, pos, val, nullptr)) return false;
    if (key == U"codePointTable") {
      codePointTable_.assign(val.begin(), val.end());
    }
  }
  data_ = base;
  size_ = size;
  body_ = base + headerSize;
  bodySize_ = size - headerSize;
  valid_ = true;
  return true;
}

bool EnDict::readChar(size_t &pos, char32_t &out, bool useTable) const {
  return readRawChar(body_, bodySize_, pos, out, useTable ? &codePointTable_ : nullptr);
}

bool EnDict::readString(size_t &pos, char32_t *out, uint8_t &outLen, bool useTable) const {
  outLen = 0;
  const auto *table = useTable ? &codePointTable_ : nullptr;
  while (pos < bodySize_) {
    if (body_[pos] == kCharEnd) {
      ++pos;
      return true;
    }
    char32_t cp = 0;
    if (!readRawChar(body_, bodySize_, pos, cp, table)) return false;
    if (outLen < kMaxWordLength) out[outLen++] = cp;
  }
  return false;
}

bool EnDict::parseNodeAt(size_t pos, NodeView &out, size_t &nextPos) const {
  if (pos >= bodySize_) return false;
  out.nodeOffset = static_cast<uint32_t>(pos);
  const uint8_t flags = body_[pos++];
  out.terminal = (flags & kFlagTerminal) != 0;
  out.notAWord = (flags & kFlagNotAWord) != 0;
  out.offensive = (flags & kFlagOffensive) != 0;
  out.freq = 0;
  out.childrenOffset = kNoOffset;
  out.shortcutsOffset = kNoOffset;

  if (flags & kFlagMulti) {
    if (!readString(pos, out.chars, out.charCount, true)) return false;
  } else {
    char32_t cp = 0;
    if (!readChar(pos, cp, true)) return false;
    out.chars[0] = cp;
    out.charCount = 1;
  }

  if (out.terminal) {
    if (pos >= bodySize_) return false;
    out.freq = body_[pos++];
  }

  const uint8_t childSize = flags >> 6;
  if (childSize > 0) {
    if (pos + childSize > bodySize_) return false;
    uint32_t rel = 0;
    for (uint8_t k = 0; k < childSize; ++k) rel = (rel << 8) | body_[pos + k];
    const size_t target = pos + rel;
    pos += childSize;
    if (target < bodySize_) out.childrenOffset = static_cast<uint32_t>(target);
  }

  if (flags & kFlagShortcut) {
    if (pos + 2 > bodySize_) return false;
    const uint16_t scSize = readBe16(body_ + pos);
    if (scSize < 2 || pos + scSize > bodySize_) return false;
    out.shortcutsOffset = static_cast<uint32_t>(pos);
    pos += scSize;
  }

  // Skip any bigram list if present (en_US.dict has none, but handle defensively).
  if (flags & kFlagBigram) {
    while (pos < bodySize_) {
      const uint8_t bf = body_[pos++];
      const uint8_t addrSize = (bf >> 4) & 0x03u;
      if (pos + addrSize > bodySize_) return false;
      pos += addrSize;
      if ((bf & 0x80u) == 0) break;
    }
  }

  nextPos = pos;
  return true;
}

bool EnDict::readNode(uint32_t nodeOffset, NodeView &out) const {
  if (!valid_ || nodeOffset == kNoOffset || nodeOffset >= bodySize_) return false;
  size_t nextPos = 0;
  return parseNodeAt(nodeOffset, out, nextPos);
}

void EnDict::readShortcuts(uint32_t shortcutsOffset, std::vector<ShortcutTarget> &out) const {
  if (!valid_ || shortcutsOffset == kNoOffset || shortcutsOffset + 2 > bodySize_) return;
  const uint16_t scSize = readBe16(body_ + shortcutsOffset);
  const size_t end = shortcutsOffset + scSize;
  if (scSize < 2 || end > bodySize_) return;
  size_t pos = shortcutsOffset + 2;
  std::u32string target;
  while (pos < end) {
    const uint8_t sflags = body_[pos++];
    if (!readRawString(body_, end, pos, target, nullptr)) break;
    out.push_back({utf8Encode(target.data(), target.size()), static_cast<uint8_t>(sflags & 0x0Fu)});
  }
}

WordInfo EnDict::lookup(std::u32string_view cps) const {
  WordInfo info;
  if (!valid_ || cps.empty() || bodySize_ == 0) return info;

  uint32_t arrayOffset = 0;
  size_t idx = 0;
  while (arrayOffset != kNoOffset && idx < cps.size()) {
    bool matched = false;
    forEachChild(arrayOffset, [&](const NodeView &node) -> bool {
      if (node.charCount == 0) return true;
      if (node.chars[0] > cps[idx]) return false;  // sorted by first code point
      if (node.chars[0] != cps[idx]) return true;
      if (idx + node.charCount > cps.size()) return false;
      for (uint8_t k = 1; k < node.charCount; ++k) {
        if (node.chars[k] != cps[idx + k]) return false;
      }
      idx += node.charCount;
      matched = true;
      if (idx == cps.size()) {
        if (node.terminal) {
          info.found = true;
          info.freq = node.freq;
          info.notAWord = node.notAWord;
          info.offensive = node.offensive;
          if (node.shortcutsOffset != kNoOffset) readShortcuts(node.shortcutsOffset, info.shortcuts);
        }
        arrayOffset = kNoOffset;
      } else {
        arrayOffset = node.childrenOffset;
      }
      return false;
    });
    if (!matched) break;
  }
  return info;
}

bool EnDict::has(std::string_view utf8) const {
  if (!valid_ || utf8.empty()) return false;
  const auto cps = utf8Decode(utf8);
  const WordInfo info = lookup(std::u32string_view(cps.data(), cps.size()));
  return info.found && !info.notAWord;
}

bool EnDict::offensive(std::string_view utf8) const {
  if (!valid_ || utf8.empty()) return false;
  const auto cps = utf8Decode(utf8);
  const WordInfo info = lookup(std::u32string_view(cps.data(), cps.size()));
  return info.found && !info.notAWord && info.offensive;
}

// --- MemoryTrie ---

void MemoryTrie::fillView(uint32_t idx, NodeView &out) const {
  const Node &n = nodes_[idx];
  out.nodeOffset = idx;
  out.childrenOffset = n.children.empty() ? kNoOffset : idx;
  out.shortcutsOffset = n.shortcuts.empty() ? kNoOffset : idx;
  out.chars[0] = n.cp;
  out.charCount = 1;
  out.freq = n.freq;
  out.terminal = n.terminal;
  out.notAWord = n.notAWord;
  out.offensive = false;
}

void MemoryTrie::put(std::u32string_view cps, uint8_t freq, bool notAWord,
                     std::vector<ShortcutTarget> shortcuts, bool replaceShortcuts) {
  if (cps.empty() || cps.size() >= static_cast<size_t>(kMaxWordLength)) return;
  uint32_t cur = 0;
  for (char32_t cp : cps) {
    uint32_t next = kNoOffset;
    for (uint32_t ch : nodes_[cur].children) {
      if (nodes_[ch].cp == cp) {
        next = ch;
        break;
      }
    }
    if (next == kNoOffset) {
      next = static_cast<uint32_t>(nodes_.size());
      nodes_.push_back(Node{cp});
      auto &children = nodes_[cur].children;
      auto it = std::lower_bound(children.begin(), children.end(), cp,
                                 [&](uint32_t a, char32_t b) { return nodes_[a].cp < b; });
      children.insert(it, next);
    }
    cur = next;
  }
  Node &n = nodes_[cur];
  n.terminal = true;
  n.freq = freq;
  n.notAWord = notAWord;
  if (replaceShortcuts) {
    n.shortcuts = std::move(shortcuts);
  } else {
    for (auto &sc : shortcuts) n.shortcuts.push_back(std::move(sc));
  }
}

bool MemoryTrie::removeWord(std::u32string_view cps) {
  if (cps.empty()) return false;
  uint32_t cur = 0;
  for (char32_t cp : cps) {
    uint32_t next = kNoOffset;
    for (uint32_t ch : nodes_[cur].children) {
      if (nodes_[ch].cp == cp) {
        next = ch;
        break;
      }
    }
    if (next == kNoOffset) return false;
    cur = next;
  }
  if (!nodes_[cur].terminal) return false;
  nodes_[cur].terminal = false;
  nodes_[cur].freq = 0;
  nodes_[cur].notAWord = false;
  nodes_[cur].shortcuts.clear();
  return true;
}

WordInfo MemoryTrie::lookup(std::u32string_view cps) const {
  WordInfo info;
  if (cps.empty()) return info;
  uint32_t cur = 0;
  for (char32_t cp : cps) {
    uint32_t next = kNoOffset;
    for (uint32_t ch : nodes_[cur].children) {
      if (nodes_[ch].cp == cp) {
        next = ch;
        break;
      }
    }
    if (next == kNoOffset) return info;
    cur = next;
  }
  const Node &n = nodes_[cur];
  if (n.terminal) {
    info.found = true;
    info.freq = n.freq;
    info.notAWord = n.notAWord;
    info.shortcuts = n.shortcuts;
  }
  return info;
}

bool MemoryTrie::has(std::string_view utf8) const {
  if (utf8.empty()) return false;
  const auto cps = utf8Decode(utf8);
  const WordInfo info = lookup(std::u32string_view(cps.data(), cps.size()));
  return info.found && !info.notAWord;
}

bool MemoryTrie::readNode(uint32_t nodeOffset, NodeView &out) const {
  if (nodeOffset == 0 || nodeOffset >= nodes_.size()) return false;
  fillView(nodeOffset, out);
  return true;
}

void MemoryTrie::readShortcuts(uint32_t shortcutsOffset, std::vector<ShortcutTarget> &out) const {
  if (shortcutsOffset == 0 || shortcutsOffset >= nodes_.size()) return;
  for (const auto &sc : nodes_[shortcutsOffset].shortcuts) out.push_back(sc);
}

}  // namespace sebtype::en
