// SebType core: mmapped binary Japanese lexicon (ja.dict, SBJA v1). Pure C++20 STL, zero external deps. Apache-2.0, SebType.
#pragma once

#include <cstddef>
#include <cstdint>
#include <span>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

namespace sebtype::ja {

// --- UTF-8 & Japanese character utilities shared across ja_* modules ---
void appendUtf8(char32_t cp, std::string &out);
char32_t nextCodepoint(std::string_view s, size_t &pos);
std::vector<char32_t> utf8Codepoints(std::string_view s);
size_t utf8CharCount(std::string_view s);
int utf8ByteOffset(std::string_view s, size_t chars);

bool isHiragana(char32_t cp);
bool isKatakana(char32_t cp);
bool isKanji(char32_t cp);
bool isKatakanaText(std::string_view s);
bool hasKanaText(std::string_view s);

std::string hiraganaToKatakana(std::string_view s);
std::string katakanaToHiragana(std::string_view s);
std::string toHalfWidthKatakana(std::string_view s);
std::string toFullWidthAscii(std::string_view s);
std::string toHalfWidthAscii(std::string_view s);

// Maps a Unicode codepoint to a 1-byte reading kana ID (1..191), or 0 if unsupported.
uint8_t charToKanaId(char32_t cp);
// Encodes a UTF-8 hiragana/katakana/ASCII reading string into 1-byte kana IDs. Returns false if any char is invalid.
bool encodeReading(std::string_view reading, std::vector<uint8_t> &out);

// IEEE CRC-32 (shared with unit tests that build in-memory SBJA fixtures).
uint32_t crc32Update(uint32_t crc, const uint8_t *data, size_t len);
uint32_t crc32(const uint8_t *data, size_t len);

// --- Binary on-disk structures (little-endian, 8-byte aligned sections) ---

inline constexpr uint32_t kJaDictVersion = 1;
inline constexpr uint32_t kTrieLeafBit = 0x80000000u;
inline constexpr uint32_t kSurfEqReading = 0x80000000u;
inline constexpr uint32_t kSurfEqKatakana = 0x40000000u;
inline constexpr uint32_t kSurfOffMask = 0x3FFFFFFFu;
inline constexpr uint8_t kConnInvalidByte = 255;
inline constexpr int32_t kConnInvalidCost = 30000;

struct JaDictHeader {
  char magic[4];  // "SBJA"
  uint32_t version;
  uint32_t flags;
  uint32_t fileSize;
  uint32_t crc32;
  uint32_t sectionCount;
};
static_assert(sizeof(JaDictHeader) == 24);

struct SectionDesc {
  char tag[4];
  uint32_t offset;
  uint32_t size;
  uint32_t count;
};
static_assert(sizeof(SectionDesc) == 16);

struct TrieHeader {
  uint32_t nodeCount;
  uint32_t edgeCount;
  uint32_t reserved[2];
};
static_assert(sizeof(TrieHeader) == 16);

struct TrieNode {
  uint32_t childStart;
  uint32_t postStart;
  uint16_t childCount;
  uint16_t postCount;
};
static_assert(sizeof(TrieNode) == 12);

struct EntrHeader {
  uint32_t entryCount;
  uint32_t reserved[3];
};
static_assert(sizeof(EntrHeader) == 16);

struct JaEntry {
  uint32_t surfOff;
  uint16_t surfLen;
  uint16_t lid;
  uint16_t rid;
  int16_t cost;
};
static_assert(sizeof(JaEntry) == 12);

struct ConnHeader {
  uint32_t posCount;
  uint32_t wordsPerRow;
  uint32_t blocksPerRow;
  uint32_t nonModeCount;
  uint32_t resolution;
  uint32_t reserved[3];
};
static_assert(sizeof(ConnHeader) == 32);

struct BigrHeader {
  uint32_t prevKeyCount;
  uint32_t bigramCount;
  uint32_t reserved[2];
};
static_assert(sizeof(BigrHeader) == 16);

struct BigrPrev {
  uint32_t prevEntryId;
  uint32_t start;
  uint16_t count;
  uint16_t pad;
};
static_assert(sizeof(BigrPrev) == 12);

struct BigrTarget {
  uint32_t nextEntryId;
  int16_t costDelta;
  uint16_t pad;
};
static_assert(sizeof(BigrTarget) == 8);

struct BndsHeader {
  uint32_t posCount;
  uint32_t rClassCount;
  uint32_t lClassCount;
  uint32_t bitsetBytes;
};
static_assert(sizeof(BndsHeader) == 16);

struct SufxHeader {
  uint32_t count;
  uint32_t poolBytes;
  uint32_t reserved[2];
};
static_assert(sizeof(SufxHeader) == 16);

struct SufxEntry {
  uint32_t readOff;
  uint32_t surfOff;
  uint16_t readLen;
  uint16_t surfLen;
  uint16_t lid;
  uint16_t rid;
  int16_t cost;
  uint16_t pad;
};
static_assert(sizeof(SufxEntry) == 20);

struct RcorHeader {
  uint32_t count;
  uint32_t poolBytes;
  uint32_t reserved[2];
};
static_assert(sizeof(RcorHeader) == 16);

struct RcorEntry {
  uint32_t errOff;
  uint32_t corrOff;
  uint32_t wordOff;
  uint16_t errLen;
  uint16_t corrLen;
  uint16_t wordLen;
  uint16_t pad;
};
static_assert(sizeof(RcorEntry) == 20);

struct RomaHeader {
  uint32_t ruleCount;
  uint32_t poolBytes;
  uint32_t reserved[2];
};
static_assert(sizeof(RomaHeader) == 16);

struct RomaRule {
  uint32_t inOff;
  uint32_t outOff;
  uint32_t nextOff;
  uint8_t inLen;
  uint8_t outLen;
  uint8_t nextLen;
  uint8_t flags;  // bit 0: desktopOnly
};
static_assert(sizeof(RomaRule) == 16);

struct SknjHeader {
  uint32_t readingCount;
  uint32_t variantCount;
  uint32_t poolBytes;
  uint32_t reserved;
};
static_assert(sizeof(SknjHeader) == 16);

struct SknjReading {
  uint32_t readOff;
  uint32_t charsOff;
  uint16_t readLen;
  uint16_t charsLen;
};
static_assert(sizeof(SknjReading) == 12);

struct SknjVariant {
  uint32_t targetOff;
  uint32_t descOff;
  uint16_t targetLen;
  uint16_t descLen;
};
static_assert(sizeof(SknjVariant) == 12);

struct SymbHeader {
  uint32_t count;
  uint32_t poolBytes;
  uint32_t reserved[2];
};
static_assert(sizeof(SymbHeader) == 16);

struct SymbEntry {
  uint32_t readOff;
  uint32_t valOff;
  uint32_t descOff;
  uint16_t readLen;
  uint16_t valLen;
  uint16_t descLen;
  uint8_t kind;         // 0=symbol, 1=emoticon, 2=emoji
  int8_t cursorOffset;  // -1 for bracket pairs on mobile
};
static_assert(sizeof(SymbEntry) == 20);

struct UsrpHeader {
  uint32_t count;
  uint32_t reserved[3];
};
static_assert(sizeof(UsrpHeader) == 16);

struct UsrpEntry {
  uint16_t posType;
  uint16_t lid;
  uint16_t rid;
  int16_t cost;
};
static_assert(sizeof(UsrpEntry) == 8);

// --- View structs returned by JaDict lookup methods ---

struct RomaRuleView {
  std::string_view input;
  std::string_view output;
  std::string_view next;
  bool desktopOnly = false;
};

struct SufxView {
  std::string_view reading;
  std::string_view surface;
  uint16_t lid = 0;
  uint16_t rid = 0;
  int16_t cost = 0;
};

struct RcorView {
  std::string_view errorReading;
  std::string_view correctReading;
  std::string_view word;
};

struct SymbView {
  std::string_view value;
  std::string_view desc;
  uint8_t kind = 0;
  int8_t cursorOffset = 0;
};

struct UserPosInfo {
  uint16_t lid = 1;
  uint16_t rid = 1;
  int16_t cost = 2500;
};

class JaDict {
 public:
  JaDict() = default;
  ~JaDict();
  JaDict(const JaDict &) = delete;
  JaDict &operator=(const JaDict &) = delete;

