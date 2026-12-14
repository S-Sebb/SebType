// SebType core: mmapped binary Chinese lexicon (zh.dict, SBZH v1). Apache-2.0, SebType.
#pragma once

#include <cstddef>
#include <cstdint>
#include <optional>
#include <span>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

namespace sebtype::pinyin {

// --- UTF-8 utilities shared across pinyin_* modules ---
void appendUtf8(char32_t cp, std::string &out);
char32_t nextCodepoint(std::string_view s, size_t &pos);
std::vector<char32_t> utf8Codepoints(std::string_view s);
bool isHan(char32_t cp);

// --- Binary on-disk structures (little-endian, 8-byte aligned sections) ---

struct ZhDictHeader {
  char magic[4];  // "SBZH"
  uint32_t version;
  uint32_t flags;
  uint32_t fileSize;
  uint32_t crc32;
  uint32_t sectionCount;
};
static_assert(sizeof(ZhDictHeader) == 24);

struct SectionDesc {
  char tag[4];
  uint32_t offset;
  uint32_t size;
  uint32_t count;
};
static_assert(sizeof(SectionDesc) == 16);

struct SylEntry {
  char text[8];
  uint8_t len;
  uint8_t initId;   // 1..26
  uint8_t finalId;  // 0..10 (1=an,2=ang,3=en,4=eng,5=in,6=ing,7=ian,8=iang,9=uan,10=uang)
  uint8_t flags;
};
static_assert(sizeof(SylEntry) == 12);

struct CharSectionHeader {
  uint32_t charCount;
  uint32_t readingCount;
  uint32_t reserved[2];
};
static_assert(sizeof(CharSectionHeader) == 16);

struct WordSectionHeader {
  uint32_t wordCount;
  uint32_t totalChars;
  uint32_t reserved[2];
};
static_assert(sizeof(WordSectionHeader) == 16);

struct WordMeta {
  uint32_t charOffset;
  uint16_t charLen;
  int16_t unigramQ8;
};
static_assert(sizeof(WordMeta) == 8);

struct TrieSectionHeader {
  uint32_t nodeCount;
  uint32_t edgeCount;
  uint32_t reserved[2];
};
static_assert(sizeof(TrieSectionHeader) == 16);

struct TrieNode {
  uint32_t childStart;
  uint32_t postStart;
  uint16_t childCount;
  uint16_t postCount;
};
static_assert(sizeof(TrieNode) == 12);

struct AbbrSectionHeader {
  uint32_t keyCount;
  uint32_t wordRefCount;
  uint32_t reserved[2];
};
static_assert(sizeof(AbbrSectionHeader) == 16);

struct AbbrEntry {
  uint32_t key;
  uint32_t refStart;
  uint32_t refCount;
};
static_assert(sizeof(AbbrEntry) == 12);

struct BigrSectionHeader {
  uint32_t wordCount;
  uint32_t bigramCount;
  uint32_t reserved[2];
};
static_assert(sizeof(BigrSectionHeader) == 16);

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

struct EmojSectionHeader {
  uint32_t entryCount;
  uint32_t stringPoolBytes;
  uint32_t reserved[2];
};
static_assert(sizeof(EmojSectionHeader) == 16);

struct EmojEntry {
  uint32_t keyOff;
  uint32_t valOff;
  uint16_t keyLen;
  uint16_t valLen;
};
static_assert(sizeof(EmojEntry) == 12);

struct LatnSectionHeader {
  uint32_t entryCount;
  uint32_t stringPoolBytes;
  uint32_t reserved[2];
};
static_assert(sizeof(LatnSectionHeader) == 16);

struct LatnEntry {
  uint32_t keyOff;
  uint32_t valOff;
  uint16_t keyLen;
  uint16_t valLen;
  int16_t scoreQ8;
  uint8_t kind;  // 0 = English, 1 = CN-EN hybrid, 2 = Pinned Han shortcut
  uint8_t flags;
};
static_assert(sizeof(LatnEntry) == 16);

// Special marker for direct single-posting leaves in Trie edgeTarget[].
inline constexpr uint32_t kTrieLeafBit = 0x80000000u;

inline uint32_t postingWordId(uint32_t packed) { return packed & 0xFFFFFu; }
inline float postingReadingPenalty(uint32_t packed) { return static_cast<float>(packed >> 20) / 64.0f; }

inline uint32_t packAbbrKey(const uint8_t *inits, size_t len) {
  uint32_t key = static_cast<uint32_t>(len) << 25;
  for (size_t i = 0; i < len && i < 5; ++i) key |= static_cast<uint32_t>(inits[i] & 0x1Fu) << (20 - i * 5);
  return key;
}

// Initial IDs (1..26): a,b,c,ch,d,e,f,g,h,j,k,l,m,n,o,p,q,r,s,sh,t,w,x,y,z,zh
uint8_t initialIdOf(std::string_view s);

// Standard 9-key (T9 / 九宫格) phone keypad mapping: 2=abc .. 9=wxyz (returns 0 for non-letters).
constexpr char letterToNineKey(char c) {
  switch (c) {
    case 'a': case 'b': case 'c': return '2';
    case 'd': case 'e': case 'f': return '3';
    case 'g': case 'h': case 'i': return '4';
    case 'j': case 'k': case 'l': return '5';
    case 'm': case 'n': case 'o': return '6';
    case 'p': case 'q': case 'r': case 's': return '7';
    case 't': case 'u': case 'v': return '8';
    case 'w': case 'x': case 'y': case 'z': return '9';
    default: return 0;
  }
}

inline std::string toNineKeyDigits(std::string_view s) {
  std::string out;
  out.reserve(s.size());
  for (char c : s) {
    const char d = letterToNineKey(c);
    if (!d) return {};
    out.push_back(d);
  }
  return out;
}

struct LatinMatch {
  std::string_view text;
  float score;
  uint8_t kind;
};

class PinyinDict {
 public:
  PinyinDict() = default;
  ~PinyinDict();
  PinyinDict(const PinyinDict &) = delete;
  PinyinDict &operator=(const PinyinDict &) = delete;

