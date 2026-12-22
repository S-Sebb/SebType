// SebType core: mmapped binary Chinese lexicon reader (zh.dict, SBZH v1). Apache-2.0, SebType.
#include "pinyin_dict.h"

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

namespace sebtype::pinyin {

// --- UTF-8 utilities ---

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
  return (cp >= 0x3400 && cp <= 0x4DBF) || (cp >= 0x4E00 && cp <= 0x9FFF) || (cp >= 0x20000 && cp <= 0x3134F);
}

uint8_t initialIdOf(std::string_view s) {
  if (s.empty()) return 0;
  if (s.size() >= 2 && s[1] == 'h') {
    if (s[0] == 'c') return 4;   // ch
    if (s[0] == 's') return 20;  // sh
    if (s[0] == 'z') return 26;  // zh
  }
  switch (s[0]) {
    case 'a': return 1;
    case 'b': return 2;
    case 'c': return 3;
    case 'd': return 5;
    case 'e': return 6;
    case 'f': return 7;
    case 'g': return 8;
    case 'h': return 9;
    case 'j': return 10;
    case 'k': return 11;
    case 'l': return 12;
    case 'm': return 13;
    case 'n': return 14;
    case 'o': return 15;
    case 'p': return 16;
    case 'q': return 17;
    case 'r': return 18;
    case 's': return 19;
    case 't': return 21;
    case 'w': return 22;
    case 'x': return 23;
    case 'y': return 24;
    case 'z': return 25;
    default: return 0;
  }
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

std::string normalizeSyllableAlias(std::string_view s) {
  // Handle UTF-8 ü -> v first if present
  std::string norm;
  norm.reserve(s.size());
  for (size_t i = 0; i < s.size();) {
    if (i + 1 < s.size() && static_cast<unsigned char>(s[i]) == 0xC3 && static_cast<unsigned char>(s[i + 1]) == 0xBC) {
      norm.push_back('v');
      i += 2;
    } else {
      norm.push_back(s[i++]);
    }
  }
  if (norm == "lue") return "lve";
  if (norm == "nue") return "nve";
  if (norm.size() >= 2 && norm[1] == 'v' && (norm[0] == 'j' || norm[0] == 'q' || norm[0] == 'x' || norm[0] == 'y')) {
    norm[1] = 'u';
  }
  return norm;
}

bool spanFits(size_t offset, size_t bytes, size_t total) {
  return offset <= total && bytes <= total - offset;
}

}  // namespace

PinyinDict::~PinyinDict() { close(); }

void PinyinDict::close() {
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
  syls_ = nullptr;
  sylCount_ = 0;
  charCps_ = charReadOffs_ = nullptr;
  charReadSyls_ = nullptr;
  charCount_ = charReadCount_ = 0;
  words_ = nullptr;
  wordChars_ = nullptr;
  wordCount_ = wordTotalChars_ = 0;
  trieNodes_ = nullptr;
  trieEdgeTarget_ = nullptr;
  trieEdgeSyl_ = nullptr;
  trieNodeCount_ = trieEdgeCount_ = 0;
  postings_ = nullptr;
  postingCount_ = 0;
  abbrEntries_ = nullptr;
  abbrWords_ = nullptr;
  abbrCount_ = abbrWordCount_ = 0;
  bigrOffsets_ = bigrEntries_ = nullptr;
  bigrWordCount_ = bigrCount_ = 0;
  s2tChars_ = t2sChars_ = nullptr;
  s2tPhrases_ = t2sPhrases_ = nullptr;
  convPool_ = nullptr;
  s2tCharCount_ = t2sCharCount_ = s2tPhraseCount_ = t2sPhraseCount_ = 0;
  s2tMaxPhraseBytes_ = t2sMaxPhraseBytes_ = convPoolBytes_ = 0;
  emojEntries_ = nullptr;
  emojPool_ = nullptr;
  emojCount_ = emojPoolBytes_ = 0;
  latnEntries_ = nullptr;
  latnPool_ = nullptr;
  latnCount_ = latnPoolBytes_ = 0;
}