  bool openFile(const std::string &path, int64_t offset = 0, int64_t length = 0);
  bool openBuffer(std::vector<uint8_t> bytes);
  void close();

  bool valid() const { return valid_; }
  bool verifyChecksum() const;
  // Touches key pages of the mmapped dictionary to eliminate cold page-fault spikes.
  void warm() const;

  // --- TRIE + POST ---
  uint32_t trieNodeCount() const { return trieNodeCount_; }
  bool trieStep(uint32_t nodeIdx, uint8_t kanaId, uint32_t &outTarget) const;
  std::span<const uint32_t> postingsFor(uint32_t target, uint32_t &singleScratch) const;

  template <typename Fn>
  void trieForEachChild(uint32_t nodeIdx, Fn &&fn) const {
    if (!valid_ || nodeIdx >= trieNodeCount_) return;
    const TrieNode &node = trieNodes_[nodeIdx];
    if (static_cast<size_t>(node.childStart) + node.childCount > trieEdgeCount_) return;
    for (uint16_t i = 0; i < node.childCount; ++i) {
      fn(trieEdgeKey_[node.childStart + i], trieEdgeTarget_[node.childStart + i]);
    }
  }

  // --- ENTR + STRP ---
  uint32_t entryCount() const { return entryCount_; }
  const JaEntry &entry(uint32_t id) const { return entries_[id]; }
  std::string entrySurface(uint32_t id, std::string_view reading) const;