  // Opens a zh.dict file (or subrange [offset, offset+length) of a larger file such as an APK).
  bool openFile(const std::string &path, int64_t offset = 0, int64_t length = 0);
  // Opens a zh.dict from an owned byte buffer (useful for unit tests).
  bool openBuffer(std::vector<uint8_t> bytes);
  void close();

  bool valid() const { return valid_; }
  bool verifyChecksum() const;

  // --- SYLB ---
  uint16_t syllableCount() const { return sylCount_ > 0 ? static_cast<uint16_t>(sylCount_ - 1) : 0; }
  const SylEntry &syllable(uint16_t sylId) const { return syls_[sylId]; }
  std::string_view syllableText(uint16_t sylId) const {
    return sylId < sylCount_ ? std::string_view(syls_[sylId].text, syls_[sylId].len) : std::string_view{};
  }
  // Exact lookup with spelling alias normalization (lue->lve, nue->nve, jv/qv/xv/yv->ju/qu/xu/yu). Returns 0 if not found.
  uint16_t findSyllable(std::string_view s) const;
  // Returns contiguous [lo, hi] inclusive range of SyllableIds starting with prefix (or {1, 0} if empty).
  std::pair<uint16_t, uint16_t> syllablePrefixRange(std::string_view prefix) const;

  // --- CHAR ---
  std::span<const uint16_t> charReadingIds(char32_t cp) const;
  std::vector<std::string> charReadings(char32_t cp) const;
  char32_t charCodepoint(uint16_t charId) const { return charId < charCount_ ? charCps_[charId] : 0; }

  // --- WORD ---
  uint32_t wordCount() const { return wordCount_; }
  std::string wordText(uint32_t wordId) const;
  uint16_t wordCharLen(uint32_t wordId) const { return wordId < wordCount_ ? words_[wordId].charLen : 0; }
  float wordUnigram(uint32_t wordId) const {
    return wordId < wordCount_ ? static_cast<float>(words_[wordId].unigramQ8) / 256.0f : -20.0f;
  }
  // Exact surface lookup for a 1..4 Han codepoint word via CHAR readings + SYLB trie. Returns UINT32_MAX if absent.
  uint32_t findWordId(std::span<const char32_t> cps) const;
  // Resolves the longest matching trailing 1..4 Han-character word in simplifiedContext that has outgoing bigrams
  // (stopping at whitespace/punctuation/non-Han). Returns UINT32_MAX if none matches.
  uint32_t resolveTrailingWordId(std::string_view simplifiedContext) const;

  // --- TRIE + POST ---
  uint32_t trieNodeCount() const { return trieNodeCount_; }
  // Advances from an internal node (nodeIdx < trieNodeCount_) along sylId.
  // Sets outTarget (either an internal node index or a kTrieLeafBit direct posting) and returns true if found.
  bool trieStep(uint32_t nodeIdx, uint16_t sylId, uint32_t &outTarget) const;
  // Iterates all children of internal nodeIdx whose sylId is in [loSyl, hiSyl].
  // Callback signature: void(uint16_t sylId, uint32_t target).
  template <typename Fn>
  void trieRange(uint32_t nodeIdx, uint16_t loSyl, uint16_t hiSyl, Fn &&fn) const;
  // Returns postings for either an internal node or a kTrieLeafBit direct-posting leaf.
  std::span<const uint32_t> postingsFor(uint32_t target) const;