bool PinyinDict::openFile(const std::string &path, int64_t offset, int64_t length) {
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
  if ((reinterpret_cast<uintptr_t>(regionPtr) % 4) != 0) {
    // Unaligned sub-file offset: copy into 4-byte-aligned owned buffer to avoid unaligned struct UB.
    // All SBZH structs have alignof <= 4, so 4-byte zipaligned APK entries map zero-copy.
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
  ::close(fd);  // POSIX keeps the mmap alive after closing the descriptor.
  if (base == MAP_FAILED) return false;
  const uint8_t *regionPtr = static_cast<const uint8_t *>(base) + delta;
  if ((reinterpret_cast<uintptr_t>(regionPtr) % 4) != 0) {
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

bool PinyinDict::openBuffer(std::vector<uint8_t> bytes) {
  close();
  if (bytes.size() < sizeof(ZhDictHeader)) return false;
  owned_ = std::move(bytes);
  if (!parseMapped(owned_.data(), owned_.size())) {
    close();
    return false;
  }
  return true;
}

bool PinyinDict::verifyChecksum() const {
  if (!valid_ || size_ < sizeof(ZhDictHeader)) return false;
  ZhDictHeader hdr{};
  std::memcpy(&hdr, data_, sizeof(hdr));
  return crc32(data_ + sizeof(ZhDictHeader), size_ - sizeof(ZhDictHeader)) == hdr.crc32;
}

bool PinyinDict::parseMapped(const uint8_t *base, size_t size) {
  if (!base || size < sizeof(ZhDictHeader)) return false;
  ZhDictHeader hdr{};
  std::memcpy(&hdr, base, sizeof(hdr));
  if (std::memcmp(hdr.magic, "SBZH", 4) != 0 || hdr.version != 1) return false;
  if (hdr.fileSize != size || hdr.sectionCount == 0 || hdr.sectionCount > 32) return false;
  const size_t dirBytes = static_cast<size_t>(hdr.sectionCount) * sizeof(SectionDesc);
  if (!spanFits(sizeof(ZhDictHeader), dirBytes, size)) return false;

  data_ = base;
  size_ = size;

  auto findSection = [&](const char tag[4], SectionDesc &out) -> bool {
    for (uint32_t i = 0; i < hdr.sectionCount; ++i) {
      SectionDesc d{};
      std::memcpy(&d, base + sizeof(ZhDictHeader) + i * sizeof(SectionDesc), sizeof(d));
      if (std::memcmp(d.tag, tag, 4) == 0) {
        if ((d.offset % 8) != 0 || !spanFits(d.offset, d.size, size)) return false;
        out = d;
        return true;
      }
    }
    return false;
  };

  SectionDesc sec{};

  // 1. SYLB (required)
  if (!findSection("SYLB", sec)) return false;
  if (sec.count < 2 || sec.count > 1024 || static_cast<size_t>(sec.count) * sizeof(SylEntry) > sec.size) return false;
  syls_ = reinterpret_cast<const SylEntry *>(base + sec.offset);
  sylCount_ = sec.count;
  for (uint32_t i = 0; i < sylCount_; ++i) {
    if (syls_[i].len > 7) return false;
  }

  // 2. CHAR (required)
  if (!findSection("CHAR", sec) || sec.size < sizeof(CharSectionHeader)) return false;
  {
    const auto *h = reinterpret_cast<const CharSectionHeader *>(base + sec.offset);
    if (h->charCount > 65535) return false;
    size_t off = sizeof(CharSectionHeader);
    const size_t cpsBytes = static_cast<size_t>(h->charCount) * sizeof(uint32_t);
    const size_t roffBytes = (static_cast<size_t>(h->charCount) + 1) * sizeof(uint32_t);
    const size_t rsylBytes = static_cast<size_t>(h->readingCount) * sizeof(uint16_t);
    if (!spanFits(off, cpsBytes, sec.size)) return false;
    charCps_ = reinterpret_cast<const uint32_t *>(base + sec.offset + off);
    off += cpsBytes;
    if (!spanFits(off, roffBytes, sec.size)) return false;
    charReadOffs_ = reinterpret_cast<const uint32_t *>(base + sec.offset + off);
    off += roffBytes;
    if (!spanFits(off, rsylBytes, sec.size)) return false;
    charReadSyls_ = reinterpret_cast<const uint16_t *>(base + sec.offset + off);
    charCount_ = h->charCount;
    charReadCount_ = h->readingCount;
    if (charReadOffs_[charCount_] > charReadCount_) return false;
  }

  // 3. WORD (required)
  if (!findSection("WORD", sec) || sec.size < sizeof(WordSectionHeader)) return false;
  {
    const auto *h = reinterpret_cast<const WordSectionHeader *>(base + sec.offset);
    size_t off = sizeof(WordSectionHeader);
    const size_t metaBytes = static_cast<size_t>(h->wordCount) * sizeof(WordMeta);
    const size_t chBytes = static_cast<size_t>(h->totalChars) * sizeof(uint16_t);
    if (!spanFits(off, metaBytes, sec.size)) return false;
    words_ = reinterpret_cast<const WordMeta *>(base + sec.offset + off);
    off += metaBytes;
    if (!spanFits(off, chBytes, sec.size)) return false;
    wordChars_ = reinterpret_cast<const uint16_t *>(base + sec.offset + off);
    wordCount_ = h->wordCount;
    wordTotalChars_ = h->totalChars;
  }

  // 4. TRIE (required)
  if (!findSection("TRIE", sec) || sec.size < sizeof(TrieSectionHeader)) return false;
  {
    const auto *h = reinterpret_cast<const TrieSectionHeader *>(base + sec.offset);
    size_t off = sizeof(TrieSectionHeader);
    const size_t nodeBytes = static_cast<size_t>(h->nodeCount) * sizeof(TrieNode);
    const size_t tgtBytes = static_cast<size_t>(h->edgeCount) * sizeof(uint32_t);
    const size_t sylBytes = static_cast<size_t>(h->edgeCount) * sizeof(uint16_t);
    if (h->nodeCount == 0 || !spanFits(off, nodeBytes, sec.size)) return false;
    trieNodes_ = reinterpret_cast<const TrieNode *>(base + sec.offset + off);
    off += nodeBytes;
    if (!spanFits(off, tgtBytes, sec.size)) return false;
    trieEdgeTarget_ = reinterpret_cast<const uint32_t *>(base + sec.offset + off);
    off += tgtBytes;
    if (!spanFits(off, sylBytes, sec.size)) return false;
    trieEdgeSyl_ = reinterpret_cast<const uint16_t *>(base + sec.offset + off);
    trieNodeCount_ = h->nodeCount;
    trieEdgeCount_ = h->edgeCount;
  }

  // 5. POST (required)
  if (!findSection("POST", sec)) return false;
  if (static_cast<size_t>(sec.count) * sizeof(uint32_t) > sec.size) return false;
  postings_ = reinterpret_cast<const uint32_t *>(base + sec.offset);
  postingCount_ = sec.count;

  // 6. ABBR (optional)
  if (findSection("ABBR", sec) && sec.size >= sizeof(AbbrSectionHeader)) {
    const auto *h = reinterpret_cast<const AbbrSectionHeader *>(base + sec.offset);
    size_t off = sizeof(AbbrSectionHeader);
    const size_t entBytes = static_cast<size_t>(h->keyCount) * sizeof(AbbrEntry);
    const size_t widBytes = static_cast<size_t>(h->wordRefCount) * sizeof(uint32_t);
    if (!spanFits(off, entBytes, sec.size)) return false;
    abbrEntries_ = reinterpret_cast<const AbbrEntry *>(base + sec.offset + off);
    off += entBytes;
    if (!spanFits(off, widBytes, sec.size)) return false;
    abbrWords_ = reinterpret_cast<const uint32_t *>(base + sec.offset + off);
    abbrCount_ = h->keyCount;
    abbrWordCount_ = h->wordRefCount;
  }

  // 7. BIGR (optional)
  if (findSection("BIGR", sec) && sec.size >= sizeof(BigrSectionHeader)) {
    const auto *h = reinterpret_cast<const BigrSectionHeader *>(base + sec.offset);
    if (h->bigramCount > 0 && h->wordCount > 0) {
      if (h->wordCount > (1u << 20)) return false;
      size_t off = sizeof(BigrSectionHeader);
      const size_t offBytes = (static_cast<size_t>(h->wordCount) + 1) * sizeof(uint32_t);
      const size_t entBytes = static_cast<size_t>(h->bigramCount) * sizeof(uint32_t);
      if (!spanFits(off, offBytes, sec.size)) return false;
      bigrOffsets_ = reinterpret_cast<const uint32_t *>(base + sec.offset + off);
      off += offBytes;
      if (!spanFits(off, entBytes, sec.size)) return false;
      bigrEntries_ = reinterpret_cast<const uint32_t *>(base + sec.offset + off);
      bigrWordCount_ = h->wordCount;
      bigrCount_ = h->bigramCount;
      if (bigrOffsets_[bigrWordCount_] > bigrCount_) return false;
    }
  }

  // 8. CONV (optional)
  if (findSection("CONV", sec) && sec.size >= sizeof(ConvSectionHeader)) {
    const auto *h = reinterpret_cast<const ConvSectionHeader *>(base + sec.offset);
    size_t off = sizeof(ConvSectionHeader);
    const size_t s2tC = static_cast<size_t>(h->s2tCharCount) * sizeof(ConvChar);
    const size_t t2sC = static_cast<size_t>(h->t2sCharCount) * sizeof(ConvChar);
    const size_t s2tP = static_cast<size_t>(h->s2tPhraseCount) * sizeof(ConvPhrase);
    const size_t t2sP = static_cast<size_t>(h->t2sPhraseCount) * sizeof(ConvPhrase);
    if (!spanFits(off, s2tC, sec.size)) return false;
    s2tChars_ = reinterpret_cast<const ConvChar *>(base + sec.offset + off);
    off += s2tC;
    if (!spanFits(off, t2sC, sec.size)) return false;
    t2sChars_ = reinterpret_cast<const ConvChar *>(base + sec.offset + off);
    off += t2sC;
    if (!spanFits(off, s2tP, sec.size)) return false;
    s2tPhrases_ = reinterpret_cast<const ConvPhrase *>(base + sec.offset + off);
    off += s2tP;
    if (!spanFits(off, t2sP, sec.size)) return false;
    t2sPhrases_ = reinterpret_cast<const ConvPhrase *>(base + sec.offset + off);
    off += t2sP;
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

  // 9. EMOJ (optional)
  if (findSection("EMOJ", sec) && sec.size >= sizeof(EmojSectionHeader)) {
    const auto *h = reinterpret_cast<const EmojSectionHeader *>(base + sec.offset);
    size_t off = sizeof(EmojSectionHeader);
    const size_t entBytes = static_cast<size_t>(h->entryCount) * sizeof(EmojEntry);
    if (!spanFits(off, entBytes, sec.size)) return false;
    emojEntries_ = reinterpret_cast<const EmojEntry *>(base + sec.offset + off);
    off += entBytes;
    if (!spanFits(off, h->stringPoolBytes, sec.size)) return false;
    emojPool_ = reinterpret_cast<const char *>(base + sec.offset + off);
    emojCount_ = h->entryCount;
    emojPoolBytes_ = h->stringPoolBytes;
  }

  // 10. LATN (optional)
  if (findSection("LATN", sec) && sec.size >= sizeof(LatnSectionHeader)) {
    const auto *h = reinterpret_cast<const LatnSectionHeader *>(base + sec.offset);
    size_t off = sizeof(LatnSectionHeader);
    const size_t entBytes = static_cast<size_t>(h->entryCount) * sizeof(LatnEntry);
    if (!spanFits(off, entBytes, sec.size)) return false;
    latnEntries_ = reinterpret_cast<const LatnEntry *>(base + sec.offset + off);
    off += entBytes;
    if (!spanFits(off, h->stringPoolBytes, sec.size)) return false;
    latnPool_ = reinterpret_cast<const char *>(base + sec.offset + off);
    latnCount_ = h->entryCount;
    latnPoolBytes_ = h->stringPoolBytes;
  }

  valid_ = true;
  return true;
}

uint16_t PinyinDict::findSyllable(std::string_view s) const {
  if (!valid_ || s.empty() || s.size() > 7) return 0;
  std::string norm = normalizeSyllableAlias(s);
  uint32_t lo = 1, hi = sylCount_;
  while (lo < hi) {
    uint32_t mid = lo + (hi - lo) / 2;
    std::string_view cur(syls_[mid].text, syls_[mid].len);
    if (cur < norm) lo = mid + 1;
    else hi = mid;
  }
  if (lo < sylCount_ && std::string_view(syls_[lo].text, syls_[lo].len) == norm) return static_cast<uint16_t>(lo);
  return 0;
}

std::pair<uint16_t, uint16_t> PinyinDict::syllablePrefixRange(std::string_view prefix) const {
  if (!valid_ || prefix.empty() || prefix.size() > 7) return {1, 0};
  std::string norm = normalizeSyllableAlias(prefix);
  // Lower bound: first syllable >= norm
  uint32_t lo = 1, hi = sylCount_;
  while (lo < hi) {
    uint32_t mid = lo + (hi - lo) / 2;
    if (std::string_view(syls_[mid].text, syls_[mid].len) < norm) lo = mid + 1;
    else hi = mid;
  }
  uint32_t start = lo;
  // Upper bound: first syllable not starting with norm
  std::string upper = norm;
  upper.back() = static_cast<char>(upper.back() + 1);
  lo = start;
  hi = sylCount_;
  while (lo < hi) {
    uint32_t mid = lo + (hi - lo) / 2;
    if (std::string_view(syls_[mid].text, syls_[mid].len) < upper) lo = mid + 1;
    else hi = mid;
  }
  if (start >= lo) return {1, 0};
  return {static_cast<uint16_t>(start), static_cast<uint16_t>(lo - 1)};
}

std::span<const uint16_t> PinyinDict::charReadingIds(char32_t cp) const {
  if (!valid_ || charCount_ == 0) return {};
  const uint32_t key = static_cast<uint32_t>(cp);
  const uint32_t *it = std::lower_bound(charCps_, charCps_ + charCount_, key);
  if (it == charCps_ + charCount_ || *it != key) return {};
  const size_t idx = static_cast<size_t>(it - charCps_);
  const uint32_t from = charReadOffs_[idx];
  const uint32_t to = charReadOffs_[idx + 1];
  if (from > to || to > charReadCount_) return {};
  return {charReadSyls_ + from, to - from};
}

std::vector<std::string> PinyinDict::charReadings(char32_t cp) const {
  std::vector<std::string> out;
  for (uint16_t sid : charReadingIds(cp)) {
    if (sid > 0 && sid < sylCount_) out.emplace_back(syls_[sid].text, syls_[sid].len);
  }
  return out;
}

std::string PinyinDict::wordText(uint32_t wordId) const {
  if (!valid_ || wordId >= wordCount_) return {};
  const WordMeta &m = words_[wordId];
  if (static_cast<size_t>(m.charOffset) + m.charLen > wordTotalChars_) return {};
  std::string out;
  out.reserve(static_cast<size_t>(m.charLen) * 3);
  for (uint16_t i = 0; i < m.charLen; ++i) {
    const uint16_t cid = wordChars_[m.charOffset + i];
    if (cid < charCount_) appendUtf8(charCps_[cid], out);
  }
  return out;
}

uint32_t PinyinDict::findWordId(std::span<const char32_t> cps) const {
  if (!valid_ || cps.empty() || cps.size() > 4 || charCount_ == 0 || wordCount_ == 0 || trieNodeCount_ == 0) {
    return UINT32_MAX;
  }
  const size_t len = cps.size();
  std::array<uint16_t, 4> charIds{};
  std::array<std::span<const uint16_t>, 4> readings{};
  for (size_t i = 0; i < len; ++i) {
    const uint32_t key = static_cast<uint32_t>(cps[i]);
    const uint32_t *it = std::lower_bound(charCps_, charCps_ + charCount_, key);
    if (it == charCps_ + charCount_ || *it != key) return UINT32_MAX;
    const size_t idx = static_cast<size_t>(it - charCps_);
    if (idx > 0xFFFFu) return UINT32_MAX;
    const uint32_t from = charReadOffs_[idx];
    const uint32_t to = charReadOffs_[idx + 1];
    if (from >= to || to > charReadCount_) return UINT32_MAX;
    charIds[i] = static_cast<uint16_t>(idx);
    readings[i] = {charReadSyls_ + from, to - from};
  }

  int steps = 0;
  constexpr int kMaxDfsSteps = 64;
  auto dfs = [&](auto &self, uint32_t nodeIdx, size_t depth) -> uint32_t {
    if (steps >= kMaxDfsSteps) return UINT32_MAX;
    for (uint16_t sid : readings[depth]) {
      if (++steps > kMaxDfsSteps) return UINT32_MAX;
      uint32_t target = 0;
      if (!trieStep(nodeIdx, sid, target)) continue;
      if (depth + 1 == len) {
        for (uint32_t packed : postingsFor(target)) {
          const uint32_t wid = postingWordId(packed);
          if (wid >= wordCount_) continue;
          const WordMeta &m = words_[wid];
          if (m.charLen != len || static_cast<size_t>(m.charOffset) + len > wordTotalChars_) continue;
          bool match = true;
          for (size_t k = 0; k < len; ++k) {
            if (wordChars_[m.charOffset + k] != charIds[k]) {
              match = false;
              break;
            }
          }
          if (match) return wid;
        }
      } else if (!(target & kTrieLeafBit)) {
        const uint32_t wid = self(self, target, depth + 1);
        if (wid != UINT32_MAX) return wid;
      }
    }
    return UINT32_MAX;
  };
  return dfs(dfs, 0, 0);
}

uint32_t PinyinDict::resolveTrailingWordId(std::string_view simplifiedContext) const {
  if (!valid_ || simplifiedContext.empty() || bigrCount_ == 0) return UINT32_MAX;
  // Slice up to the last 32 bytes cleanly at a UTF-8 lead byte (4 Han chars <= 16 bytes).
  size_t start = simplifiedContext.size() > 32 ? (simplifiedContext.size() - 32) : 0;
  while (start < simplifiedContext.size() && (static_cast<unsigned char>(simplifiedContext[start]) & 0xC0u) == 0x80u) {
    ++start;
  }
  const auto cps = utf8Codepoints(simplifiedContext.substr(start));
  if (cps.empty()) return UINT32_MAX;

  std::array<char32_t, 4> trailing{};
  size_t count = 0;
  for (size_t i = cps.size(); i-- > 0 && count < 4;) {
    if (!isHan(cps[i])) break;
    trailing[count++] = cps[i];
  }
  if (count == 0) return UINT32_MAX;
  std::reverse(trailing.begin(), trailing.begin() + static_cast<ptrdiff_t>(count));

  for (size_t len = count; len >= 1; --len) {
    const uint32_t wid = findWordId(std::span<const char32_t>(trailing.data() + (count - len), len));
    if (wid != UINT32_MAX) {
      if (hasBigrams(wid)) return wid;
      // Don't split a known 2-char word without bigrams into its final single character.
      if (len == 2) break;
    }
  }
  return UINT32_MAX;
}

bool PinyinDict::trieStep(uint32_t nodeIdx, uint16_t sylId, uint32_t &outTarget) const {
  if (!valid_ || nodeIdx >= trieNodeCount_) return false;
  const TrieNode &node = trieNodes_[nodeIdx];
  if (static_cast<size_t>(node.childStart) + node.childCount > trieEdgeCount_) return false;
  const uint16_t *begin = trieEdgeSyl_ + node.childStart;
  size_t lo = 0, hi = node.childCount;
  while (lo < hi) {
    size_t mid = lo + (hi - lo) / 2;
    if (begin[mid] < sylId) lo = mid + 1;
    else hi = mid;
  }
  if (lo < node.childCount && begin[lo] == sylId) {
    outTarget = trieEdgeTarget_[node.childStart + lo];
    return true;
  }
  return false;
}

std::span<const uint32_t> PinyinDict::postingsFor(uint32_t target) const {
  if (!valid_) return {};
  if (target & kTrieLeafBit) {
    const uint32_t pidx = target & ~kTrieLeafBit;
    if (pidx >= postingCount_) return {};
    return {postings_ + pidx, 1};
  }
  if (target >= trieNodeCount_) return {};
  const TrieNode &node = trieNodes_[target];
  if (static_cast<size_t>(node.postStart) + node.postCount > postingCount_) return {};
  return {postings_ + node.postStart, node.postCount};
}

std::span<const uint32_t> PinyinDict::abbrLookup(uint32_t abbrKey) const {
  if (!valid_ || abbrCount_ == 0) return {};
  size_t lo = 0, hi = abbrCount_;
  while (lo < hi) {
    size_t mid = lo + (hi - lo) / 2;
    if (abbrEntries_[mid].key < abbrKey) lo = mid + 1;
    else hi = mid;
  }
  if (lo >= abbrCount_ || abbrEntries_[lo].key != abbrKey) return {};
  const AbbrEntry &e = abbrEntries_[lo];
  if (static_cast<size_t>(e.refStart) + e.refCount > abbrWordCount_) return {};
  return {abbrWords_ + e.refStart, e.refCount};
}

bool PinyinDict::hasBigrams(uint32_t prevWordId) const {
  if (!valid_ || bigrCount_ == 0 || prevWordId >= bigrWordCount_) return false;
  const uint32_t from = bigrOffsets_[prevWordId];
  const uint32_t to = bigrOffsets_[prevWordId + 1];
  return from < to && to <= bigrCount_;
}

std::optional<float> PinyinDict::bigramLogProb(uint32_t prevWordId, uint32_t nextWordId) const {
  if (!valid_ || bigrCount_ == 0 || prevWordId >= bigrWordCount_) return std::nullopt;
  const uint32_t from = bigrOffsets_[prevWordId];
  const uint32_t to = bigrOffsets_[prevWordId + 1];
  if (from >= to || to > bigrCount_) return std::nullopt;
  uint32_t lo = from, hi = to;
  while (lo < hi) {
    uint32_t mid = lo + (hi - lo) / 2;
    const uint32_t wid = bigrEntries_[mid] & 0xFFFFFu;
    if (wid < nextWordId) lo = mid + 1;
    else hi = mid;
  }
  if (lo < to && (bigrEntries_[lo] & 0xFFFFFu) == nextWordId) {
    return -static_cast<float>(bigrEntries_[lo] >> 20) / 64.0f;
  }
  return std::nullopt;
}

std::string PinyinDict::convertOpenCC(std::string_view s, const ConvChar *chars, uint32_t charCount,
                                      const ConvPhrase *phrases, uint32_t phraseCount,
                                      uint32_t maxPhraseBytes) const {
  if (!valid_ || s.empty() || (charCount == 0 && phraseCount == 0)) return std::string(s);
  auto findPhrase = [&](std::string_view key) -> std::optional<std::string_view> {
    if (phraseCount == 0) return std::nullopt;
    uint32_t lo = 0, hi = phraseCount;
    while (lo < hi) {
      uint32_t mid = lo + (hi - lo) / 2;
      const ConvPhrase &p = phrases[mid];
      if (static_cast<size_t>(p.keyOff) + p.keyLen > convPoolBytes_) return std::nullopt;
      std::string_view cur(convPool_ + p.keyOff, p.keyLen);
      if (cur < key) lo = mid + 1;
      else hi = mid;
    }
    if (lo < phraseCount) {
      const ConvPhrase &p = phrases[lo];
      if (static_cast<size_t>(p.keyOff) + p.keyLen <= convPoolBytes_ &&
          static_cast<size_t>(p.valOff) + p.valLen <= convPoolBytes_ &&
          std::string_view(convPool_ + p.keyOff, p.keyLen) == key) {
        return std::string_view(convPool_ + p.valOff, p.valLen);
      }
    }
    return std::nullopt;
  };

  auto findChar = [&](char32_t cp) -> char32_t {
    if (charCount == 0) return cp;
    uint32_t lo = 0, hi = charCount;
    const uint32_t key = static_cast<uint32_t>(cp);
    while (lo < hi) {
      uint32_t mid = lo + (hi - lo) / 2;
      if (chars[mid].src < key) lo = mid + 1;
      else hi = mid;
    }
    if (lo < charCount && chars[lo].src == key) return static_cast<char32_t>(chars[lo].dst);
    return cp;
  };

  // Precompute UTF-8 codepoint byte boundaries for fast longest-match phrase slicing
  std::vector<size_t> bounds;
  bounds.reserve(s.size() / 2 + 2);
  for (size_t pos = 0; pos < s.size();) {
    bounds.push_back(pos);
    nextCodepoint(s, pos);
  }
  bounds.push_back(s.size());

  std::string out;
  out.reserve(s.size());
  const size_t nChars = bounds.size() - 1;
  for (size_t i = 0; i < nChars;) {
    bool matched = false;
    if (phraseCount > 0 && maxPhraseBytes > 0) {
      // Find longest slice starting at i within maxPhraseBytes (at least 2 chars)
      size_t maxEnd = i + 1;
      while (maxEnd < nChars && (bounds[maxEnd + 1] - bounds[i]) <= maxPhraseBytes) ++maxEnd;
      for (size_t j = maxEnd; j >= i + 2; --j) {
        std::string_view sub = s.substr(bounds[i], bounds[j] - bounds[i]);
        if (auto rep = findPhrase(sub)) {
          out.append(*rep);
          i = j;
          matched = true;
          break;
        }
      }
    }
    if (!matched) {
      size_t pos = bounds[i];
      const char32_t cp = nextCodepoint(s, pos);
      appendUtf8(findChar(cp), out);
      ++i;
    }
  }
  return out;
}

std::string PinyinDict::toTraditional(std::string_view s) const {
  return convertOpenCC(s, s2tChars_, s2tCharCount_, s2tPhrases_, s2tPhraseCount_, s2tMaxPhraseBytes_);
}

std::string PinyinDict::toSimplified(std::string_view s) const {
  return convertOpenCC(s, t2sChars_, t2sCharCount_, t2sPhrases_, t2sPhraseCount_, t2sMaxPhraseBytes_);
}

std::vector<std::string> PinyinDict::lookupEmoji(std::string_view hanWord) const {
  std::vector<std::string> out;
  if (!valid_ || emojCount_ == 0 || hanWord.empty()) return out;
  uint32_t lo = 0, hi = emojCount_;
  while (lo < hi) {
    uint32_t mid = lo + (hi - lo) / 2;
    const EmojEntry &e = emojEntries_[mid];
    if (static_cast<size_t>(e.keyOff) + e.keyLen > emojPoolBytes_) return out;
    if (std::string_view(emojPool_ + e.keyOff, e.keyLen) < hanWord) lo = mid + 1;
    else hi = mid;
  }
  if (lo >= emojCount_) return out;
  const EmojEntry &e = emojEntries_[lo];
  if (static_cast<size_t>(e.keyOff) + e.keyLen > emojPoolBytes_ ||
      static_cast<size_t>(e.valOff) + e.valLen > emojPoolBytes_)
    return out;
  if (std::string_view(emojPool_ + e.keyOff, e.keyLen) != hanWord) return out;
  std::string_view val(emojPool_ + e.valOff, e.valLen);
  size_t pos = 0;
  while (pos < val.size()) {
    size_t sep = val.find('\x1f', pos);
    if (sep == std::string_view::npos) sep = val.size();
    if (sep > pos) out.emplace_back(val.substr(pos, sep - pos));
    pos = sep + 1;
  }
  return out;
}

std::vector<LatinMatch> PinyinDict::lookupLatin(std::string_view lowerAscii) const {
  std::vector<LatinMatch> out;
  if (!valid_ || latnCount_ == 0 || lowerAscii.empty()) return out;
  uint32_t lo = 0, hi = latnCount_;
  while (lo < hi) {
    uint32_t mid = lo + (hi - lo) / 2;
    const LatnEntry &e = latnEntries_[mid];
    if (static_cast<size_t>(e.keyOff) + e.keyLen > latnPoolBytes_) return out;
    if (std::string_view(latnPool_ + e.keyOff, e.keyLen) < lowerAscii) lo = mid + 1;
    else hi = mid;
  }
  for (uint32_t i = lo; i < latnCount_; ++i) {
    const LatnEntry &e = latnEntries_[i];
    if (static_cast<size_t>(e.keyOff) + e.keyLen > latnPoolBytes_ ||
        static_cast<size_t>(e.valOff) + e.valLen > latnPoolBytes_)
      break;
    if (std::string_view(latnPool_ + e.keyOff, e.keyLen) != lowerAscii) break;
    out.push_back({std::string_view(latnPool_ + e.valOff, e.valLen), static_cast<float>(e.scoreQ8) / 256.0f, e.kind});
  }
  return out;
}

}  // namespace sebtype::pinyin
