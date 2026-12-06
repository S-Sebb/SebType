// SebType core: mmapped binary Wubi 86 lexicon (wb86.dict, SBWB v1). Apache-2.0, SebType.
#pragma once

#include <cstddef>
#include <cstdint>
#include <optional>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

namespace sebtype::wubi {

// --- UTF-8 utilities shared across wubi_* modules ---
void appendUtf8(char32_t cp, std::string &out);
char32_t nextCodepoint(std::string_view s, size_t &pos);
std::vector<char32_t> utf8Codepoints(std::string_view s);
bool isHan(char32_t cp);
bool isAllHan(std::string_view s);

// --- Wubi 86 code packing ('a'..'y', 1..4 chars -> 20 bits preserving ASCII sort order) ---
inline constexpr uint8_t kFlagSingleChar = 1 << 0;
inline constexpr uint8_t kFlagPhrase = 1 << 1;
inline constexpr uint8_t kFlagSymbol = 1 << 2;

bool isValidWubiCode(std::string_view code);
bool isValidWubiPattern(std::string_view pattern);  // 1..4 chars in 'a'..'z' (with 'z' wildcard)
uint32_t packCode(std::string_view code);           // returns 0 if invalid
uint8_t codeLength(uint32_t key);
std::string unpackCode(uint32_t key);

// --- Binary on-disk structures (little-endian, 8-byte aligned sections) ---

struct WbDictHeader {
  char magic[4];  // "SBWB"
  uint32_t version;
  uint32_t flags;
  uint32_t fileSize;
  uint32_t crc32;
  uint32_t sectionCount;
};
static_assert(sizeof(WbDictHeader) == 24);

struct SectionDesc {
  char tag[4];
  uint32_t offset;
  uint32_t size;
  uint32_t count;
};
static_assert(sizeof(SectionDesc) == 16);

struct EntrySectionHeader {
  uint32_t entryCount;
  uint32_t stringPoolBytes;
  uint32_t reserved[2];
};
static_assert(sizeof(EntrySectionHeader) == 16);

struct WbEntry {
  uint32_t codeKey;  // 4 x 5-bit slots (bits 19..0), 1..25 for 'a'..'y', 0 for empty
  uint32_t textOff;
  uint16_t freq;
  uint8_t textLen;
  uint8_t flags;
};
static_assert(sizeof(WbEntry) == 12);

struct RevSectionHeader {
  uint32_t count;
  uint32_t reserved[3];
};
static_assert(sizeof(RevSectionHeader) == 16);

struct WbRevEntry {
  uint32_t textOff;
  uint32_t shortCode;
  uint32_t fullCode;
  uint8_t textLen;
  uint8_t reserved[3];
};
static_assert(sizeof(WbRevEntry) == 16);

struct ConvSectionHeader {
  uint32_t s2tCharCount;
  uint32_t s2tPhraseCount;
  uint32_t t2sCharCount;
  uint32_t t2sPhraseCount;
  uint32_t s2tMaxPhraseBytes;
  uint32_t t2sMaxPhraseBytes;
  uint32_t stringPoolBytes;
  uint32_t reserved;
};
static_assert(sizeof(ConvSectionHeader) == 32);

struct ConvChar {
  uint32_t src;
  uint32_t dst;
};
static_assert(sizeof(ConvChar) == 8);

struct ConvPhrase {
  uint32_t keyOff;
  uint32_t valOff;
  uint16_t keyLen;
  uint16_t valLen;
};
static_assert(sizeof(ConvPhrase) == 12);

struct LookupMatch {
  std::string_view text;
  uint32_t codeKey = 0;
  uint16_t freq = 0;
  uint8_t flags = 0;
};

struct ReverseCode {
  std::string shortCode;
  std::string fullCode;
};

class WubiDict {
 public:
  WubiDict() = default;
  ~WubiDict();
  WubiDict(const WubiDict &) = delete;
  WubiDict &operator=(const WubiDict &) = delete;