  // --- CONN ---
  uint32_t posCount() const { return connPosCount_; }
  int32_t connCost(uint16_t rid, uint16_t lid) const;

  // --- BIGR ---
  int32_t bigramDelta(uint32_t prevEntryId, uint32_t nextEntryId) const;
  std::span<const BigrTarget> bigramsForEntry(uint32_t prevEntryId) const;

  // --- BNDS ---
  int32_t prefixPenalty(uint16_t lid) const;
  int32_t suffixPenalty(uint16_t rid) const;
  bool isBunsetsuBoundary(uint16_t rid, uint16_t lid) const;

  // --- SUFX ---
  uint32_t suffixCount() const { return sufxCount_; }
  SufxView suffixAt(uint32_t i) const;

  // --- RCOR ---
  std::vector<RcorView> lookupReadingCorrections(std::string_view errReading) const;

  // --- ROMA ---
  uint32_t romaRuleCount() const { return romaCount_; }
  RomaRuleView romaRuleAt(uint32_t i) const;

  // --- SKNJ ---
  std::string_view lookupSingleKanji(std::string_view reading) const;
  std::string_view lookupVariantDesc(std::string_view kanji) const;

  // --- SYMB ---
  std::vector<SymbView> lookupSymbols(std::string_view reading) const;

  // --- USRP ---
  UserPosInfo lookupUserPos(uint16_t posType) const;

 private:
  bool parseMapped(const uint8_t *base, size_t size);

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

  // TRIE + POST
  const TrieNode *trieNodes_ = nullptr;
  const uint32_t *trieEdgeTarget_ = nullptr;
  const uint8_t *trieEdgeKey_ = nullptr;
  uint32_t trieNodeCount_ = 0;
  uint32_t trieEdgeCount_ = 0;
  const uint32_t *postings_ = nullptr;
  uint32_t postingCount_ = 0;

  // ENTR + STRP
  const JaEntry *entries_ = nullptr;
  uint32_t entryCount_ = 0;
  const char *strPool_ = nullptr;
  uint32_t strPoolBytes_ = 0;

  // CONN
  uint32_t connPosCount_ = 0;
  uint32_t connWordsPerRow_ = 0;
  uint32_t connBlocksPerRow_ = 0;
  uint32_t connNonModeCount_ = 0;
  uint32_t connResolution_ = 64;
  const int16_t *connRowMode_ = nullptr;
  const uint32_t *connRowValStart_ = nullptr;
  const uint16_t *connRowBlockRank_ = nullptr;
  const uint64_t *connBits_ = nullptr;
  const uint8_t *connValues_ = nullptr;

  // BIGR
  const BigrPrev *bigrPrevs_ = nullptr;
  const BigrTarget *bigrTargets_ = nullptr;
  uint32_t bigrPrevCount_ = 0;
  uint32_t bigrCount_ = 0;

  // BNDS
  uint32_t bndsPosCount_ = 0;
  uint32_t bndsRClasses_ = 0;
  uint32_t bndsLClasses_ = 0;
  uint32_t bndsBitBytes_ = 0;
  const uint16_t *bndsPrefixPen_ = nullptr;
  const uint16_t *bndsSuffixPen_ = nullptr;
  const uint16_t *bndsRidMap_ = nullptr;
  const uint16_t *bndsLidMap_ = nullptr;
  const uint8_t *bndsBits_ = nullptr;

  // SUFX
  const SufxEntry *sufxEntries_ = nullptr;
  const char *sufxPool_ = nullptr;
  uint32_t sufxCount_ = 0;
  uint32_t sufxPoolBytes_ = 0;

  // RCOR
  const RcorEntry *rcorEntries_ = nullptr;
  const char *rcorPool_ = nullptr;
  uint32_t rcorCount_ = 0;
  uint32_t rcorPoolBytes_ = 0;

  // ROMA
  const RomaRule *romaRules_ = nullptr;
  const char *romaPool_ = nullptr;
  uint32_t romaCount_ = 0;
  uint32_t romaPoolBytes_ = 0;

  // SKNJ
  const SknjReading *sknjReadings_ = nullptr;
  const SknjVariant *sknjVariants_ = nullptr;
  const char *sknjPool_ = nullptr;
  uint32_t sknjReadingCount_ = 0;
  uint32_t sknjVariantCount_ = 0;
  uint32_t sknjPoolBytes_ = 0;

  // SYMB
  const SymbEntry *symbEntries_ = nullptr;
  const char *symbPool_ = nullptr;
  uint32_t symbCount_ = 0;
  uint32_t symbPoolBytes_ = 0;

  // USRP
  const UsrpEntry *usrpEntries_ = nullptr;
  uint32_t usrpCount_ = 0;
};

}  // namespace sebtype::ja
