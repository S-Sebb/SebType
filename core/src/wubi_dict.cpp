// SebType core: mmapped binary Wubi 86 lexicon reader (wb86.dict, SBWB v1). Apache-2.0, SebType.
#include "wubi_dict.h"

#include <algorithm>
#include <array>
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

namespace sebtype::wubi {

void appendUtf8(char32_t cp, std::string &out) {
  if (cp < 0x80) {
    out.push_back(static_cast<char>(cp));
  } else if (cp < 0x800) {
    out.push_back(static_cast<char>(0xC0 | (cp >> 6)));
    out.push_back(static_cast<char>(0x80 | (cp & 0x3F)));
  } else if (cp < 0x10000) {
    out.push_back(static_cast<char>(0xE0 | (cp >> 12)));
    out.push_back(static_cast<char>(0x80 | ((cp >> 6) & 0x3F)));
    out.push_back(static_cast<char>(0x80 | (cp & 0x3F)));
  } else if (cp <= 0x10FFFF) {
    out.push_back(static_cast<char>(0xF0 | (cp >> 18)));
    out.push_back(static_cast<char>(0x80 | ((cp >> 12) & 0x3F)));
    out.push_back(static_cast<char>(0x80 | ((cp >> 6) & 0x3F)));
    out.push_back(static_cast<char>(0x80 | (cp & 0x3F)));
  }
}

char32_t nextCodepoint(std::string_view s, size_t &pos) {
  if (pos >= s.size()) return 0;
  const unsigned char c = static_cast<unsigned char>(s[pos]);
  if (c < 0x80) {
    ++pos;
    return c;
  }
  size_t len = 1;
  char32_t cp = c;
  if ((c & 0xE0) == 0xC0) {
    len = 2;
    cp = c & 0x1F;
  } else if ((c & 0xF0) == 0xE0) {
    len = 3;
    cp = c & 0x0F;
  } else if ((c & 0xF8) == 0xF0) {
    len = 4;
    cp = c & 0x07;
  } else {
    ++pos;
    return 0xFFFD;
  }
  if (pos + len > s.size()) {
    pos = s.size();
    return 0xFFFD;
  }
  for (size_t i = 1; i < len; ++i) {
    const unsigned char b = static_cast<unsigned char>(s[pos + i]);
    if ((b & 0xC0) != 0x80) {
      ++pos;
      return 0xFFFD;
    }
    cp = (cp << 6) | (b & 0x3F);
  }
  pos += len;
  return cp;
}

std::vector<char32_t> utf8Codepoints(std::string_view s) {
  std::vector<char32_t> out;
  out.reserve(s.size() / 2 + 1);
  for (size_t pos = 0; pos < s.size();) out.push_back(nextCodepoint(s, pos));
  return out;
}

bool isHan(char32_t cp) {
  return (cp >= 0x3400 && cp <= 0x4DBF) || (cp >= 0x4E00 && cp <= 0x9FFF) || (cp >= 0xF900 && cp <= 0xFAFF) ||
         (cp >= 0x20000 && cp <= 0x3134F);
}

bool isAllHan(std::string_view s) {
  if (s.empty()) return false;
  for (size_t pos = 0; pos < s.size();) {
    if (!isHan(nextCodepoint(s, pos))) return false;
  }
  return true;
}

bool isValidWubiCode(std::string_view code) {
  if (code.empty() || code.size() > 4) return false;
  for (char c : code) {
    if (c < 'a' || c > 'y') return false;
  }
  return true;
}

bool isValidWubiPattern(std::string_view pattern) {
  if (pattern.empty() || pattern.size() > 4) return false;
  for (char c : pattern) {
    if (c < 'a' || c > 'z') return false;
  }
  return true;
}

uint32_t packCode(std::string_view code) {
  if (!isValidWubiCode(code)) return 0;
  uint32_t key = 0;
  for (size_t i = 0; i < code.size(); ++i) {
    key |= static_cast<uint32_t>(code[i] - 'a' + 1) << ((3 - i) * 5);
  }
  return key;
}

uint8_t codeLength(uint32_t key) {
  if (key == 0) return 0;
  if ((key & 0x1Fu) != 0) return 4;
  if (((key >> 5) & 0x1Fu) != 0) return 3;
  if (((key >> 10) & 0x1Fu) != 0) return 2;
  return 1;
}

std::string unpackCode(uint32_t key) {
  std::string out;
  out.reserve(4);
  for (int i = 0; i < 4; ++i) {
    const uint32_t v = (key >> ((3 - i) * 5)) & 0x1Fu;
    if (v == 0) break;
    if (v <= 25) out.push_back(static_cast<char>('a' + v - 1));
  }
  return out;
}

uint32_t crc32(const uint8_t *data, size_t len) {
  static const auto table = [] {
    std::array<uint32_t, 256> t{};
    for (uint32_t i = 0; i < 256; ++i) {
      uint32_t c = i;
      for (int k = 0; k < 8; ++k) c = (c & 1) ? (0xEDB88320u ^ (c >> 1)) : (c >> 1);
      t[i] = c;
    }
    return t;
  }();
  uint32_t c = 0xFFFFFFFFu;
  for (size_t i = 0; i < len; ++i) c = table[(c ^ data[i]) & 0xFFu] ^ (c >> 8);
  return c ^ 0xFFFFFFFFu;
}

namespace {

bool spanFits(size_t offset, size_t bytes, size_t total) {
  return offset <= total && bytes <= total - offset;
}

uint32_t prefixMaxKey(std::string_view prefix) {
  uint32_t key = packCode(prefix);
  if (key == 0) return 0;
  const size_t rem = 4 - prefix.size();
  return key + ((1u << (rem * 5)) - 1u);
}

}  // namespace

WubiDict::~WubiDict() { close(); }

void WubiDict::close() {
  valid_ = false;
  data_ = nullptr;
  size_ = 0;
  owned_.clear();
#ifdef _WIN32
  if (mapBase_) UnmapViewOfFile(mapBase_);
  if (mapHandle_) CloseHandle(static_cast<HANDLE>(mapHandle_));
  if (fileHandle_) CloseHandle(static_cast<HANDLE>(fileHandle_));
  mapBase_ = mapHandle_ = fileHandle_ = nullptr;
#else
  if (mapBase_) munmap(mapBase_, mapSize_);
  mapBase_ = nullptr;
#endif
  mapSize_ = 0;
  entries_ = nullptr;
  strPool_ = nullptr;
  entryCount_ = 0;
  strPoolBytes_ = 0;
  revEntries_ = nullptr;
  revCount_ = 0;
  s2tChars_ = t2sChars_ = nullptr;
  s2tPhrases_ = t2sPhrases_ = nullptr;
  convPool_ = nullptr;
  s2tCharCount_ = t2sCharCount_ = s2tPhraseCount_ = t2sPhraseCount_ = 0;
  s2tMaxPhraseBytes_ = t2sMaxPhraseBytes_ = convPoolBytes_ = 0;
}

bool WubiDict::openFile(const std::string &path, int64_t offset, int64_t length) {
  close();
  if (path.empty() || offset < 0 || length < 0) return false;
#ifdef _WIN32
  int wlen = MultiByteToWideChar(CP_UTF8, 0, path.c_str(), static_cast<int>(path.size()), nullptr, 0);
  if (wlen <= 0) return false;
  std::wstring wpath(static_cast<size_t>(wlen), L'\0');
  MultiByteToWideChar(CP_UTF8, 0, path.c_str(), static_cast<int>(path.size()), wpath.data(), wlen);
  HANDLE fh = CreateFileW(wpath.c_str(), GENERIC_READ, FILE_SHARE_READ, nullptr, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL,
                          nullptr);
  if (fh == INVALID_HANDLE_VALUE) return false;
  LARGE_INTEGER fsz{};
  if (!GetFileSizeEx(fh, &fsz) || fsz.QuadPart <= 0) {
    CloseHandle(fh);
    return false;
  }
  const int64_t totalFile = fsz.QuadPart;
  const int64_t regionLen = length > 0 ? length : (totalFile - offset);
  if (offset > totalFile || regionLen <= 0 || regionLen > totalFile - offset) {
    CloseHandle(fh);
    return false;
  }
  HANDLE mh = CreateFileMappingW(fh, nullptr, PAGE_READONLY, 0, 0, nullptr);
  if (!mh) {
    CloseHandle(fh);
    return false;
  }
  SYSTEM_INFO si{};
  GetSystemInfo(&si);
  const int64_t gran = si.dwAllocationGranularity > 0 ? si.dwAllocationGranularity : 65536;
  const int64_t alignedOff = (offset / gran) * gran;
  const size_t delta = static_cast<size_t>(offset - alignedOff);
  const size_t viewLen = delta + static_cast<size_t>(regionLen);
  void *base = MapViewOfFile(mh, FILE_MAP_READ, static_cast<DWORD>(static_cast<uint64_t>(alignedOff) >> 32),
                             static_cast<DWORD>(static_cast<uint64_t>(alignedOff) & 0xFFFFFFFFu), viewLen);
  if (!base) {
    CloseHandle(mh);
    CloseHandle(fh);
    return false;
  }
  const uint8_t *regionPtr = static_cast<const uint8_t *>(base) + delta;
  if ((reinterpret_cast<uintptr_t>(regionPtr) % 8) != 0) {
    owned_.assign(regionPtr, regionPtr + static_cast<size_t>(regionLen));
    UnmapViewOfFile(base);
    CloseHandle(mh);
    CloseHandle(fh);
    if (!parseMapped(owned_.data(), owned_.size())) {
      close();
      return false;
    }
    return true;
  }
  fileHandle_ = fh;
  mapHandle_ = mh;
  mapBase_ = base;
  mapSize_ = viewLen;
  if (!parseMapped(regionPtr, static_cast<size_t>(regionLen))) {
    close();
    return false;
  }
  return true;
#else
  int fd = ::open(path.c_str(), O_RDONLY | O_CLOEXEC);
  if (fd < 0) return false;
  struct stat st{};
  if (::fstat(fd, &st) != 0 || st.st_size <= 0) {
    ::close(fd);
    return false;
  }
  const int64_t totalFile = static_cast<int64_t>(st.st_size);
  const int64_t regionLen = length > 0 ? length : (totalFile - offset);
  if (offset > totalFile || regionLen <= 0 || regionLen > totalFile - offset) {
    ::close(fd);
    return false;
  }
  const long pageSz = ::sysconf(_SC_PAGESIZE);
  const int64_t page = pageSz > 0 ? static_cast<int64_t>(pageSz) : 4096;
  const int64_t alignedOff = (offset / page) * page;
  const size_t delta = static_cast<size_t>(offset - alignedOff);
  const size_t viewLen = delta + static_cast<size_t>(regionLen);
  void *base = ::mmap(nullptr, viewLen, PROT_READ, MAP_PRIVATE, fd, static_cast<off_t>(alignedOff));
  ::close(fd);
  if (base == MAP_FAILED) return false;
  const uint8_t *regionPtr = static_cast<const uint8_t *>(base) + delta;
  if ((reinterpret_cast<uintptr_t>(regionPtr) % 8) != 0) {
    owned_.assign(regionPtr, regionPtr + static_cast<size_t>(regionLen));
    ::munmap(base, viewLen);
    if (!parseMapped(owned_.data(), owned_.size())) {
      close();
      return false;
    }
    return true;
  }
  mapBase_ = base;
  mapSize_ = viewLen;
  if (!parseMapped(regionPtr, static_cast<size_t>(regionLen))) {
    close();
    return false;
  }
  return true;
#endif
}

bool WubiDict::openBuffer(std::vector<uint8_t> bytes) {
  close();
  if (bytes.size() < sizeof(WbDictHeader)) return false;
  owned_ = std::move(bytes);
  if (!parseMapped(owned_.data(), owned_.size())) {
    close();
    return false;
  }
  return true;
}

bool WubiDict::verifyChecksum() const {
  if (!valid_ || size_ < sizeof(WbDictHeader)) return false;
  WbDictHeader hdr{};
  std::memcpy(&hdr, data_, sizeof(hdr));
  return crc32(data_ + sizeof(WbDictHeader), size_ - sizeof(WbDictHeader)) == hdr.crc32;
}

bool WubiDict::parseMapped(const uint8_t *base, size_t size) {
  if (!base || size < sizeof(WbDictHeader)) return false;
  WbDictHeader hdr{};
  std::memcpy(&hdr, base, sizeof(hdr));
  if (std::memcmp(hdr.magic, "SBWB", 4) != 0 || hdr.version != 1) return false;
  if (hdr.fileSize != size || hdr.sectionCount == 0 || hdr.sectionCount > 16) return false;
  const size_t dirBytes = static_cast<size_t>(hdr.sectionCount) * sizeof(SectionDesc);
  if (!spanFits(sizeof(WbDictHeader), dirBytes, size)) return false;

  data_ = base;
  size_ = size;

  auto findSection = [&](const char tag[4], SectionDesc &out) -> bool {
    for (uint32_t i = 0; i < hdr.sectionCount; ++i) {
      SectionDesc d{};
      std::memcpy(&d, base + sizeof(WbDictHeader) + i * sizeof(SectionDesc), sizeof(d));
      if (std::memcmp(d.tag, tag, 4) == 0) {
        if ((d.offset % 8) != 0 || !spanFits(d.offset, d.size, size)) return false;
        out = d;
        return true;
      }
    }
    return false;
  };

  SectionDesc sec{};

  // 1. ENTR (required)
  if (!findSection("ENTR", sec) || sec.size < sizeof(EntrySectionHeader)) return false;
  {
    const auto *h = reinterpret_cast<const EntrySectionHeader *>(base + sec.offset);
    size_t off = sizeof(EntrySectionHeader);
    const size_t entBytes = static_cast<size_t>(h->entryCount) * sizeof(WbEntry);
    if (!spanFits(off, entBytes, sec.size)) return false;
    entries_ = reinterpret_cast<const WbEntry *>(base + sec.offset + off);
    off += entBytes;
    if (!spanFits(off, h->stringPoolBytes, sec.size)) return false;
    strPool_ = reinterpret_cast<const char *>(base + sec.offset + off);
    entryCount_ = h->entryCount;
    strPoolBytes_ = h->stringPoolBytes;
    // Validate entry offsets & monotonicity
    uint32_t prevKey = 0;
    for (uint32_t i = 0; i < entryCount_; ++i) {
      if (entries_[i].codeKey < prevKey) return false;
      prevKey = entries_[i].codeKey;
      if (!spanFits(entries_[i].textOff, entries_[i].textLen, strPoolBytes_)) return false;
    }
  }

  // 2. REVX (optional, recommended)
  if (findSection("REVX", sec) && sec.size >= sizeof(RevSectionHeader)) {
    const auto *h = reinterpret_cast<const RevSectionHeader *>(base + sec.offset);
    const size_t revBytes = static_cast<size_t>(h->count) * sizeof(WbRevEntry);
    if (!spanFits(sizeof(RevSectionHeader), revBytes, sec.size)) return false;
    revEntries_ = reinterpret_cast<const WbRevEntry *>(base + sec.offset + sizeof(RevSectionHeader));
    revCount_ = h->count;
    for (uint32_t i = 0; i < revCount_; ++i) {
      if (!spanFits(revEntries_[i].textOff, revEntries_[i].textLen, strPoolBytes_)) return false;
    }
  }

  // 3. CONV (optional OpenCC s2t/t2s)
  if (findSection("CONV", sec) && sec.size >= sizeof(ConvSectionHeader)) {
    const auto *h = reinterpret_cast<const ConvSectionHeader *>(base + sec.offset);
    size_t off = sizeof(ConvSectionHeader);
    const size_t s2tCBytes = static_cast<size_t>(h->s2tCharCount) * sizeof(ConvChar);
    const size_t t2sCBytes = static_cast<size_t>(h->t2sCharCount) * sizeof(ConvChar);
    const size_t s2tPBytes = static_cast<size_t>(h->s2tPhraseCount) * sizeof(ConvPhrase);
    const size_t t2sPBytes = static_cast<size_t>(h->t2sPhraseCount) * sizeof(ConvPhrase);
    if (!spanFits(off, s2tCBytes, sec.size)) return false;
    s2tChars_ = reinterpret_cast<const ConvChar *>(base + sec.offset + off);
    off += s2tCBytes;
    if (!spanFits(off, t2sCBytes, sec.size)) return false;
    t2sChars_ = reinterpret_cast<const ConvChar *>(base + sec.offset + off);
    off += t2sCBytes;
    if (!spanFits(off, s2tPBytes, sec.size)) return false;
    s2tPhrases_ = reinterpret_cast<const ConvPhrase *>(base + sec.offset + off);
    off += s2tPBytes;
    if (!spanFits(off, t2sPBytes, sec.size)) return false;
    t2sPhrases_ = reinterpret_cast<const ConvPhrase *>(base + sec.offset + off);
    off += t2sPBytes;
    if (!spanFits(off, h->stringPoolBytes, sec.size)) return false;
    convPool_ = reinterpret_cast<const char *>(base + sec.offset + off);
    s2tCharCount_ = h->s2tCharCount;
    t2sCharCount_ = h->t2sCharCount;
    s2tPhraseCount_ = h->s2tPhraseCount;
    t2sPhraseCount_ = h->t2sPhraseCount;
    s2tMaxPhraseBytes_ = h->s2tMaxPhraseBytes;
    t2sMaxPhraseBytes_ = h->t2sMaxPhraseBytes;
    convPoolBytes_ = h->stringPoolBytes;
  }

  valid_ = true;
  return true;
}

std::string_view WubiDict::entryText(const WbEntry &e) const {
  return std::string_view(strPool_ + e.textOff, e.textLen);
}

std::string_view WubiDict::revText(const WbRevEntry &r) const {
  return std::string_view(strPool_ + r.textOff, r.textLen);
}

std::pair<uint32_t, uint32_t> WubiDict::codeKeyRange(uint32_t loKey, uint32_t hiKey) const {
  if (!valid_ || entryCount_ == 0 || loKey > hiKey) return {0, 0};
  const WbEntry *begin = entries_;
  const WbEntry *end = entries_ + entryCount_;
  const WbEntry *itLo = std::lower_bound(begin, end, loKey,
                                         [](const WbEntry &e, uint32_t k) { return e.codeKey < k; });
  const WbEntry *itHi = std::upper_bound(itLo, end, hiKey,
                                         [](uint32_t k, const WbEntry &e) { return k < e.codeKey; });
  return {static_cast<uint32_t>(itLo - begin), static_cast<uint32_t>(itHi - begin)};
}

std::vector<LookupMatch> WubiDict::lookupExact(std::string_view code, size_t maxResults) const {
  std::vector<LookupMatch> out;
  if (!valid_ || maxResults == 0) return out;
  const uint32_t key = packCode(code);
  if (key == 0) return out;
  const auto [lo, hi] = codeKeyRange(key, key);
  const size_t n = std::min<size_t>(hi - lo, maxResults);
  out.reserve(n);
  for (uint32_t i = lo; i < lo + n; ++i) {
    const WbEntry &e = entries_[i];
    out.push_back({entryText(e), e.codeKey, e.freq, e.flags});
  }
  return out;
}

size_t WubiDict::exactCount(std::string_view code) const {
  if (!valid_) return 0;
  const uint32_t key = packCode(code);
  if (key == 0) return 0;
  const auto [lo, hi] = codeKeyRange(key, key);
  return hi - lo;
}

std::vector<LookupMatch> WubiDict::lookupPrefix(std::string_view prefix, size_t maxResults) const {
  std::vector<LookupMatch> out;
  if (!valid_ || maxResults == 0 || prefix.empty() || prefix.size() >= 4 || !isValidWubiCode(prefix)) return out;
  const uint32_t exactKey = packCode(prefix);
  const uint32_t maxKey = prefixMaxKey(prefix);
  if (exactKey == 0 || exactKey >= maxKey) return out;

  const auto [lo, hi] = codeKeyRange(exactKey + 1u, maxKey);
  if (lo >= hi) return out;

  struct Ranked {
    uint32_t idx;
    uint16_t freq;
    uint8_t clen;
  };
  std::vector<Ranked> pool;
  pool.reserve(hi - lo);
  for (uint32_t i = lo; i < hi; ++i) {
    pool.push_back({i, entries_[i].freq, codeLength(entries_[i].codeKey)});
  }
  auto cmp = [](const Ranked &a, const Ranked &b) {
    if (a.freq != b.freq) return a.freq > b.freq;
    if (a.clen != b.clen) return a.clen < b.clen;
    return a.idx < b.idx;
  };
  const size_t take = std::min(pool.size(), maxResults);
  if (take < pool.size()) {
    std::partial_sort(pool.begin(), pool.begin() + static_cast<ptrdiff_t>(take), pool.end(), cmp);
  } else {
    std::sort(pool.begin(), pool.end(), cmp);
  }

  out.reserve(take);
  for (size_t i = 0; i < take; ++i) {
    const WbEntry &e = entries_[pool[i].idx];
    out.push_back({entryText(e), e.codeKey, e.freq, e.flags});
  }
  return out;
}

std::vector<LookupMatch> WubiDict::lookupWildcard(std::string_view pattern, size_t maxResults) const {
  std::vector<LookupMatch> out;
  if (!valid_ || maxResults == 0 || !isValidWubiPattern(pattern)) return out;

  // Narrow scan window using any concrete (non-'z') prefix before the first 'z'.
  size_t fixedPrefix = 0;
  while (fixedPrefix < pattern.size() && pattern[fixedPrefix] != 'z') ++fixedPrefix;

  uint32_t scanLo = 0, scanHi = entryCount_;
  if (fixedPrefix > 0) {
    const std::string_view pfx = pattern.substr(0, fixedPrefix);
    const uint32_t loKey = packCode(pfx);
    const uint32_t hiKey = prefixMaxKey(pfx);
    const auto range = codeKeyRange(loKey, hiKey);
    scanLo = range.first;
    scanHi = range.second;
  }
  if (scanLo >= scanHi) return out;

  // Build exact-slot mask & value for fixed positions, plus non-zero slot masks for 'z' positions.
  uint32_t fixedMask = 0;
  uint32_t fixedVal = 0;
  std::array<uint32_t, 4> wildMasks{};
  size_t wildCount = 0;
  const size_t patLen = pattern.size();
  for (size_t i = 0; i < patLen; ++i) {
    const uint32_t shift = static_cast<uint32_t>((3 - i) * 5);
    const uint32_t slotMask = 0x1Fu << shift;
    if (pattern[i] == 'z') {
      wildMasks[wildCount++] = slotMask;
    } else {
      fixedMask |= slotMask;
      fixedVal |= static_cast<uint32_t>(pattern[i] - 'a' + 1) << shift;
    }
  }
  uint32_t afterMask = 0;
  for (size_t i = patLen; i < 4; ++i) {
    afterMask |= 0x1Fu << static_cast<uint32_t>((3 - i) * 5);
  }

  struct Ranked {
    uint32_t idx;
    uint16_t freq;
    uint8_t clen;
    bool exactLen;
  };
  std::vector<Ranked> exactMatches;
  std::vector<Ranked> longerMatches;
  for (uint32_t i = scanLo; i < scanHi; ++i) {
    const uint32_t k = entries_[i].codeKey;
    if ((k & fixedMask) != fixedVal) continue;
    bool wildOk = true;
    for (size_t w = 0; w < wildCount; ++w) {
      if ((k & wildMasks[w]) == 0) {
        wildOk = false;
        break;
      }
    }
    if (!wildOk) continue;
    const bool isExactLen = (k & afterMask) == 0;
    if (isExactLen) {
      exactMatches.push_back({i, entries_[i].freq, static_cast<uint8_t>(patLen), true});
    } else if (patLen < 4) {
      longerMatches.push_back({i, entries_[i].freq, codeLength(k), false});
    }
  }

  auto cmp = [](const Ranked &a, const Ranked &b) {
    if (a.freq != b.freq) return a.freq > b.freq;
    if (a.clen != b.clen) return a.clen < b.clen;
    return a.idx < b.idx;
  };

  const size_t takeExact = std::min(exactMatches.size(), maxResults);
  if (takeExact < exactMatches.size()) {
    std::partial_sort(exactMatches.begin(), exactMatches.begin() + static_cast<ptrdiff_t>(takeExact),
                      exactMatches.end(), cmp);
  } else {
    std::sort(exactMatches.begin(), exactMatches.end(), cmp);
  }

  out.reserve(std::min(maxResults, exactMatches.size() + longerMatches.size()));
  for (size_t i = 0; i < takeExact; ++i) {
    const WbEntry &e = entries_[exactMatches[i].idx];
    out.push_back({entryText(e), e.codeKey, e.freq, e.flags});
  }

  if (out.size() < maxResults && !longerMatches.empty()) {
    const size_t rem = maxResults - out.size();
    const size_t takeLonger = std::min(longerMatches.size(), rem);
    if (takeLonger < longerMatches.size()) {
      std::partial_sort(longerMatches.begin(), longerMatches.begin() + static_cast<ptrdiff_t>(takeLonger),
                        longerMatches.end(), cmp);
    } else {
      std::sort(longerMatches.begin(), longerMatches.end(), cmp);
    }
    for (size_t i = 0; i < takeLonger; ++i) {
      const WbEntry &e = entries_[longerMatches[i].idx];
      out.push_back({entryText(e), e.codeKey, e.freq, e.flags});
    }
  }
  return out;
}

std::optional<ReverseCode> WubiDict::lookupReverse(std::string_view text) const {
  if (!valid_ || revCount_ == 0 || text.empty()) return std::nullopt;
  uint32_t lo = 0, hi = revCount_;
  while (lo < hi) {
    const uint32_t mid = lo + (hi - lo) / 2;
    const std::string_view cur = revText(revEntries_[mid]);
    if (cur < text) lo = mid + 1;
    else hi = mid;
  }
  if (lo < revCount_ && revText(revEntries_[lo]) == text) {
    return ReverseCode{unpackCode(revEntries_[lo].shortCode), unpackCode(revEntries_[lo].fullCode)};
  }
  return std::nullopt;
}

std::string WubiDict::encodePhrase(std::string_view utf8Text) const {
  if (!valid_ || utf8Text.empty()) return {};
  const auto cps = utf8Codepoints(utf8Text);
  if (cps.empty()) return {};
  if (cps.size() == 1) {
    const auto rev = lookupReverse(utf8Text);
    return rev ? rev->fullCode : std::string{};
  }
  auto charFull = [&](char32_t cp) -> std::string {
    std::string ch;
    appendUtf8(cp, ch);
    const auto rev = lookupReverse(ch);
    return rev ? rev->fullCode : std::string{};
  };
  if (cps.size() == 2) {
    const std::string c0 = charFull(cps[0]);
    const std::string c1 = charFull(cps[1]);
    if (c0.size() < 2 || c1.size() < 2) return {};
    return c0.substr(0, 2) + c1.substr(0, 2);
  }
  if (cps.size() == 3) {
    const std::string c0 = charFull(cps[0]);
    const std::string c1 = charFull(cps[1]);
    const std::string c2 = charFull(cps[2]);
    if (c0.empty() || c1.empty() || c2.size() < 2) return {};
    std::string code;
    code.push_back(c0[0]);
    code.push_back(c1[0]);
    code += c2.substr(0, 2);
    return code;
  }
  const std::string c0 = charFull(cps[0]);
  const std::string c1 = charFull(cps[1]);
  const std::string c2 = charFull(cps[2]);
  const std::string cLast = charFull(cps.back());
  if (c0.empty() || c1.empty() || c2.empty() || cLast.empty()) return {};
  std::string code;
  code.push_back(c0[0]);
  code.push_back(c1[0]);
  code.push_back(c2[0]);
  code.push_back(cLast[0]);
  return code;
}

std::string WubiDict::convertOpenCC(std::string_view s, const ConvChar *chars, uint32_t charCount,
                                    const ConvPhrase *phrases, uint32_t phraseCount,
                                    uint32_t maxPhraseBytes) const {
  if (!valid_ || s.empty() || (!chars && !phrases)) return std::string(s);
  auto findPhrase = [&](std::string_view key) -> std::optional<std::string_view> {
    if (!phrases || phraseCount == 0) return std::nullopt;
    uint32_t lo = 0, hi = phraseCount;
    while (lo < hi) {
      const uint32_t mid = lo + (hi - lo) / 2;
      const ConvPhrase &p = phrases[mid];
      if (!spanFits(p.keyOff, p.keyLen, convPoolBytes_)) return std::nullopt;
      const std::string_view k(convPool_ + p.keyOff, p.keyLen);
      if (k < key) lo = mid + 1;
      else hi = mid;
    }
    if (lo < phraseCount) {
      const ConvPhrase &p = phrases[lo];
      if (spanFits(p.keyOff, p.keyLen, convPoolBytes_) && spanFits(p.valOff, p.valLen, convPoolBytes_) &&
          std::string_view(convPool_ + p.keyOff, p.keyLen) == key) {
        return std::string_view(convPool_ + p.valOff, p.valLen);
      }
    }
    return std::nullopt;
  };
  auto findChar = [&](char32_t cp) -> char32_t {
    if (!chars || charCount == 0) return cp;
    uint32_t lo = 0, hi = charCount;
    while (lo < hi) {
      const uint32_t mid = lo + (hi - lo) / 2;
      if (chars[mid].src < cp) lo = mid + 1;
      else hi = mid;
    }
    if (lo < charCount && chars[lo].src == cp) return chars[lo].dst;
    return cp;
  };

  std::string out;
  out.reserve(s.size());
  size_t pos = 0;
  while (pos < s.size()) {
    bool matched = false;
    if (phrases && phraseCount > 0 && maxPhraseBytes > 0) {
      const size_t limit = std::min(s.size(), pos + static_cast<size_t>(maxPhraseBytes));
      std::vector<size_t> ends;
      for (size_t cur = pos; cur < limit;) {
        nextCodepoint(s, cur);
        if (cur <= limit) ends.push_back(cur);
      }
      for (auto it = ends.rbegin(); it != ends.rend(); ++it) {
        if (auto rep = findPhrase(s.substr(pos, *it - pos))) {
          out.append(*rep);
          pos = *it;
          matched = true;
          break;
        }
      }
    }
    if (!matched) {
      const char32_t cp = nextCodepoint(s, pos);
      appendUtf8(findChar(cp), out);
    }
  }
  return out;
}

std::string WubiDict::toTraditional(std::string_view s) const {
  return convertOpenCC(s, s2tChars_, s2tCharCount_, s2tPhrases_, s2tPhraseCount_, s2tMaxPhraseBytes_);
}

std::string WubiDict::toSimplified(std::string_view s) const {
  return convertOpenCC(s, t2sChars_, t2sCharCount_, t2sPhrases_, t2sPhraseCount_, t2sMaxPhraseBytes_);
}

}  // namespace sebtype::wubi