  // --- ABBR ---
  std::span<const uint32_t> abbrLookup(uint32_t abbrKey) const;

  // --- BIGR ---
  bool hasBigrams(uint32_t prevWordId) const;
  std::optional<float> bigramLogProb(uint32_t prevWordId, uint32_t nextWordId) const;

  // --- CONV (OpenCC s2t & t2s) ---
  std::string toTraditional(std::string_view s) const;
  std::string toSimplified(std::string_view s) const;

  // --- EMOJ ---
  std::vector<std::string> lookupEmoji(std::string_view hanWord) const;

  // --- LATN ---
  std::vector<LatinMatch> lookupLatin(std::string_view lowerAscii) const;

 private:
  bool parseMapped(const uint8_t *base, size_t size);
  std::string convertOpenCC(std::string_view s, const ConvChar *chars, uint32_t charCount,
                            const ConvPhrase *phrases, uint32_t phraseCount, uint32_t maxPhraseBytes) const;

  // Mapping storage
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

  // Section pointers (all bounds-checked on load)
  const SylEntry *syls_ = nullptr;
  uint32_t sylCount_ = 0;

  const uint32_t *charCps_ = nullptr;
  const uint32_t *charReadOffs_ = nullptr;
  const uint16_t *charReadSyls_ = nullptr;
  uint32_t charCount_ = 0;
  uint32_t charReadCount_ = 0;

  const WordMeta *words_ = nullptr;
  const uint16_t *wordChars_ = nullptr;
  uint32_t wordCount_ = 0;
  uint32_t wordTotalChars_ = 0;

  const TrieNode *trieNodes_ = nullptr;
  const uint32_t *trieEdgeTarget_ = nullptr;
  const uint16_t *trieEdgeSyl_ = nullptr;
  uint32_t trieNodeCount_ = 0;
  uint32_t trieEdgeCount_ = 0;

  const uint32_t *postings_ = nullptr;
  uint32_t postingCount_ = 0;

  const AbbrEntry *abbrEntries_ = nullptr;
  const uint32_t *abbrWords_ = nullptr;
  uint32_t abbrCount_ = 0;
  uint32_t abbrWordCount_ = 0;

  const uint32_t *bigrOffsets_ = nullptr;
  const uint32_t *bigrEntries_ = nullptr;
  uint32_t bigrWordCount_ = 0;
  uint32_t bigrCount_ = 0;

  const ConvChar *s2tChars_ = nullptr;
  const ConvChar *t2sChars_ = nullptr;
  const ConvPhrase *s2tPhrases_ = nullptr;
  const ConvPhrase *t2sPhrases_ = nullptr;
  const char *convPool_ = nullptr;
  uint32_t s2tCharCount_ = 0, t2sCharCount_ = 0;
  uint32_t s2tPhraseCount_ = 0, t2sPhraseCount_ = 0;
  uint32_t s2tMaxPhraseBytes_ = 0, t2sMaxPhraseBytes_ = 0;
  uint32_t convPoolBytes_ = 0;

  const EmojEntry *emojEntries_ = nullptr;
  const char *emojPool_ = nullptr;
  uint32_t emojCount_ = 0;
  uint32_t emojPoolBytes_ = 0;

  const LatnEntry *latnEntries_ = nullptr;
  const char *latnPool_ = nullptr;
  uint32_t latnCount_ = 0;
  uint32_t latnPoolBytes_ = 0;
};

template <typename Fn>
void PinyinDict::trieRange(uint32_t nodeIdx, uint16_t loSyl, uint16_t hiSyl, Fn &&fn) const {
  if (!valid_ || nodeIdx >= trieNodeCount_ || loSyl > hiSyl) return;
  const TrieNode &node = trieNodes_[nodeIdx];
  if (static_cast<size_t>(node.childStart) + node.childCount > trieEdgeCount_) return;
  const uint16_t *begin = trieEdgeSyl_ + node.childStart;
  // Binary search for first edge >= loSyl
  size_t lo = 0, hi = node.childCount;
  while (lo < hi) {
    size_t mid = lo + (hi - lo) / 2;
    if (begin[mid] < loSyl) lo = mid + 1;
    else hi = mid;
  }
  for (size_t i = lo; i < node.childCount && begin[i] <= hiSyl; ++i) {
    fn(begin[i], trieEdgeTarget_[node.childStart + i]);
  }
}

// Compute IEEE CRC-32 (shared with unit tests that build in-memory zh.dict fixtures).
uint32_t crc32(const uint8_t *data, size_t len);

}  // namespace sebtype::pinyin