  bool openFile(const std::string &path, int64_t offset = 0, int64_t length = 0);
  bool openBuffer(std::vector<uint8_t> bytes);
  void close();

  bool valid() const { return valid_; }
  bool verifyChecksum() const;
  uint32_t entryCount() const { return entryCount_; }
  uint32_t revCount() const { return revCount_; }

  // Exact matches for a 1..4 char 'a'..'y' Wubi code, preserving table priority order.
  std::vector<LookupMatch> lookupExact(std::string_view code, size_t maxResults = 64) const;
  // Count of exact matches for a 1..4 char 'a'..'y' Wubi code (O(log N)).
  size_t exactCount(std::string_view code) const;

  // Prefix completions for a 1..3 char 'a'..'y' prefix (entries strictly longer than prefix),
  // sorted by frequency descending, then shorter code, then table order.
  std::vector<LookupMatch> lookupPrefix(std::string_view prefix, size_t maxResults = 32) const;

  // Wildcard lookup for a 1..4 char 'a'..'z' pattern containing at least one 'z'.
  // Matches exact pattern length first (sorted by freq desc), then longer codes if pattern len < 4
  // and fewer than maxResults exact-length matches exist.
  std::vector<LookupMatch> lookupWildcard(std::string_view pattern, size_t maxResults = 64) const;

  // O(log N) reverse lookup from UTF-8 text -> shortest & fullest Wubi 86 codes.
  std::optional<ReverseCode> lookupReverse(std::string_view text) const;

  // Standard Wubi 86 phrase auto-encoder from single-char full codes:
  // 1 char: fullCode; 2 chars: AaAbBaBb; 3 chars: AaBaCaCb; 4+ chars: AaBaCaZa.
  // Returns empty string if any character lacks a Wubi code.
  std::string encodePhrase(std::string_view utf8Text) const;

  // OpenCC 简 ⇄ 繁 conversion (from optional CONV section).
  std::string toTraditional(std::string_view s) const;
  std::string toSimplified(std::string_view s) const;

 private:
  bool parseMapped(const uint8_t *base, size_t size);
  std::pair<uint32_t, uint32_t> codeKeyRange(uint32_t loKey, uint32_t hiKey) const;
  std::string_view entryText(const WbEntry &e) const;
  std::string_view revText(const WbRevEntry &r) const;
  std::string convertOpenCC(std::string_view s, const ConvChar *chars, uint32_t charCount,
                            const ConvPhrase *phrases, uint32_t phraseCount, uint32_t maxPhraseBytes) const;

  std::vector<uint8_t> owned_;
  void *mapBase_ = nullptr;
  size_t mapSize_ = 0;
#ifdef _WIN32
  void *fileHandle_ = nullptr;
  void *mapHandle_ = nullptr;
#endif
  const uint8_t *data_ = nullptr;
  size_t size_ = 0;
  bool valid_ = false;

  const WbEntry *entries_ = nullptr;
  const char *strPool_ = nullptr;
  uint32_t entryCount_ = 0;
  uint32_t strPoolBytes_ = 0;

  const WbRevEntry *revEntries_ = nullptr;
  uint32_t revCount_ = 0;

  const ConvChar *s2tChars_ = nullptr;
  const ConvChar *t2sChars_ = nullptr;
  const ConvPhrase *s2tPhrases_ = nullptr;
  const ConvPhrase *t2sPhrases_ = nullptr;
  const char *convPool_ = nullptr;
  uint32_t s2tCharCount_ = 0, t2sCharCount_ = 0;
  uint32_t s2tPhraseCount_ = 0, t2sPhraseCount_ = 0;
  uint32_t s2tMaxPhraseBytes_ = 0, t2sMaxPhraseBytes_ = 0;
  uint32_t convPoolBytes_ = 0;
};

uint32_t crc32(const uint8_t *data, size_t len);

}  // namespace sebtype::wubi
