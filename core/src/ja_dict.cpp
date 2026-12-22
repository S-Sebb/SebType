// SebType core: mmapped binary Japanese lexicon reader (ja.dict, SBJA v1). Apache-2.0, SebType.
#include "ja_dict.h"

#include <algorithm>
#include <array>
#include <bit>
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

namespace sebtype::ja {

// --- UTF-8 & Japanese character utilities ---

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

size_t utf8CharCount(std::string_view s) {
  size_t n = 0;
  for (unsigned char c : s) n += (c & 0xC0) != 0x80;
  return n;
}

int utf8ByteOffset(std::string_view s, size_t chars) {
  size_t pos = 0;
  for (size_t i = 0; i < chars && pos < s.size(); ++i) {
    (void)nextCodepoint(s, pos);
  }
  return static_cast<int>(pos);
}

bool isHiragana(char32_t cp) { return cp >= 0x3041 && cp <= 0x3096; }
bool isKatakana(char32_t cp) { return cp >= 0x30A1 && cp <= 0x30F6; }
bool isKanji(char32_t cp) {
  return (cp >= 0x4E00 && cp <= 0x9FFF) || (cp >= 0x3400 && cp <= 0x4DBF) || (cp >= 0x20000 && cp <= 0x3134F) ||
         cp == 0x3005;
}

bool isKatakanaText(std::string_view s) {
  if (s.empty()) return false;
  bool hasKana = false;
  for (size_t pos = 0; pos < s.size();) {
    const char32_t cp = nextCodepoint(s, pos);
    if (isKatakana(cp) || (cp >= 0x30F7 && cp <= 0x30FA)) {
      hasKana = true;
    } else if (cp == 0x30FB || cp == 0x30FC || cp == 0x30FD || cp == 0x30FE) {
      // ・, ー, ヽ, ヾ
    } else {
      return false;
    }
  }
  return hasKana;
}

bool hasKanaText(std::string_view s) {
  for (size_t pos = 0; pos < s.size();) {
    const char32_t cp = nextCodepoint(s, pos);
    if (isHiragana(cp) || isKatakana(cp) || (cp >= 0x30F7 && cp <= 0x30FA)) return true;
  }
  return false;
}

std::string hiraganaToKatakana(std::string_view s) {
  std::string out;
  out.reserve(s.size());
  for (size_t pos = 0; pos < s.size();) {
    char32_t cp = nextCodepoint(s, pos);
    if (cp >= 0x3041 && cp <= 0x3096) cp += 0x60;
    appendUtf8(cp, out);
  }
  return out;
}

std::string katakanaToHiragana(std::string_view s) {
  std::string out;
  out.reserve(s.size());
  for (size_t pos = 0; pos < s.size();) {
    char32_t cp = nextCodepoint(s, pos);
    if (cp >= 0x30A1 && cp <= 0x30F6) cp -= 0x60;
    appendUtf8(cp, out);
  }
  return out;
}

std::string toHalfWidthKatakana(std::string_view s) {
  // Maps U+30A1 (ァ) .. U+30F6 (ヶ) to half-width katakana (with dakuten ﾞ / handakuten ﾟ).
  static constexpr const char *kHalf[86] = {
      "ｧ",  "ｱ",  "ｨ",  "ｲ",  "ｩ",  "ｳ",  "ｪ",  "ｴ",  "ｫ",  "ｵ",  // ァ-オ
      "ｶ",  "ｶﾞ", "ｷ",  "ｷﾞ", "ｸ",  "ｸﾞ", "ｹ",  "ｹﾞ", "ｺ",  "ｺﾞ", // カ-ゴ
      "ｻ",  "ｻﾞ", "ｼ",  "ｼﾞ", "ｽ",  "ｽﾞ", "ｾ",  "ｾﾞ", "ｿ",  "ｿﾞ", // サ-ゾ
      "ﾀ",  "ﾀﾞ", "ﾁ",  "ﾁﾞ", "ｯ",  "ﾂ",  "ﾂﾞ", "ﾃ",  "ﾃﾞ", "ﾄ",  "ﾄﾞ", // タ-ド
      "ﾅ",  "ﾆ",  "ﾇ",  "ﾈ",  "ﾉ",                                // ナ-ノ
      "ﾊ",  "ﾊﾞ", "ﾊﾟ", "ﾋ",  "ﾋﾞ", "ﾋﾟ", "ﾌ",  "ﾌﾞ", "ﾌﾟ",       // ハ-プ
      "ﾍ",  "ﾍﾞ", "ﾍﾟ", "ﾎ",  "ﾎﾞ", "ﾎﾟ",                         // ヘ-ポ
      "ﾏ",  "ﾐ",  "ﾑ",  "ﾒ",  "ﾓ",                                // マ-モ
      "ｬ",  "ﾔ",  "ｭ",  "ﾕ",  "ｮ",  "ﾖ",                          // ャ-ヨ
      "ﾗ",  "ﾘ",  "ﾙ",  "ﾚ",  "ﾛ",                                // ラ-ロ
      "ﾜ",  "ﾜ",  "ｲ",  "ｴ",  "ｦ",  "ﾝ",                          // ヮ-ン
      "ｳﾞ", "ｶ",  "ｹ",                                            // ヴ ヵ ヶ
  };
  std::string out;
  out.reserve(s.size());
  for (size_t pos = 0; pos < s.size();) {
    char32_t cp = nextCodepoint(s, pos);
    if (cp >= 0x3041 && cp <= 0x3096) cp += 0x60;  // hiragana -> katakana first
    if (cp >= 0x30A1 && cp <= 0x30F6) {
      out += kHalf[cp - 0x30A1];
    } else if (cp == 0x30FC) {
      out += "ｰ";
    } else if (cp == 0x3001) {
      out += "､";
    } else if (cp == 0x3002) {
      out += "｡";
    } else if (cp == 0x300C) {
      out += "｢";
    } else if (cp == 0x300D) {
      out += "｣";
    } else if (cp == 0x30FB) {
      out += "･";
    } else if (cp == 0x3000) {
      out.push_back(' ');
    } else if (cp >= 0xFF01 && cp <= 0xFF5E) {
      out.push_back(static_cast<char>(cp - 0xFF01 + 0x21));
    } else {
      appendUtf8(cp, out);
    }
  }
  return out;
}

std::string toFullWidthAscii(std::string_view s) {
  std::string out;
  out.reserve(s.size() * 3);
  for (size_t pos = 0; pos < s.size();) {
    char32_t cp = nextCodepoint(s, pos);
    if (cp == ' ') {
      appendUtf8(0x3000, out);
    } else if (cp >= 0x21 && cp <= 0x7E) {
      appendUtf8(cp - 0x21 + 0xFF01, out);
    } else {
      appendUtf8(cp, out);
    }
  }
  return out;
}

std::string toHalfWidthAscii(std::string_view s) {
  std::string out;
  out.reserve(s.size());
  for (size_t pos = 0; pos < s.size();) {
    char32_t cp = nextCodepoint(s, pos);
    if (cp == 0x3000) {
      out.push_back(' ');
    } else if (cp >= 0xFF01 && cp <= 0xFF5E) {
      out.push_back(static_cast<char>(cp - 0xFF01 + 0x21));
    } else {
      appendUtf8(cp, out);
    }
  }
  return out;
}

uint8_t charToKanaId(char32_t cp) {
  if (cp >= 0x30A1 && cp <= 0x30F6) cp -= 0x60;
  if (cp >= 0x3041 && cp <= 0x3096) return static_cast<uint8_t>((cp - 0x3041) + 1);
  if (cp == 0x30FC) return 87;
  if (cp == 0x30FB) return 88;
  if (cp == 0x3001) return 89;
  if (cp == 0x3002) return 90;
  if (cp == 0x300C) return 91;
  if (cp == 0x300D) return 92;
  if (cp == 0x301C) return 93;
  if (cp == 0xFF01) return 94;
  if (cp == 0xFF1F) return 95;
  if (cp == 0x3005) return 96;
  if (cp >= 0x20 && cp <= 0x7E) {
    if (cp >= 'A' && cp <= 'Z') cp += 32;
    return static_cast<uint8_t>(97 + (cp - 0x20));
  }
  return 0;
}

bool encodeReading(std::string_view reading, std::vector<uint8_t> &out) {
  out.clear();
  if (reading.empty()) return false;
  out.reserve(reading.size());
  for (size_t pos = 0; pos < reading.size();) {
    const char32_t cp = nextCodepoint(reading, pos);
    const uint8_t kid = charToKanaId(cp);
    if (kid == 0) return false;
    out.push_back(kid);
  }
  return !out.empty();
}

// --- IEEE CRC-32 ---

uint32_t crc32Update(uint32_t crc, const uint8_t *data, size_t len) {
  static const auto kTable = [] {
    std::array<uint32_t, 256> t{};
    for (uint32_t i = 0; i < 256; ++i) {
      uint32_t c = i;
      for (int k = 0; k < 8; ++k) c = (c & 1) ? (0xEDB88320u ^ (c >> 1)) : (c >> 1);
      t[i] = c;
    }
    return t;
  }();
  uint32_t c = crc ^ 0xFFFFFFFFu;
  for (size_t i = 0; i < len; ++i) c = kTable[(c ^ data[i]) & 0xFFu] ^ (c >> 8);
  return c ^ 0xFFFFFFFFu;
}

uint32_t crc32(const uint8_t *data, size_t len) { return crc32Update(0, data, len); }

// --- JaDict lifecycle & mmap ---

JaDict::~JaDict() { close(); }

void JaDict::close() {
  valid_ = false;
  data_ = nullptr;
  size_ = 0;
  owned_.clear();
#ifdef _WIN32
  if (mapBase_) UnmapViewOfFile(mapBase_);
  if (mapHandle_) CloseHandle(static_cast<HANDLE>(mapHandle_));
  if (fileHandle_) CloseHandle(static_cast<HANDLE>(fileHandle_));
  mapBase_ = nullptr;
  mapHandle_ = nullptr;
  fileHandle_ = nullptr;
  mapSize_ = 0;
#else
  if (mapBase_ && mapSize_ > 0) munmap(mapBase_, mapSize_);
  mapBase_ = nullptr;
  mapSize_ = 0;
#endif
  trieNodes_ = nullptr;
  trieEdgeTarget_ = nullptr;
  trieEdgeKey_ = nullptr;
  trieNodeCount_ = 0;
  trieEdgeCount_ = 0;
  postings_ = nullptr;
  postingCount_ = 0;
  entries_ = nullptr;
  entryCount_ = 0;
  strPool_ = nullptr;
  strPoolBytes_ = 0;
  connPosCount_ = 0;
  connWordsPerRow_ = 0;
  connBlocksPerRow_ = 0;
  connNonModeCount_ = 0;
  connResolution_ = 64;
  connRowMode_ = nullptr;
  connRowValStart_ = nullptr;
  connRowBlockRank_ = nullptr;
  connBits_ = nullptr;
  connValues_ = nullptr;
  bigrPrevs_ = nullptr;
  bigrTargets_ = nullptr;
  bigrPrevCount_ = 0;
  bigrCount_ = 0;
  bndsPosCount_ = 0;
  bndsRClasses_ = 0;
  bndsLClasses_ = 0;
  bndsBitBytes_ = 0;
  bndsPrefixPen_ = nullptr;
  bndsSuffixPen_ = nullptr;
  bndsRidMap_ = nullptr;
  bndsLidMap_ = nullptr;
  bndsBits_ = nullptr;
  sufxEntries_ = nullptr;
  sufxPool_ = nullptr;
  sufxCount_ = 0;
  sufxPoolBytes_ = 0;
  rcorEntries_ = nullptr;
  rcorPool_ = nullptr;
  rcorCount_ = 0;
  rcorPoolBytes_ = 0;
  romaRules_ = nullptr;
  romaPool_ = nullptr;
  romaCount_ = 0;
  romaPoolBytes_ = 0;
  sknjReadings_ = nullptr;
  sknjVariants_ = nullptr;
  sknjPool_ = nullptr;
  sknjReadingCount_ = 0;
  sknjVariantCount_ = 0;
  sknjPoolBytes_ = 0;
  symbEntries_ = nullptr;
  symbPool_ = nullptr;
  symbCount_ = 0;
  symbPoolBytes_ = 0;
  usrpEntries_ = nullptr;
  usrpCount_ = 0;
}

bool JaDict::openBuffer(std::vector<uint8_t> bytes) {
  close();
  owned_ = std::move(bytes);
  if (owned_.empty()) return false;
  if (!parseMapped(owned_.data(), owned_.size())) {
    close();
    return false;
  }
  return true;
}

bool JaDict::openFile(const std::string &path, int64_t offset, int64_t length) {
  close();
  if (path.empty() || offset < 0 || length < 0) return false;
#ifdef _WIN32
  std::wstring wpath;
  int wlen = MultiByteToWideChar(CP_UTF8, 0, path.c_str(), static_cast<int>(path.size()), nullptr, 0);
  if (wlen <= 0) return false;
  wpath.resize(static_cast<size_t>(wlen));
  MultiByteToWideChar(CP_UTF8, 0, path.c_str(), static_cast<int>(path.size()), wpath.data(), wlen);
  HANDLE fh = CreateFileW(wpath.c_str(), GENERIC_READ, FILE_SHARE_READ, nullptr, OPEN_EXISTING,
                          FILE_ATTRIBUTE_NORMAL, nullptr);
  if (fh == INVALID_HANDLE_VALUE) return false;
  LARGE_INTEGER fsize{};
  if (!GetFileSizeEx(fh, &fsize) || fsize.QuadPart <= 0) {
    CloseHandle(fh);
    return false;
  }
  const int64_t total = fsize.QuadPart;
  const int64_t len = length > 0 ? length : (total - offset);
  if (len <= 0 || offset > total || len > total - offset) {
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
  const int64_t gran = si.dwAllocationGranularity ? si.dwAllocationGranularity : 65536;
  const int64_t alignedOff = (offset / gran) * gran;
  const size_t delta = static_cast<size_t>(offset - alignedOff);
  const size_t mapLen = delta + static_cast<size_t>(len);
  void *base = MapViewOfFile(mh, FILE_MAP_READ, static_cast<DWORD>(static_cast<uint64_t>(alignedOff) >> 32),
                             static_cast<DWORD>(alignedOff & 0xFFFFFFFFull), mapLen);
  if (!base) {
    CloseHandle(mh);
    CloseHandle(fh);
    return false;
  }
  const uint8_t *viewPtr = static_cast<const uint8_t *>(base) + delta;
  if ((reinterpret_cast<uintptr_t>(viewPtr) % 4) != 0) {
    // Subrange offset is not 4-byte aligned: copy into aligned heap storage so typed struct reads
    // never trigger UB. All SBJA structs have alignof <= 4 (connBits_ uses memcpy), so 4-byte
    // zipaligned APK entries map zero-copy without copying the 20 MB dictionary into heap.
    std::vector<uint8_t> aligned(viewPtr, viewPtr + static_cast<size_t>(len));
    UnmapViewOfFile(base);
    CloseHandle(mh);
    CloseHandle(fh);
    return openBuffer(std::move(aligned));
  }
  fileHandle_ = fh;
  mapHandle_ = mh;
  mapBase_ = base;
  mapSize_ = mapLen;
  if (!parseMapped(viewPtr, static_cast<size_t>(len))) {
    close();
    return false;
  }
  return true;
#else
  const int fd = ::open(path.c_str(), O_RDONLY);
  if (fd < 0) return false;
  struct stat st{};
  if (::fstat(fd, &st) != 0 || st.st_size <= 0) {
    ::close(fd);
    return false;
  }
  const int64_t total = static_cast<int64_t>(st.st_size);
  const int64_t len = length > 0 ? length : (total - offset);
  if (len <= 0 || offset > total || len > total - offset) {
    ::close(fd);
    return false;
  }
  const long pageSize = ::sysconf(_SC_PAGESIZE);
  const int64_t page = pageSize > 0 ? pageSize : 4096;
  const int64_t alignedOff = (offset / page) * page;
  const size_t delta = static_cast<size_t>(offset - alignedOff);
  const size_t mapLen = delta + static_cast<size_t>(len);
  void *base = ::mmap(nullptr, mapLen, PROT_READ, MAP_PRIVATE, fd, static_cast<off_t>(alignedOff));
  ::close(fd);
  if (base == MAP_FAILED) return false;
  const uint8_t *viewPtr = static_cast<const uint8_t *>(base) + delta;
  if ((reinterpret_cast<uintptr_t>(viewPtr) % 4) != 0) {
    std::vector<uint8_t> aligned(viewPtr, viewPtr + static_cast<size_t>(len));
    ::munmap(base, mapLen);
    return openBuffer(std::move(aligned));
  }
  mapBase_ = base;
  mapSize_ = mapLen;
  if (!parseMapped(viewPtr, static_cast<size_t>(len))) {
    close();
    return false;
  }
  return true;
#endif
}

bool JaDict::verifyChecksum() const {
  if (!data_ || size_ < sizeof(JaDictHeader)) return false;
  JaDictHeader hdr{};
  std::memcpy(&hdr, data_, sizeof(hdr));
  if (hdr.fileSize != size_) return false;
  std::array<uint8_t, sizeof(JaDictHeader)> hdrCopy{};
  std::memcpy(hdrCopy.data(), data_, sizeof(hdr));
  std::memset(hdrCopy.data() + 16, 0, 4);
  uint32_t c = crc32Update(0, hdrCopy.data(), hdrCopy.size());
  c = crc32Update(c, data_ + sizeof(JaDictHeader), size_ - sizeof(JaDictHeader));
  return c == hdr.crc32;
}

void JaDict::warm() const {
  if (!valid_ || !data_ || size_ == 0) return;
  volatile uint8_t sink = 0;
  // Touch every 4 KB page across TRIE, ENTR, CONN, BNDS, ROMA so first-key latency is flat.
  for (size_t off = 0; off < size_; off += 4096) sink ^= data_[off];
  (void)sink;
}

bool JaDict::parseMapped(const uint8_t *base, size_t size) {
  if (!base || size < sizeof(JaDictHeader)) return false;
  if ((reinterpret_cast<uintptr_t>(base) % 4) != 0) return false;
  JaDictHeader hdr{};
  std::memcpy(&hdr, base, sizeof(hdr));
  if (std::memcmp(hdr.magic, "SBJA", 4) != 0) return false;
  if (hdr.version != kJaDictVersion) return false;
  if (hdr.fileSize != size) return false;
  if (hdr.sectionCount > 64) return false;
  const size_t tableEnd = sizeof(JaDictHeader) + static_cast<size_t>(hdr.sectionCount) * sizeof(SectionDesc);
  if (tableEnd > size) return false;

  data_ = base;
  size_ = size;

  auto tagEq = [](const char tag[4], const char *want) { return std::memcmp(tag, want, 4) == 0; };

  const auto *descs = reinterpret_cast<const SectionDesc *>(base + sizeof(JaDictHeader));
  bool hasTrie = false, hasPost = false, hasEntr = false, hasStrp = false;

  for (uint32_t i = 0; i < hdr.sectionCount; ++i) {
    const SectionDesc &d = descs[i];
    if (d.offset % 8 != 0) return false;
    if (d.offset > size || d.size > size - d.offset) return false;
    const uint8_t *sec = base + d.offset;
    const size_t secSize = d.size;

    if (tagEq(d.tag, "TRIE")) {
      if (secSize < sizeof(TrieHeader)) return false;
      TrieHeader th{};
      std::memcpy(&th, sec, sizeof(th));
      const size_t nodesOff = sizeof(TrieHeader);
      const size_t nodesBytes = static_cast<size_t>(th.nodeCount) * sizeof(TrieNode);
      const size_t targetsOff = nodesOff + nodesBytes;
      const size_t targetsBytes = static_cast<size_t>(th.edgeCount) * sizeof(uint32_t);
      const size_t keysOff = targetsOff + targetsBytes;
      const size_t keysBytes = static_cast<size_t>(th.edgeCount);
      if (nodesBytes / sizeof(TrieNode) != th.nodeCount || targetsBytes / sizeof(uint32_t) != th.edgeCount)
        return false;
      if (keysOff + keysBytes > secSize) return false;
      trieNodeCount_ = th.nodeCount;
      trieEdgeCount_ = th.edgeCount;
      trieNodes_ = reinterpret_cast<const TrieNode *>(sec + nodesOff);
      trieEdgeTarget_ = reinterpret_cast<const uint32_t *>(sec + targetsOff);
      trieEdgeKey_ = sec + keysOff;
      hasTrie = true;
    } else if (tagEq(d.tag, "POST")) {
      if (secSize % sizeof(uint32_t) != 0) return false;
      postingCount_ = static_cast<uint32_t>(secSize / sizeof(uint32_t));
      postings_ = reinterpret_cast<const uint32_t *>(sec);
      hasPost = true;
    } else if (tagEq(d.tag, "ENTR")) {
      if (secSize < sizeof(EntrHeader)) return false;
      EntrHeader eh{};
      std::memcpy(&eh, sec, sizeof(eh));
      const size_t bytes = static_cast<size_t>(eh.entryCount) * sizeof(JaEntry);
      if (bytes / sizeof(JaEntry) != eh.entryCount || sizeof(EntrHeader) + bytes > secSize) return false;
      entryCount_ = eh.entryCount;
      entries_ = reinterpret_cast<const JaEntry *>(sec + sizeof(EntrHeader));
      hasEntr = true;
    } else if (tagEq(d.tag, "STRP")) {
      strPool_ = reinterpret_cast<const char *>(sec);
      strPoolBytes_ = static_cast<uint32_t>(secSize);
      hasStrp = true;
    } else if (tagEq(d.tag, "CONN")) {
      if (secSize < sizeof(ConnHeader)) return false;
      ConnHeader ch{};
      std::memcpy(&ch, sec, sizeof(ch));
      if (ch.posCount == 0 || ch.resolution == 0) return false;
      const uint32_t wantWords = (ch.posCount + 63) / 64;
      const uint32_t wantBlocks = (wantWords + 3) / 4;
      if (ch.wordsPerRow != wantWords || ch.blocksPerRow != wantBlocks) return false;
      size_t off = sizeof(ConnHeader);
      const size_t modeBytes = static_cast<size_t>(ch.posCount) * sizeof(int16_t);
      const size_t startBytes = static_cast<size_t>(ch.posCount) * sizeof(uint32_t);
      const size_t rankBytes = static_cast<size_t>(ch.posCount) * ch.blocksPerRow * sizeof(uint16_t);
      if (off + modeBytes > secSize) return false;
      connRowMode_ = reinterpret_cast<const int16_t *>(sec + off);
      off += modeBytes;
      if (off + startBytes > secSize) return false;
      connRowValStart_ = reinterpret_cast<const uint32_t *>(sec + off);
      off += startBytes;
      if (off + rankBytes > secSize) return false;
      connRowBlockRank_ = reinterpret_cast<const uint16_t *>(sec + off);
      off += rankBytes;
      if (off % 8 != 0) off += 8 - (off % 8);
      const size_t bitsBytes = static_cast<size_t>(ch.posCount) * ch.wordsPerRow * sizeof(uint64_t);
      if (off + bitsBytes > secSize) return false;
      connBits_ = sec + off;
      off += bitsBytes;
      if (off + ch.nonModeCount > secSize) return false;
      connValues_ = sec + off;
      connPosCount_ = ch.posCount;
      connWordsPerRow_ = ch.wordsPerRow;
      connBlocksPerRow_ = ch.blocksPerRow;
      connNonModeCount_ = ch.nonModeCount;
      connResolution_ = ch.resolution;
    } else if (tagEq(d.tag, "BIGR")) {
      if (secSize < sizeof(BigrHeader)) return false;
      BigrHeader bh{};
      std::memcpy(&bh, sec, sizeof(bh));
      const size_t idxBytes = static_cast<size_t>(bh.prevKeyCount) * sizeof(BigrPrev);
      const size_t tgtBytes = static_cast<size_t>(bh.bigramCount) * sizeof(BigrTarget);
      if (sizeof(BigrHeader) + idxBytes + tgtBytes > secSize) return false;
      bigrPrevCount_ = bh.prevKeyCount;
      bigrCount_ = bh.bigramCount;
      bigrPrevs_ = reinterpret_cast<const BigrPrev *>(sec + sizeof(BigrHeader));
      bigrTargets_ = reinterpret_cast<const BigrTarget *>(sec + sizeof(BigrHeader) + idxBytes);
    } else if (tagEq(d.tag, "BNDS")) {
      if (secSize < sizeof(BndsHeader)) return false;
      BndsHeader bh{};
      std::memcpy(&bh, sec, sizeof(bh));
      size_t off = sizeof(BndsHeader);
      const size_t posU16 = static_cast<size_t>(bh.posCount) * sizeof(uint16_t);
      if (off + 4 * posU16 + bh.bitsetBytes > secSize) return false;
      const size_t needBits = static_cast<size_t>(bh.rClassCount) * bh.lClassCount;
      if ((needBits + 7) / 8 > bh.bitsetBytes) return false;
      bndsPrefixPen_ = reinterpret_cast<const uint16_t *>(sec + off);
      off += posU16;
      bndsSuffixPen_ = reinterpret_cast<const uint16_t *>(sec + off);
      off += posU16;
      bndsRidMap_ = reinterpret_cast<const uint16_t *>(sec + off);
      off += posU16;
      bndsLidMap_ = reinterpret_cast<const uint16_t *>(sec + off);
      off += posU16;
      bndsBits_ = sec + off;
      bndsPosCount_ = bh.posCount;
      bndsRClasses_ = bh.rClassCount;
      bndsLClasses_ = bh.lClassCount;
      bndsBitBytes_ = bh.bitsetBytes;
    } else if (tagEq(d.tag, "SUFX")) {
      if (secSize < sizeof(SufxHeader)) return false;
      SufxHeader sh{};
      std::memcpy(&sh, sec, sizeof(sh));
      const size_t recBytes = static_cast<size_t>(sh.count) * sizeof(SufxEntry);
      if (sizeof(SufxHeader) + recBytes + sh.poolBytes > secSize) return false;
      sufxCount_ = sh.count;
      sufxPoolBytes_ = sh.poolBytes;
      sufxEntries_ = reinterpret_cast<const SufxEntry *>(sec + sizeof(SufxHeader));
      sufxPool_ = reinterpret_cast<const char *>(sec + sizeof(SufxHeader) + recBytes);
    } else if (tagEq(d.tag, "RCOR")) {
      if (secSize < sizeof(RcorHeader)) return false;
      RcorHeader rh{};
      std::memcpy(&rh, sec, sizeof(rh));
      const size_t recBytes = static_cast<size_t>(rh.count) * sizeof(RcorEntry);
      if (sizeof(RcorHeader) + recBytes + rh.poolBytes > secSize) return false;
      rcorCount_ = rh.count;
      rcorPoolBytes_ = rh.poolBytes;
      rcorEntries_ = reinterpret_cast<const RcorEntry *>(sec + sizeof(RcorHeader));
      rcorPool_ = reinterpret_cast<const char *>(sec + sizeof(RcorHeader) + recBytes);
    } else if (tagEq(d.tag, "ROMA")) {
      if (secSize < sizeof(RomaHeader)) return false;
      RomaHeader rh{};
      std::memcpy(&rh, sec, sizeof(rh));
      const size_t recBytes = static_cast<size_t>(rh.ruleCount) * sizeof(RomaRule);
      if (sizeof(RomaHeader) + recBytes + rh.poolBytes > secSize) return false;
      romaCount_ = rh.ruleCount;
      romaPoolBytes_ = rh.poolBytes;
      romaRules_ = reinterpret_cast<const RomaRule *>(sec + sizeof(RomaHeader));
      romaPool_ = reinterpret_cast<const char *>(sec + sizeof(RomaHeader) + recBytes);
    } else if (tagEq(d.tag, "SKNJ")) {
      if (secSize < sizeof(SknjHeader)) return false;
      SknjHeader sh{};
      std::memcpy(&sh, sec, sizeof(sh));
      const size_t rBytes = static_cast<size_t>(sh.readingCount) * sizeof(SknjReading);
      const size_t vBytes = static_cast<size_t>(sh.variantCount) * sizeof(SknjVariant);
      if (sizeof(SknjHeader) + rBytes + vBytes + sh.poolBytes > secSize) return false;
      sknjReadingCount_ = sh.readingCount;
      sknjVariantCount_ = sh.variantCount;
      sknjPoolBytes_ = sh.poolBytes;
      sknjReadings_ = reinterpret_cast<const SknjReading *>(sec + sizeof(SknjHeader));
      sknjVariants_ = reinterpret_cast<const SknjVariant *>(sec + sizeof(SknjHeader) + rBytes);
      sknjPool_ = reinterpret_cast<const char *>(sec + sizeof(SknjHeader) + rBytes + vBytes);
    } else if (tagEq(d.tag, "SYMB")) {
      if (secSize < sizeof(SymbHeader)) return false;
      SymbHeader sh{};
      std::memcpy(&sh, sec, sizeof(sh));
      const size_t recBytes = static_cast<size_t>(sh.count) * sizeof(SymbEntry);
      if (sizeof(SymbHeader) + recBytes + sh.poolBytes > secSize) return false;
      symbCount_ = sh.count;
      symbPoolBytes_ = sh.poolBytes;
      symbEntries_ = reinterpret_cast<const SymbEntry *>(sec + sizeof(SymbHeader));
      symbPool_ = reinterpret_cast<const char *>(sec + sizeof(SymbHeader) + recBytes);
    } else if (tagEq(d.tag, "USRP")) {
      if (secSize < sizeof(UsrpHeader)) return false;
      UsrpHeader uh{};
      std::memcpy(&uh, sec, sizeof(uh));
      const size_t recBytes = static_cast<size_t>(uh.count) * sizeof(UsrpEntry);
      if (sizeof(UsrpHeader) + recBytes > secSize) return false;
      usrpCount_ = uh.count;
      usrpEntries_ = reinterpret_cast<const UsrpEntry *>(sec + sizeof(UsrpHeader));
    }
  }

  if (!hasTrie || !hasPost || !hasEntr || !hasStrp || trieNodeCount_ == 0) return false;
  if (!verifyChecksum()) return false;
  valid_ = true;
  return true;
}

// --- TRIE + POST ---

bool JaDict::trieStep(uint32_t nodeIdx, uint8_t kanaId, uint32_t &outTarget) const {
  if (!valid_ || nodeIdx >= trieNodeCount_) return false;
  const TrieNode &node = trieNodes_[nodeIdx];
  if (static_cast<size_t>(node.childStart) + node.childCount > trieEdgeCount_) return false;
  const uint8_t *begin = trieEdgeKey_ + node.childStart;
  size_t lo = 0, hi = node.childCount;
  while (lo < hi) {
    const size_t mid = lo + (hi - lo) / 2;
    if (begin[mid] < kanaId) lo = mid + 1;
    else hi = mid;
  }
  if (lo < node.childCount && begin[lo] == kanaId) {
    outTarget = trieEdgeTarget_[node.childStart + lo];
    return true;
  }
  return false;
}

std::span<const uint32_t> JaDict::postingsFor(uint32_t target, uint32_t &singleScratch) const {
  if (!valid_) return {};
  if (target & kTrieLeafBit) {
    singleScratch = target & ~kTrieLeafBit;
    if (singleScratch >= entryCount_) return {};
    return {&singleScratch, 1};
  }
  if (target >= trieNodeCount_) return {};
  const TrieNode &node = trieNodes_[target];
  if (node.postCount == 0) return {};
  if (static_cast<size_t>(node.postStart) + node.postCount > postingCount_) return {};
  return {postings_ + node.postStart, node.postCount};
}

// --- ENTR + STRP ---

std::string JaDict::entrySurface(uint32_t id, std::string_view reading) const {
  if (!valid_ || id >= entryCount_) return {};
  const JaEntry &e = entries_[id];
  if (e.surfOff & kSurfEqReading) return std::string(reading);
  if (e.surfOff & kSurfEqKatakana) return hiraganaToKatakana(reading);
  const uint32_t off = e.surfOff & kSurfOffMask;
  if (static_cast<size_t>(off) + e.surfLen > strPoolBytes_) return {};
  return std::string(strPool_ + off, e.surfLen);
}

// --- CONN ---

int32_t JaDict::connCost(uint16_t rid, uint16_t lid) const {
  if (!valid_ || connPosCount_ == 0) return 0;
  if (rid >= connPosCount_ || lid >= connPosCount_) return 3000;
  const uint32_t wordIdx = lid >> 6;
  const uint32_t bitIdx = lid & 63;
  const uint8_t *rowBits = connBits_ + static_cast<size_t>(rid) * connWordsPerRow_ * sizeof(uint64_t);
  auto loadU64 = [](const uint8_t *p) -> uint64_t {
    uint64_t v;
    std::memcpy(&v, p, sizeof(v));
    return v;
  };
  const uint64_t w = loadU64(rowBits + static_cast<size_t>(wordIdx) * sizeof(uint64_t));
  if (((w >> bitIdx) & 1ull) == 0) return connRowMode_[rid];

  const uint32_t blockIdx = wordIdx >> 2;
  uint32_t rank = connRowBlockRank_[static_cast<size_t>(rid) * connBlocksPerRow_ + blockIdx];
  const uint32_t blockWordStart = blockIdx << 2;
  for (uint32_t i = blockWordStart; i < wordIdx; ++i) {
    rank += static_cast<uint32_t>(std::popcount(loadU64(rowBits + static_cast<size_t>(i) * sizeof(uint64_t))));
  }
  if (bitIdx > 0) {
    const uint64_t mask = (1ull << bitIdx) - 1ull;
    rank += static_cast<uint32_t>(std::popcount(w & mask));
  }
  const size_t valIdx = static_cast<size_t>(connRowValStart_[rid]) + rank;
  if (valIdx >= connNonModeCount_) return kConnInvalidCost;
  const uint8_t q = connValues_[valIdx];
  if (q == kConnInvalidByte) return kConnInvalidCost;
  return static_cast<int32_t>(q) * static_cast<int32_t>(connResolution_);
}

// --- BIGR ---

int32_t JaDict::bigramDelta(uint32_t prevEntryId, uint32_t nextEntryId) const {
  if (!valid_ || bigrPrevCount_ == 0) return 0;
  size_t lo = 0, hi = bigrPrevCount_;
  while (lo < hi) {
    const size_t mid = lo + (hi - lo) / 2;
    if (bigrPrevs_[mid].prevEntryId < prevEntryId) lo = mid + 1;
    else hi = mid;
  }
  if (lo >= bigrPrevCount_ || bigrPrevs_[lo].prevEntryId != prevEntryId) return 0;
  const BigrPrev &p = bigrPrevs_[lo];
  if (static_cast<size_t>(p.start) + p.count > bigrCount_) return 0;
  const BigrTarget *arr = bigrTargets_ + p.start;
  size_t tlo = 0, thi = p.count;
  while (tlo < thi) {
    const size_t mid = tlo + (thi - tlo) / 2;
    if (arr[mid].nextEntryId < nextEntryId) tlo = mid + 1;
    else thi = mid;
  }
  if (tlo < p.count && arr[tlo].nextEntryId == nextEntryId) return arr[tlo].costDelta;
  return 0;
}

std::span<const BigrTarget> JaDict::bigramsForEntry(uint32_t prevEntryId) const {
  if (!valid_ || bigrPrevCount_ == 0 || prevEntryId == UINT32_MAX) return {};
  size_t lo = 0, hi = bigrPrevCount_;
  while (lo < hi) {
    const size_t mid = lo + (hi - lo) / 2;
    if (bigrPrevs_[mid].prevEntryId < prevEntryId) lo = mid + 1;
    else hi = mid;
  }
  if (lo >= bigrPrevCount_ || bigrPrevs_[lo].prevEntryId != prevEntryId) return {};
  const BigrPrev &p = bigrPrevs_[lo];
  if (static_cast<size_t>(p.start) + p.count > bigrCount_) return {};
  return {bigrTargets_ + p.start, p.count};
}

// --- BNDS ---

int32_t JaDict::prefixPenalty(uint16_t lid) const {
  if (!valid_ || lid >= bndsPosCount_) return 0;
  return bndsPrefixPen_[lid];
}

int32_t JaDict::suffixPenalty(uint16_t rid) const {
  if (!valid_ || rid >= bndsPosCount_) return 0;
  return bndsSuffixPen_[rid];
}

bool JaDict::isBunsetsuBoundary(uint16_t rid, uint16_t lid) const {
  if (rid == 0 || lid == 0) return true;
  if (!valid_ || rid >= bndsPosCount_ || lid >= bndsPosCount_) return true;
  const uint16_t rc = bndsRidMap_[rid];
  const uint16_t lc = bndsLidMap_[lid];
  if (rc >= bndsRClasses_ || lc >= bndsLClasses_) return true;
  const size_t bitIdx = static_cast<size_t>(rc) * bndsLClasses_ + lc;
  if ((bitIdx >> 3) >= bndsBitBytes_) return true;
  return ((bndsBits_[bitIdx >> 3] >> (bitIdx & 7)) & 1u) != 0;
}

// --- SUFX ---

SufxView JaDict::suffixAt(uint32_t i) const {
  if (!valid_ || i >= sufxCount_) return {};
  const SufxEntry &e = sufxEntries_[i];
  if (static_cast<size_t>(e.readOff) + e.readLen > sufxPoolBytes_ ||
      static_cast<size_t>(e.surfOff) + e.surfLen > sufxPoolBytes_)
    return {};
  return {std::string_view(sufxPool_ + e.readOff, e.readLen), std::string_view(sufxPool_ + e.surfOff, e.surfLen),
          e.lid, e.rid, e.cost};
}

// --- RCOR ---

std::vector<RcorView> JaDict::lookupReadingCorrections(std::string_view errReading) const {
  std::vector<RcorView> out;
  if (!valid_ || rcorCount_ == 0 || errReading.empty()) return out;
  auto keyAt = [&](size_t idx) -> std::string_view {
    const RcorEntry &e = rcorEntries_[idx];
    if (static_cast<size_t>(e.errOff) + e.errLen > rcorPoolBytes_) return {};
    return {rcorPool_ + e.errOff, e.errLen};
  };
  size_t lo = 0, hi = rcorCount_;
  while (lo < hi) {
    const size_t mid = lo + (hi - lo) / 2;
    if (keyAt(mid) < errReading) lo = mid + 1;
    else hi = mid;
  }
  for (size_t i = lo; i < rcorCount_ && keyAt(i) == errReading; ++i) {
    const RcorEntry &e = rcorEntries_[i];
    if (static_cast<size_t>(e.corrOff) + e.corrLen > rcorPoolBytes_ ||
        static_cast<size_t>(e.wordOff) + e.wordLen > rcorPoolBytes_)
      continue;
    out.push_back({keyAt(i), {rcorPool_ + e.corrOff, e.corrLen}, {rcorPool_ + e.wordOff, e.wordLen}});
  }
  return out;
}

// --- ROMA ---

RomaRuleView JaDict::romaRuleAt(uint32_t i) const {
  if (!valid_ || i >= romaCount_) return {};
  const RomaRule &r = romaRules_[i];
  if (static_cast<size_t>(r.inOff) + r.inLen > romaPoolBytes_ ||
      static_cast<size_t>(r.outOff) + r.outLen > romaPoolBytes_ ||
      static_cast<size_t>(r.nextOff) + r.nextLen > romaPoolBytes_)
    return {};
  return {{romaPool_ + r.inOff, r.inLen},
          {romaPool_ + r.outOff, r.outLen},
          {romaPool_ + r.nextOff, r.nextLen},
          (r.flags & 1u) != 0};
}

// --- SKNJ ---

std::string_view JaDict::lookupSingleKanji(std::string_view reading) const {
  if (!valid_ || sknjReadingCount_ == 0 || reading.empty()) return {};
  auto keyAt = [&](size_t idx) -> std::string_view {
    const SknjReading &r = sknjReadings_[idx];
    if (static_cast<size_t>(r.readOff) + r.readLen > sknjPoolBytes_) return {};
    return {sknjPool_ + r.readOff, r.readLen};
  };
  size_t lo = 0, hi = sknjReadingCount_;
  while (lo < hi) {
    const size_t mid = lo + (hi - lo) / 2;
    if (keyAt(mid) < reading) lo = mid + 1;
    else hi = mid;
  }
  if (lo < sknjReadingCount_ && keyAt(lo) == reading) {
    const SknjReading &r = sknjReadings_[lo];
    if (static_cast<size_t>(r.charsOff) + r.charsLen <= sknjPoolBytes_) return {sknjPool_ + r.charsOff, r.charsLen};
  }
  return {};
}

std::string_view JaDict::lookupVariantDesc(std::string_view kanji) const {
  if (!valid_ || sknjVariantCount_ == 0 || kanji.empty()) return {};
  auto keyAt = [&](size_t idx) -> std::string_view {
    const SknjVariant &v = sknjVariants_[idx];
    if (static_cast<size_t>(v.targetOff) + v.targetLen > sknjPoolBytes_) return {};
    return {sknjPool_ + v.targetOff, v.targetLen};
  };
  size_t lo = 0, hi = sknjVariantCount_;
  while (lo < hi) {
    const size_t mid = lo + (hi - lo) / 2;
    if (keyAt(mid) < kanji) lo = mid + 1;
    else hi = mid;
  }
  if (lo < sknjVariantCount_ && keyAt(lo) == kanji) {
    const SknjVariant &v = sknjVariants_[lo];
    if (static_cast<size_t>(v.descOff) + v.descLen <= sknjPoolBytes_) return {sknjPool_ + v.descOff, v.descLen};
  }
  return {};
}

// --- SYMB ---

std::vector<SymbView> JaDict::lookupSymbols(std::string_view reading) const {
  std::vector<SymbView> out;
  if (!valid_ || symbCount_ == 0 || reading.empty()) return out;
  auto keyAt = [&](size_t idx) -> std::string_view {
    const SymbEntry &e = symbEntries_[idx];
    if (static_cast<size_t>(e.readOff) + e.readLen > symbPoolBytes_) return {};
    return {symbPool_ + e.readOff, e.readLen};
  };
  size_t lo = 0, hi = symbCount_;
  while (lo < hi) {
    const size_t mid = lo + (hi - lo) / 2;
    if (keyAt(mid) < reading) lo = mid + 1;
    else hi = mid;
  }
  for (size_t i = lo; i < symbCount_ && keyAt(i) == reading; ++i) {
    const SymbEntry &e = symbEntries_[i];
    if (static_cast<size_t>(e.valOff) + e.valLen > symbPoolBytes_ ||
        static_cast<size_t>(e.descOff) + e.descLen > symbPoolBytes_)
      continue;
    out.push_back({{symbPool_ + e.valOff, e.valLen}, {symbPool_ + e.descOff, e.descLen}, e.kind, e.cursorOffset});
  }
  return out;
}

// --- USRP ---

UserPosInfo JaDict::lookupUserPos(uint16_t posType) const {
  if (valid_ && usrpCount_ > 0) {
    size_t lo = 0, hi = usrpCount_;
    while (lo < hi) {
      const size_t mid = lo + (hi - lo) / 2;
      if (usrpEntries_[mid].posType < posType) lo = mid + 1;
      else hi = mid;
    }
    if (lo < usrpCount_ && usrpEntries_[lo].posType == posType) {
      return {usrpEntries_[lo].lid, usrpEntries_[lo].rid, usrpEntries_[lo].cost};
    }
  }
  return {1, 1, 2500};
}

}  // namespace sebtype::ja
