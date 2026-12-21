// SebType core: Japanese user learning store, importer, CRDT merge, and Mozc migration. Apache-2.0, SebType.
#include "ja_store.h"

#include <algorithm>
#include <cerrno>
#include <charconv>
#include <chrono>
#include <filesystem>
#include <fstream>
#include <sstream>

#ifdef _WIN32
#define NOMINMAX
#include <windows.h>
#elif !defined(__ANDROID__)
#include <iconv.h>
#endif

namespace sebtype::ja {

namespace fs = std::filesystem;

namespace {

fs::path pathFromUtf8(std::string_view s) {
  return fs::path(std::u8string(reinterpret_cast<const char8_t *>(s.data()), s.size()));
}

std::string pathToUtf8(const fs::path &p) {
  const auto u8 = p.u8string();
  return std::string(reinterpret_cast<const char *>(u8.data()), u8.size());
}

bool readFileToString(const fs::path &p, std::string &out) {
  std::error_code ec;
  if (fs::is_directory(p, ec)) return false;
  std::ifstream f(p, std::ios::binary);
  if (!f) return false;
  std::ostringstream ss;
  ss << f.rdbuf();
  if (f.bad()) return false;
  out = ss.str();
  return true;
}

bool atomicWriteFile(const fs::path &p, std::string_view data) {
  std::error_code ec;
  fs::create_directories(p.parent_path(), ec);
  fs::path tmp = p;
  tmp += ".tmp";
  {
    std::ofstream f(tmp, std::ios::binary | std::ios::trunc);
    if (!f) return false;
    f.write(data.data(), static_cast<std::streamsize>(data.size()));
    f.flush();
    if (!f) return false;
  }
  fs::rename(tmp, p, ec);
  if (ec) {
    fs::remove(tmp, ec);
    return false;
  }
  return true;
}

bool parseI64(std::string_view s, int64_t &out) {
  if (s.empty()) return false;
  const auto [ptr, ec] = std::from_chars(s.data(), s.data() + s.size(), out);
  return ec == std::errc() && ptr == s.data() + s.size();
}

bool parseI32(std::string_view s, int32_t &out) {
  if (s.empty()) return false;
  const auto [ptr, ec] = std::from_chars(s.data(), s.data() + s.size(), out);
  return ec == std::errc() && ptr == s.data() + s.size();
}

std::string sanitizeField(std::string_view s) {
  std::string out;
  out.reserve(s.size());
  for (char c : s) {
    if (c == '\t' || c == '\r' || c == '\n') continue;
    out.push_back(c);
  }
  return out;
}

std::string_view trimView(std::string_view s) {
  while (!s.empty() && (s.front() == ' ' || s.front() == '\t' || s.front() == '\r')) s.remove_prefix(1);
  while (!s.empty() && (s.back() == ' ' || s.back() == '\t' || s.back() == '\r')) s.remove_suffix(1);
  return s;
}

std::vector<std::string_view> splitTab(std::string_view line) {
  std::vector<std::string_view> out;
  size_t pos = 0;
  while (true) {
    const size_t tab = line.find('\t', pos);
    if (tab == std::string_view::npos) {
      out.push_back(line.substr(pos));
      break;
    }
    out.push_back(line.substr(pos, tab - pos));
    pos = tab + 1;
  }
  return out;
}

// Parse one RFC-4180 CSV line (used for Kotoeri / macOS text dictionaries: "reading","surface","pos").
std::vector<std::string> parseCsvLine(std::string_view line) {
  std::vector<std::string> fields;
  size_t i = 0;
  while (i < line.size()) {
    std::string field;
    if (line[i] == '"') {
      ++i;
      while (i < line.size()) {
        if (line[i] == '"') {
          if (i + 1 < line.size() && line[i + 1] == '"') {
            field.push_back('"');
            i += 2;
          } else {
            ++i;
            break;
          }
        } else {
          field.push_back(line[i++]);
        }
      }
      while (i < line.size() && line[i] != ',') ++i;
      if (i < line.size() && line[i] == ',') ++i;
    } else {
      const size_t comma = line.find(',', i);
      if (comma == std::string_view::npos) {
        field = std::string(line.substr(i));
        i = line.size();
      } else {
        field = std::string(line.substr(i, comma - i));
        i = comma + 1;
      }
    }
    fields.push_back(std::move(field));
  }
  return fields;
}

// --- Encoding Detection & Decoding for External Japanese User Dictionaries (UTF-8 / UTF-16 LE&BE / Shift-JIS) ---

bool isValidUtf8(std::string_view s) {
  size_t i = 0;
  while (i < s.size()) {
    const uint8_t c = static_cast<uint8_t>(s[i]);
    if (c < 0x80) {
      ++i;
      continue;
    }
    size_t len = 0;
    uint32_t cp = 0;
    uint32_t minCp = 0;
    if ((c & 0xE0) == 0xC0) {
      len = 2;
      cp = c & 0x1F;
      minCp = 0x80;
    } else if ((c & 0xF0) == 0xE0) {
      len = 3;
      cp = c & 0x0F;
      minCp = 0x800;
    } else if ((c & 0xF8) == 0xF0) {
      len = 4;
      cp = c & 0x07;
      minCp = 0x10000;
    } else {
      return false;
    }
    if (i + len > s.size()) return false;
    for (size_t k = 1; k < len; ++k) {
      const uint8_t b = static_cast<uint8_t>(s[i + k]);
      if ((b & 0xC0) != 0x80) return false;
      cp = (cp << 6) | (b & 0x3F);
    }
    if (cp < minCp || cp > 0x10FFFF || (cp >= 0xD800 && cp <= 0xDFFF)) return false;
    i += len;
  }
  return true;
}

std::string decodeUtf16(std::string_view raw, bool bigEndian) {
  std::string out;
  out.reserve(raw.size());
  size_t i = 0;
  auto readUnit = [&](size_t pos) -> uint16_t {
    const uint8_t a = static_cast<uint8_t>(raw[pos]);
    const uint8_t b = static_cast<uint8_t>(raw[pos + 1]);
    return bigEndian ? static_cast<uint16_t>((a << 8) | b) : static_cast<uint16_t>(a | (b << 8));
  };
  while (i + 1 < raw.size()) {
    const uint16_t u1 = readUnit(i);
    i += 2;
    if (u1 >= 0xD800 && u1 <= 0xDBFF && i + 1 < raw.size()) {
      const uint16_t u2 = readUnit(i);
      if (u2 >= 0xDC00 && u2 <= 0xDFFF) {
        i += 2;
        const char32_t cp = 0x10000u + ((static_cast<char32_t>(u1 - 0xD800) << 10) | static_cast<char32_t>(u2 - 0xDC00));
        appendUtf8(cp, out);
        continue;
      }
    }
    appendUtf8(u1, out);
  }
  return out;
}

std::string decodeShiftJisToUtf8(std::string_view raw) {
  if (raw.empty()) return {};
#ifdef _WIN32
  int wlen = MultiByteToWideChar(932, 0, raw.data(), static_cast<int>(raw.size()), nullptr, 0);
  if (wlen > 0) {
    std::wstring ws(static_cast<size_t>(wlen), L'\0');
    MultiByteToWideChar(932, 0, raw.data(), static_cast<int>(raw.size()), ws.data(), wlen);
    int ulen = WideCharToMultiByte(CP_UTF8, 0, ws.data(), wlen, nullptr, 0, nullptr, nullptr);
    if (ulen > 0) {
      std::string out(static_cast<size_t>(ulen), '\0');
      WideCharToMultiByte(CP_UTF8, 0, ws.data(), wlen, out.data(), ulen, nullptr, nullptr);
      return out;
    }
  }
#elif !defined(__ANDROID__)
  iconv_t cd = iconv_open("UTF-8//IGNORE", "CP932");
  if (cd == reinterpret_cast<iconv_t>(-1)) cd = iconv_open("UTF-8", "SHIFT_JIS");
  if (cd != reinterpret_cast<iconv_t>(-1)) {
    std::string out;
    out.resize(raw.size() * 3 + 16);
    char *inPtr = const_cast<char *>(raw.data());
    size_t inLeft = raw.size();
    char *outPtr = out.data();
    size_t outLeft = out.size();
    while (inLeft > 0) {
      const size_t r = iconv(cd, &inPtr, &inLeft, &outPtr, &outLeft);
      if (r == static_cast<size_t>(-1)) {
        if (errno == E2BIG) {
          const size_t used = static_cast<size_t>(outPtr - out.data());
          out.resize(out.size() * 2);
          outPtr = out.data() + used;
          outLeft = out.size() - used;
          continue;
        }
        // Skip invalid byte and continue
        ++inPtr;
        --inLeft;
      }
    }
    const size_t used = static_cast<size_t>(outPtr - out.data());
    iconv_close(cd);
    out.resize(used);
    return out;
  }
#endif
  // Pure C++ fallback (used on Android if a raw Shift-JIS file is passed directly):
  // decodes ASCII, half-width katakana (0xA1..0xDF), and Shift-JIS hiragana/katakana (0x82/0x83).
  std::string out;
  out.reserve(raw.size() * 2);
  for (size_t i = 0; i < raw.size();) {
    const uint8_t b1 = static_cast<uint8_t>(raw[i]);
    if (b1 < 0x80) {
      out.push_back(static_cast<char>(b1));
      ++i;
    } else if (b1 >= 0xA1 && b1 <= 0xDF) {
      appendUtf8(0xFF61u + (b1 - 0xA1u), out);
      ++i;
    } else if (i + 1 < raw.size()) {
      const uint8_t b2 = static_cast<uint8_t>(raw[i + 1]);
      if (b1 == 0x82 && b2 >= 0x9F && b2 <= 0xF1) {
        appendUtf8(0x3041u + (b2 - 0x9Fu), out);
      } else if (b1 == 0x83 && b2 >= 0x40 && b2 <= 0x96 && b2 != 0x7F) {
        const uint32_t idx = b2 < 0x7F ? (b2 - 0x40u) : (b2 - 0x41u);
        appendUtf8(0x30A1u + idx, out);
      } else {
        appendUtf8(0xFFFDu, out);
      }
      i += 2;
    } else {
      ++i;
    }
  }
  return out;
}

std::string normalizeUserDictEncoding(std::string_view raw) {
  // 1. UTF-8 BOM
  if (raw.starts_with("\xEF\xBB\xBF")) return std::string(raw.substr(3));
  // 2. UTF-16 LE BOM
  if (raw.size() >= 2 && static_cast<uint8_t>(raw[0]) == 0xFF && static_cast<uint8_t>(raw[1]) == 0xFE) {
    return decodeUtf16(raw.substr(2), /*bigEndian=*/false);
  }
  // 3. UTF-16 BE BOM
  if (raw.size() >= 2 && static_cast<uint8_t>(raw[0]) == 0xFE && static_cast<uint8_t>(raw[1]) == 0xFF) {
    return decodeUtf16(raw.substr(2), /*bigEndian=*/true);
  }
  // 4. BOM-less UTF-16 heuristic (null bytes in ASCII positions on even/odd indices)
  const size_t probe = std::min<size_t>(raw.size(), 256);
  size_t oddNulls = 0, evenNulls = 0;
  for (size_t i = 0; i < probe; ++i) {
    if (raw[i] == '\0') {
      if (i & 1) ++oddNulls;
      else ++evenNulls;
    }
  }
  if (oddNulls >= 4 && evenNulls == 0) return decodeUtf16(raw, /*bigEndian=*/false);
  if (evenNulls >= 4 && oddNulls == 0) return decodeUtf16(raw, /*bigEndian=*/true);
  // 5. Valid UTF-8
  if (isValidUtf8(raw)) return std::string(raw);
  // 6. Legacy Shift-JIS / CP932 (ATOK / MS-IME exports)
  return decodeShiftJisToUtf8(raw);
}

// --- Zero-dependency Protobuf Wire Reader (for Mozc user_dictionary.db & config1.db) ---

struct ProtoField {
  uint32_t number = 0;
  uint8_t wireType = 0;
  uint64_t varint = 0;
  std::string_view bytes;
};

bool readVarint(std::string_view b, size_t &i, uint64_t &out) {
  uint64_t n = 0;
  unsigned shift = 0;
  while (i < b.size()) {
    const uint8_t c = static_cast<uint8_t>(b[i++]);
    n |= static_cast<uint64_t>(c & 0x7Fu) << shift;
    if ((c & 0x80u) == 0) {
      out = n;
      return true;
    }
    shift += 7;
    if (shift >= 64) return false;
  }
  return false;
}

bool parseProtoFields(std::string_view b, std::vector<ProtoField> &out) {
  out.clear();
  size_t i = 0;
  while (i < b.size()) {
    uint64_t key = 0;
    if (!readVarint(b, i, key)) return false;
    ProtoField f;
    f.number = static_cast<uint32_t>(key >> 3);
    f.wireType = static_cast<uint8_t>(key & 7u);
    if (f.wireType == 0) {
      if (!readVarint(b, i, f.varint)) return false;
    } else if (f.wireType == 1) {
      if (i + 8 > b.size()) return false;
      i += 8;
    } else if (f.wireType == 2) {
      uint64_t len = 0;
      if (!readVarint(b, i, len) || len > b.size() - i) return false;
      f.bytes = b.substr(i, static_cast<size_t>(len));
      i += static_cast<size_t>(len);
    } else if (f.wireType == 5) {
      if (i + 4 > b.size()) return false;
      i += 4;
    } else {
      return false;
    }
    out.push_back(f);
  }
  return true;
}

}  // namespace

// --- Static Parsers / Formatters ---

std::vector<JaLearnedEntry> JaStore::parseLearnedTsv(std::string_view content) {
  std::vector<JaLearnedEntry> out;
  if (content.starts_with("\xEF\xBB\xBF")) content.remove_prefix(3);
  if (content.starts_with(kHeader)) content.remove_prefix(kHeader.size());
  while (!content.empty()) {
    const size_t nl = content.find('\n');
    std::string_view line = nl == std::string_view::npos ? content : content.substr(0, nl);
    if (nl == std::string_view::npos) content = {};
    else content.remove_prefix(nl + 1);
    if (!line.empty() && line.back() == '\r') line.remove_suffix(1);
    if (line.empty() || line[0] == '#') continue;
    const auto cols = splitTab(line);
    if (cols.size() < 4) continue;
    int32_t commits = 0;
    int64_t lastTime = 0;
    if (cols[0].empty() || cols[1].empty() || !parseI32(cols[2], commits) || !parseI64(cols[3], lastTime)) continue;
    bool deleted = false;
    if (cols.size() >= 5 && (cols[4] == "1" || cols[4] == "true")) deleted = true;
    out.push_back({std::string(cols[0]), std::string(cols[1]), commits, lastTime, deleted});
  }
  return out;
}

std::vector<JaLearnedEntry> JaStore::parseMozcLearnedTxt(std::string_view content) {
  std::vector<JaLearnedEntry> out;
  if (content.starts_with("\xEF\xBB\xBF")) content.remove_prefix(3);
  if (!content.starts_with(kMozcLearnedHeader)) return out;
  content.remove_prefix(kMozcLearnedHeader.size());
  while (!content.empty()) {
    const size_t nl = content.find('\n');
    if (nl == std::string_view::npos) break;  // incomplete trailing line ignored (matches mozc_learned.cpp)
    std::string_view line = content.substr(0, nl);
    content.remove_prefix(nl + 1);
    if (!line.empty() && line.back() == '\r') line.remove_suffix(1);
    const auto cols = splitTab(line);
    if (cols.size() != 3 || cols[0].empty() || cols[1].empty()) continue;
    int64_t t = 0;
    if (!parseI64(cols[2], t)) continue;
    out.push_back({std::string(cols[0]), std::string(cols[1]), 1, t, false});
  }
  return out;
}

std::string JaStore::formatLearnedTsv(const std::vector<JaLearnedEntry> &entries) {
  std::string out(kHeader);
  for (const auto &e : entries) {
    out += sanitizeField(e.reading);
    out.push_back('\t');
    out += sanitizeField(e.surface);
    out.push_back('\t');
    out += std::to_string(e.commits);
    out.push_back('\t');
    out += std::to_string(e.lastTime);
    out.push_back('\t');
    out.push_back(e.deleted ? '1' : '0');
    out.push_back('\n');
  }
  return out;
}

JaForgottenState JaStore::parseForgotten(std::string_view content) {
  JaForgottenState st;
  if (content.starts_with("\xEF\xBB\xBF")) content.remove_prefix(3);
  bool first = true;
  while (!content.empty()) {
    const size_t nl = content.find('\n');
    std::string_view line = nl == std::string_view::npos ? content : content.substr(0, nl);
    if (nl == std::string_view::npos) content = {};
    else content.remove_prefix(nl + 1);
    if (!line.empty() && line.back() == '\r') line.remove_suffix(1);
    if (first) {
      first = false;
      int64_t t = 0;
      if (parseI64(line, t)) st.here = t;
    } else {
      const size_t tab = line.find('\t');
      int64_t t = 0;
      if (tab != std::string_view::npos && tab > 0 && parseI64(line.substr(tab + 1), t)) {
        st.devices[std::string(line.substr(0, tab))] = t;
      }
    }
  }
  return st;
}

std::string JaStore::formatForgotten(const JaForgottenState &state) {
  std::string out = std::to_string(state.here) + "\n";
  for (const auto &[dev, t] : state.devices) {
    out += sanitizeField(dev) + "\t" + std::to_string(t) + "\n";
  }
  return out;
}

uint16_t JaStore::parsePosType(std::string_view posText) {
  posText = trimView(posText);
  if (posText.empty()) return kPosNoun;
  int32_t num = -1;
  if (parseI32(posText, num) && num >= 0 && num <= 44) return static_cast<uint16_t>(num);

  // Mozc, MS-IME, ATOK, and Kotoeri POS names -> canonical Mozc PosType (0..44)
  static const std::unordered_map<std::string_view, uint16_t> kPosMap = {
      // Japanese Mozc / MS-IME / ATOK / Kotoeri labels
      {"品詞なし", 0},       {"名詞", 1},          {"普通名詞", 1},       {"短縮よみ", 2},
      {"サジェストのみ", 3}, {"固有名詞", 4},      {"人名", 5},           {"姓", 6},
      {"名", 7},             {"組織", 8},          {"地名", 9},           {"地名その他", 9},
      {"名詞サ変", 10},      {"さ変名詞", 10},     {"サ変名詞", 10},      {"名詞形動", 11},
      {"形容動詞", 11},      {"数", 12},           {"アルファベット", 13},{"記号", 14},
      {"顔文字", 15},        {"副詞", 16},         {"連体詞", 17},        {"接続詞", 18},
      {"感動詞", 19},        {"接頭語", 20},       {"助数詞", 21},        {"接尾一般", 22},
      {"接尾語", 22},        {"接尾人名", 23},     {"接尾地名", 24},      {"動詞ワ行五段", 25},
      {"動詞カ行五段", 26},  {"動詞サ行五段", 27}, {"動詞タ行五段", 28},  {"動詞ナ行五段", 29},
      {"動詞マ行五段", 30},  {"動詞ラ行五段", 31}, {"動詞ガ行五段", 32},  {"動詞バ行五段", 33},
      {"動詞ハ行四段", 34},  {"動詞一段", 35},     {"動詞カ変", 36},      {"動詞サ変", 37},
      {"動詞ザ変", 38},      {"動詞ラ変", 39},     {"形容詞", 40},        {"終助詞", 41},
      {"句読点", 42},        {"独立語", 43},       {"抑制単語", 44},
      // English enum names
      {"NO_POS", 0},         {"NOUN", 1},          {"ABBREVIATION", 2},   {"SUGGESTION_ONLY", 3},
      {"PROPER_NOUN", 4},    {"PERSONAL_NAME", 5}, {"FAMILY_NAME", 6},    {"FIRST_NAME", 7},
      {"ORGANIZATION_NAME", 8}, {"PLACE_NAME", 9}, {"SA_IRREGULAR_CONJUGATION_NOUN", 10},
      {"ADJECTIVE_VERBAL_NOUN", 11}, {"NUMBER", 12}, {"ALPHABET", 13},    {"SYMBOL", 14},
      {"EMOTICON", 15},      {"ADVERB", 16},       {"PRENOUN_ADJECTIVAL", 17}, {"CONJUNCTION", 18},
      {"INTERJECTION", 19},  {"PREFIX", 20},       {"COUNTER_SUFFIX", 21},{"GENERIC_SUFFIX", 22},
      {"PERSON_NAME_SUFFIX", 23}, {"PLACE_NAME_SUFFIX", 24}, {"ADJECTIVE", 40},
      {"SENTENCE_ENDING_PARTICLE", 41}, {"PUNCTUATION", 42}, {"FREE_STANDING_WORD", 43},
      {"SUPPRESSION_WORD", 44},
  };
  if (auto it = kPosMap.find(posText); it != kPosMap.end()) return it->second;
  // Substring fallbacks for MS-IME / ATOK compound labels (e.g. "名詞*" / "人名*" / "地名*" / "抑制*")
  if (posText.find("抑制") != std::string_view::npos) return kPosSuppressionWord;
  if (posText.find("顔文字") != std::string_view::npos) return 15;
  if (posText.find("人名") != std::string_view::npos) return 5;
  if (posText.find("地名") != std::string_view::npos) return 9;
  if (posText.find("組織") != std::string_view::npos || posText.find("団体") != std::string_view::npos) return 8;
  if (posText.find("固有") != std::string_view::npos) return 4;
  if (posText.find("短縮") != std::string_view::npos) return 2;
  if (posText.find("副詞") != std::string_view::npos) return 16;
  return kPosNoun;
}

std::vector<JaUserWord> JaStore::parseUserDictText(std::string_view rawContent) {
  std::vector<JaUserWord> out;
  const std::string decoded = normalizeUserDictEncoding(rawContent);
  std::string_view content(decoded);

  while (!content.empty()) {
    const size_t nl = content.find('\n');
    std::string_view line = nl == std::string_view::npos ? content : content.substr(0, nl);
    if (nl == std::string_view::npos) content = {};
    else content.remove_prefix(nl + 1);
    if (!line.empty() && line.back() == '\r') line.remove_suffix(1);
    if (line.empty()) continue;
    // Skip comments and MS-IME / ATOK header lines
    if (line[0] == '#' || line[0] == '!' || line.starts_with("//")) continue;

    std::string reading, surface, posStr, comment;
    if (line.find('\t') != std::string_view::npos) {
      // TSV format: Mozc / MS-IME / ATOK
      const auto cols = splitTab(line);
      if (cols.size() < 2) continue;
      reading = std::string(trimView(cols[0]));
      surface = std::string(trimView(cols[1]));
      if (cols.size() >= 3) posStr = std::string(trimView(cols[2]));
      if (cols.size() >= 4) comment = std::string(trimView(cols[3]));
    } else if (line.find(',') != std::string_view::npos) {
      // CSV format: Kotoeri / macOS ("reading","surface","pos")
      const auto cols = parseCsvLine(line);
      if (cols.size() < 2) continue;
      reading = std::string(trimView(cols[0]));
      surface = std::string(trimView(cols[1]));
      if (cols.size() >= 3) posStr = std::string(trimView(cols[2]));
      if (cols.size() >= 4) comment = std::string(trimView(cols[3]));
    } else {
      continue;
    }

    if (reading.empty() || surface.empty()) continue;
    // Normalize katakana readings to hiragana (ATOK sometimes exports katakana readings)
    reading = katakanaToHiragana(reading);
    out.push_back({std::move(reading), std::move(surface), parsePosType(posStr), std::move(comment), false});
  }
  return out;
}

std::vector<JaStore::MozcProtoDict> JaStore::parseMozcUserDictionaryDb(std::string_view bytes) {
  std::vector<MozcProtoDict> result;
  std::vector<ProtoField> rootFields;
  if (!parseProtoFields(bytes, rootFields)) return result;

  for (const auto &rf : rootFields) {
    // UserDictionaryStorage.dictionaries = field 2 (length-delimited)
    if (rf.number != 2 || rf.wireType != 2) continue;
    std::vector<ProtoField> dictFields;
    if (!parseProtoFields(rf.bytes, dictFields)) continue;

    MozcProtoDict dict;
    for (const auto &df : dictFields) {
      if (df.number == 3 && df.wireType == 2) {
        dict.name = std::string(df.bytes);
      } else if (df.number == 4 && df.wireType == 2) {
        std::vector<ProtoField> entryFields;
        if (!parseProtoFields(df.bytes, entryFields)) continue;
        JaUserWord w;
        for (const auto &ef : entryFields) {
          if (ef.number == 1 && ef.wireType == 2) w.reading = katakanaToHiragana(ef.bytes);
          else if (ef.number == 2 && ef.wireType == 2) w.surface = std::string(ef.bytes);
          else if (ef.number == 4 && ef.wireType == 2) w.comment = std::string(ef.bytes);
          else if (ef.number == 5 && ef.wireType == 0 && ef.varint <= 44)
            w.posType = static_cast<uint16_t>(ef.varint);
        }
        if (!w.reading.empty() && !w.surface.empty()) dict.entries.push_back(std::move(w));
      }
    }
    result.push_back(std::move(dict));
  }
  return result;
}

std::optional<bool> JaStore::parseMozcConfigHalfWidthSpace(std::string_view bytes) {
  std::vector<ProtoField> fields;
  if (!parseProtoFields(bytes, fields)) return std::nullopt;
  std::optional<bool> res;
  for (const auto &f : fields) {
    // config.proto: space_character_form = 47 (FUNDAMENTAL_HALF_WIDTH = 2)
    if (f.number == 47 && f.wireType == 0) res = (f.varint == 2);
  }
  return res;
}

// --- JaStore Runtime Methods ---

int64_t JaStore::nowSec() const {
  if (clock_) return clock_();
  return std::chrono::duration_cast<std::chrono::seconds>(std::chrono::system_clock::now().time_since_epoch()).count();
}

void JaStore::init(const std::string &userDir, const std::string &legacyMozcDir, const JaDict *dict,
                   std::function<int64_t()> clock) {
  userDir_ = userDir;
  legacyMozcDir_ = legacyMozcDir;
  dict_ = dict;
  clock_ = std::move(clock);
  migratedHalfWidthSpace_.reset();
  if (!userDir_.empty()) {
    if (!legacyMozcDir_.empty()) migrateFromLegacyMozc();
    loadMigratedPrefs();
  }
  reload();
}

void JaStore::loadMigratedPrefs() {
  if (userDir_.empty()) return;
  std::string sbuf;
  if (!readFileToString(pathFromUtf8(userDir_) / "ja_migrated.stamp", sbuf)) return;
  std::string_view v(sbuf);
  if (v.starts_with("\xEF\xBB\xBF")) v.remove_prefix(3);
  while (!v.empty()) {
    const size_t nl = v.find('\n');
    std::string_view line = nl == std::string_view::npos ? v : v.substr(0, nl);
    if (nl == std::string_view::npos) v = {};
    else v.remove_prefix(nl + 1);
    if (!line.empty() && line.back() == '\r') line.remove_suffix(1);
    if (line == "half_width_space=1") migratedHalfWidthSpace_ = true;
    else if (line == "half_width_space=0") migratedHalfWidthSpace_ = false;
  }
}

void JaStore::migrateFromLegacyMozc() {
  std::error_code ec;
  const fs::path udir = pathFromUtf8(userDir_);
  const fs::path stamp = udir / "ja_migrated.stamp";
  if (fs::exists(stamp, ec)) return;
  const fs::path mdir = pathFromUtf8(legacyMozcDir_);
  if (!fs::is_directory(mdir, ec)) return;

  fs::create_directories(udir, ec);
  if (ec) return;

  bool allOk = true;

  // 1. Migrate mozc_learned.forgotten
  JaForgottenState fstate;
  const fs::path legacyForgotten = mdir / "mozc_learned.forgotten";
  if (std::error_code fec; fs::exists(legacyForgotten, fec)) {
    std::string fbuf;
    if (!readFileToString(legacyForgotten, fbuf)) {
      allOk = false;
    } else {
      fstate = parseForgotten(fbuf);
      if (!fs::exists(udir / "ja_learned.forgotten", ec)) {
        allOk &= atomicWriteFile(udir / "ja_learned.forgotten", formatForgotten(fstate));
      }
    }
  } else if (fec) {
    allOk = false;
  }

  // 2. Migrate this device's own mozc_learned.txt into ja_learned.tsv (never merge remote devices
  // into local ja_learned.tsv, which would apply the local forget cutoff to remote picks and inflate
  // commit counts on sync!). Instead, preserve each remote mozc_learned/<dev>.txt as a per-device file
  // under userDir/mozc_learned/<dev>.txt so reload() applies its own device watermark cleanly.
  if (!fs::exists(udir / "ja_learned.tsv", ec)) {
    const fs::path legacyLearned = mdir / "mozc_learned.txt";
    if (std::error_code lec; fs::exists(legacyLearned, lec)) {
      std::string lbuf;
      if (!readFileToString(legacyLearned, lbuf)) {
        allOk = false;
      } else {
        std::map<std::pair<std::string, std::string>, JaLearnedEntry> localMerged;
        for (const auto &e : parseMozcLearnedTxt(lbuf)) {
          if (fstate.here > 0 && e.lastTime <= fstate.here) continue;
          auto key = std::make_pair(e.reading, e.surface);
          auto it = localMerged.find(key);
          if (it == localMerged.end()) {
            localMerged.emplace(std::move(key), e);
          } else {
            it->second.commits += e.commits;
            it->second.lastTime = std::max(it->second.lastTime, e.lastTime);
          }
        }
        if (!localMerged.empty()) {
          std::vector<JaLearnedEntry> list;
          list.reserve(localMerged.size());
          for (const auto &[_, e] : localMerged) list.push_back(e);
          allOk &= atomicWriteFile(udir / "ja_learned.tsv", formatLearnedTsv(list));
        }
      }
    } else if (lec) {
      allOk = false;
    }
  }
  const fs::path othersDir = mdir / "mozc_learned";
  if (fs::is_directory(othersDir, ec)) {
    const fs::path dstOthers = udir / "mozc_learned";
    std::error_code oec;
    for (const auto &de : fs::directory_iterator(othersDir, oec)) {
      if (!de.is_regular_file() || de.path().extension() != ".txt") continue;
      const fs::path dstFile = dstOthers / de.path().filename();
      if (fs::exists(dstFile, ec)) continue;
      std::string obuf;
      if (!readFileToString(de.path(), obuf)) {
        allOk = false;
      } else {
        allOk &= atomicWriteFile(dstFile, obuf);
      }
    }
    if (oec) allOk = false;
  }

  // 3. Migrate user_dictionary.db (zero-dependency protobuf wire reader)
  const fs::path legacyUdb = mdir / "user_dictionary.db";
  if (std::error_code uec; fs::exists(legacyUdb, uec)) {
    std::string udb;
    if (!readFileToString(legacyUdb, udb)) {
      allOk = false;
    } else if (!udb.empty()) {
      const auto dicts = parseMozcUserDictionaryDb(udb);
      std::string myLines;
      std::string importedLines;
      for (const auto &d : dicts) {
        const bool isOurs = (d.name == "SebType" || d.name == "SebType sync");
        std::string &dst = isOurs ? myLines : importedLines;
        for (const auto &w : d.entries) {
          dst += sanitizeField(w.reading) + "\t" + sanitizeField(w.surface) + "\t" + std::to_string(w.posType);
          if (!w.comment.empty()) dst += "\t" + sanitizeField(w.comment);
          dst.push_back('\n');
        }
      }
      if (!myLines.empty() && !fs::exists(udir / "ja_my_words.tsv", ec)) {
        allOk &= atomicWriteFile(udir / "ja_my_words.tsv", myLines);
      }
      if (!importedLines.empty() && !fs::exists(udir / "ja_imported" / "mozc_migrated.tsv", ec)) {
        allOk &= atomicWriteFile(udir / "ja_imported" / "mozc_migrated.tsv", importedLines);
      }
    }
  } else if (uec) {
    allOk = false;
  }

  // 4. Read config1.db space_character_form and persist in stamp so it survives restart
  const fs::path legacyCfg = mdir / "config1.db";
  if (std::error_code cec; fs::exists(legacyCfg, cec)) {
    std::string cfg;
    if (!readFileToString(legacyCfg, cfg)) {
      allOk = false;
    } else if (!cfg.empty()) {
      migratedHalfWidthSpace_ = parseMozcConfigHalfWidthSpace(cfg);
    }
  } else if (cec) {
    allOk = false;
  }

  if (!allOk) return;  // Leave stamp unwritten so a transient/obstructed write retries cleanly next start!

  std::string stampText = "migrated=1\n";
  if (migratedHalfWidthSpace_.has_value()) {
    stampText += *migratedHalfWidthSpace_ ? "half_width_space=1\n" : "half_width_space=0\n";
  }
  atomicWriteFile(stamp, stampText);
}

void JaStore::reload() {
  // Flush dirty in-memory bigrams before clearing so reloads never drop unsaved transition learning.
  // If flushing fails (e.g. transient disk error), preserve the dirty bigrams in memory and merge back.
  if (bigramsDirty_ && !userDir_.empty()) saveBigrams();
  std::map<std::string, std::map<std::string, BigramVal>> pendingBigrams;
  const bool keepPendingBigrams = bigramsDirty_;
  if (keepPendingBigrams) pendingBigrams = std::move(bigrams_);

  own_.clear();
  synced_.clear();
  forgotten_ = {};
  userWords_.clear();
  bigrams_.clear();
  bigramsDirty_ = false;
  walWrites_ = 0;
  dirCreated_ = false;

  if (userDir_.empty()) {
    if (keepPendingBigrams) {
      bigrams_ = std::move(pendingBigrams);
      bigramsDirty_ = true;
    }
    rebuildIndex();
    return;
  }

  std::error_code ec;
  const fs::path udir = pathFromUtf8(userDir_);

  // 1. Forgotten watermarks
  std::string fbuf;
  if (readFileToString(udir / "ja_learned.forgotten", fbuf)) {
    forgotten_ = parseForgotten(fbuf);
  }

  // 2. Own ja_learned.tsv + .wal
  auto applyOwn = [&](const std::vector<JaLearnedEntry> &items) {
    for (const auto &e : items) {
      auto key = std::make_pair(e.reading, e.surface);
      auto it = own_.find(key);
      if (it == own_.end()) {
        own_.emplace(std::move(key), e);
      } else if (e.lastTime >= it->second.lastTime) {
        it->second = e;
      }
    }
  };
  std::string buf;
  if (readFileToString(udir / "ja_learned.tsv", buf)) applyOwn(parseLearnedTsv(buf));
  buf.clear();
  if (readFileToString(udir / "ja_learned.wal", buf)) {
    const auto walItems = parseLearnedTsv(buf);
    walWrites_ = static_cast<int>(walItems.size());
    applyOwn(walItems);
  }

  // 3. Other devices' synced records (ja_learned/<dev>.tsv and legacy mozc_learned/<dev>.txt)
  const fs::path syncDir = udir / "ja_learned";
  if (fs::is_directory(syncDir, ec)) {
    for (const auto &de : fs::directory_iterator(syncDir, ec)) {
      if (!de.is_regular_file()) continue;
      const auto ext = de.path().extension();
      if (ext != ".tsv" && ext != ".txt") continue;
      std::string sbuf;
      if (!readFileToString(de.path(), sbuf)) continue;
      const std::string dev = pathToUtf8(de.path().stem());
      std::string_view sv(sbuf);
      if (sv.starts_with("\xEF\xBB\xBF")) sv.remove_prefix(3);
      auto parsed = (ext == ".tsv" || sv.starts_with(kHeader)) ? parseLearnedTsv(sbuf) : parseMozcLearnedTxt(sbuf);
      synced_[dev] = std::move(parsed);
    }
  }
  const fs::path legacySyncDir = udir / "mozc_learned";
  if (fs::is_directory(legacySyncDir, ec)) {
    for (const auto &de : fs::directory_iterator(legacySyncDir, ec)) {
      if (!de.is_regular_file() || de.path().extension() != ".txt") continue;
      const std::string dev = pathToUtf8(de.path().stem());
      if (synced_.count(dev)) continue;
      std::string sbuf;
      if (readFileToString(de.path(), sbuf)) synced_[dev] = parseMozcLearnedTxt(sbuf);
    }
  }

  // 4. Static user dictionaries & bigrams.
  // Bigrams are single-writer (not synced across devices): if saveBigrams() failed before clearing,
  // keep the authoritative in-memory pendingBigrams directly so undone/decremented bigrams are not
  // resurrected from stale disk counts.
  loadUserWordFiles();
  if (keepPendingBigrams) {
    bigrams_ = std::move(pendingBigrams);
    bigramsDirty_ = true;
  } else {
    loadBigrams();
  }
  rebuildIndex();
}

void JaStore::loadUserWordFiles() {
  if (userDir_.empty()) return;
  std::error_code ec;
  const fs::path udir = pathFromUtf8(userDir_);

  std::string buf;
  if (readFileToString(udir / "ja_my_words.tsv", buf)) {
    auto words = parseUserDictText(buf);
    for (auto &w : words) {
      w.myWord = true;
      userWords_.push_back(std::move(w));
    }
  }

  const fs::path impDir = udir / "ja_imported";
  if (fs::is_directory(impDir, ec)) {
    std::vector<fs::path> files;
    for (const auto &de : fs::directory_iterator(impDir, ec)) {
      if (de.is_regular_file()) files.push_back(de.path());
    }
    std::sort(files.begin(), files.end());
    for (const auto &fp : files) {
      std::string ibuf;
      if (!readFileToString(fp, ibuf)) continue;
      auto words = parseUserDictText(ibuf);
      for (auto &w : words) {
        w.myWord = false;
        userWords_.push_back(std::move(w));
      }
    }
  }
}

void JaStore::loadBigrams() {
  if (userDir_.empty()) return;
  std::string buf;
  if (!readFileToString(pathFromUtf8(userDir_) / "ja_bigrams.tsv", buf)) return;
  std::string_view v(buf);
  if (v.starts_with("\xEF\xBB\xBF")) v.remove_prefix(3);
  while (!v.empty()) {
    const size_t nl = v.find('\n');
    std::string_view line = nl == std::string_view::npos ? v : v.substr(0, nl);
    if (nl == std::string_view::npos) v = {};
    else v.remove_prefix(nl + 1);
    if (!line.empty() && line.back() == '\r') line.remove_suffix(1);
    if (line.empty() || line[0] == '#') continue;
    const auto cols = splitTab(line);
    if (cols.size() < 4) continue;
    int32_t commits = 0;
    int64_t t = 0;
    if (!cols[0].empty() && !cols[1].empty() && parseI32(cols[2], commits) && parseI64(cols[3], t)) {
      bigrams_[std::string(cols[0])][std::string(cols[1])] = {commits, t};
    }
  }
}

void JaStore::saveBigrams() {
  if (userDir_.empty() || !bigramsDirty_) return;
  struct Row {
    std::string prev, next;
    int32_t commits;
    int64_t lastTime;
  };
  std::vector<Row> rows;
  for (const auto &[p, mp] : bigrams_) {
    for (const auto &[n, val] : mp) rows.push_back({p, n, val.commits, val.lastTime});
  }
  if (rows.size() > kMaxBigrams) {
    std::sort(rows.begin(), rows.end(), [](const Row &a, const Row &b) {
      return a.lastTime != b.lastTime ? a.lastTime > b.lastTime : a.commits > b.commits;
    });
    rows.resize(kMaxBigrams);
  }
  std::string out = "# SebType ja_bigrams 1\n";
  for (const auto &r : rows) {
    out += sanitizeField(r.prev) + "\t" + sanitizeField(r.next) + "\t" + std::to_string(r.commits) + "\t" +
           std::to_string(r.lastTime) + "\n";
  }
  if (atomicWriteFile(pathFromUtf8(userDir_) / "ja_bigrams.tsv", out)) bigramsDirty_ = false;
}

void JaStore::appendWal(const JaLearnedEntry &e) {
  if (userDir_.empty()) return;
  std::error_code ec;
  const fs::path udir = pathFromUtf8(userDir_);
  const fs::path walPath = udir / "ja_learned.wal";
  if (!dirCreated_) {
    fs::create_directories(udir, ec);
    if (!ec) dirCreated_ = true;
  }
  std::ofstream f(walPath, std::ios::binary | std::ios::app);
  if (!f) {
    fs::create_directories(udir, ec);
    f.open(walPath, std::ios::binary | std::ios::app);
    if (!f) return;
    dirCreated_ = true;
  }
  f << sanitizeField(e.reading) << '\t' << sanitizeField(e.surface) << '\t' << e.commits << '\t' << e.lastTime << '\t'
    << (e.deleted ? '1' : '0') << '\n';
  ++walWrites_;
#ifndef __ANDROID__
  if (walWrites_ >= kCompactThreshold) save();
#endif
  // On Android, defer full TSV compaction + fsync() to explicit save() (keyboard hide / idle / sync)
  // so typing commits never stall on flash fsync().
}

void JaStore::save() {
  if (userDir_.empty()) return;
  const fs::path udir = pathFromUtf8(userDir_);
  const fs::path tsv = udir / "ja_learned.tsv";
  const fs::path wal = udir / "ja_learned.wal";
  std::error_code ec;
  const bool hasDiskOwn = fs::exists(tsv, ec) || fs::exists(wal, ec);
  if (!own_.empty() || walWrites_ > 0 || hasDiskOwn) {
    std::vector<JaLearnedEntry> entries;
    entries.reserve(own_.size());
    for (const auto &[_, e] : own_) entries.push_back(e);
    if (entries.size() > kMaxLearned) {
      std::sort(entries.begin(), entries.end(), [](const JaLearnedEntry &a, const JaLearnedEntry &b) {
        return a.lastTime != b.lastTime ? a.lastTime > b.lastTime : a.commits > b.commits;
      });
      entries.resize(kMaxLearned);
      own_.clear();
      for (const auto &e : entries) own_[{e.reading, e.surface}] = e;
    }
    std::sort(entries.begin(), entries.end(), [](const JaLearnedEntry &a, const JaLearnedEntry &b) {
      if (a.reading != b.reading) return a.reading < b.reading;
      return a.surface < b.surface;
    });

    if (atomicWriteFile(tsv, formatLearnedTsv(entries))) {
      fs::remove(wal, ec);
      walWrites_ = 0;
    }
  }
  saveBigrams();
}

void JaStore::learn(std::string_view reading, std::string_view surface, bool learning, LearnUndoRecord *undoOut) {
  if (!learning || reading.empty() || surface.empty()) return;
  const std::string r = katakanaToHiragana(reading);
  const std::string s(surface);
  auto key = std::make_pair(r, s);
  auto it = own_.find(key);
  if (undoOut) {
    undoOut->reading = r;
    undoOut->surface = s;
    undoOut->hadPrev = (it != own_.end());
    if (undoOut->hadPrev) undoOut->prevEntry = it->second;
  }
  auto &e = own_[key];
  // Strictly advance past forgotten_.here (and any same-second prior tombstone) so a pick in the
  // same second as forget() or Ctrl+Delete is never hidden.
  int64_t ts = std::max(nowSec(), forgotten_.here > 0 ? forgotten_.here + 1 : 0);
  if (e.deleted && ts <= e.lastTime) ts = e.lastTime + 1;
  e.reading = r;
  e.surface = s;
  e.commits = e.deleted ? 1 : (e.commits + 1);
  e.lastTime = ts;
  e.deleted = false;
  appendWal(e);
  rebuildReading(r);
}

void JaStore::learnTransition(std::string_view prevSurface, std::string_view nextSurface, bool learning,
                              TransitionUndoRecord *undoOut) {
  if (!learning || prevSurface.empty() || nextSurface.empty()) return;
  if (undoOut) {
    undoOut->prevSurface = std::string(prevSurface);
    undoOut->nextSurface = std::string(nextSurface);
  }
  auto &val = bigrams_[std::string(prevSurface)][std::string(nextSurface)];
  val.commits += 1;
  val.lastTime = std::max(nowSec(), forgotten_.here > 0 ? forgotten_.here + 1 : 0);
  bigramsDirty_ = true;
}

void JaStore::rollbackLearn(const std::vector<LearnUndoRecord> &learns,
                            const std::vector<TransitionUndoRecord> &transitions) {
  if (learns.empty() && transitions.empty()) return;
  std::set<std::string> dirtyReadings;
  // Replay in reverse order in case the same (reading, surface) was learned twice in one commit.
  for (auto it = learns.rbegin(); it != learns.rend(); ++it) {
    auto key = std::make_pair(it->reading, it->surface);
    if (it->hadPrev) {
      own_[key] = it->prevEntry;
    } else {
      own_.erase(key);
    }
    dirtyReadings.insert(it->reading);
  }
  for (auto it = transitions.rbegin(); it != transitions.rend(); ++it) {
    auto pit = bigrams_.find(it->prevSurface);
    if (pit == bigrams_.end()) continue;
    auto nit = pit->second.find(it->nextSurface);
    if (nit == pit->second.end()) continue;
    if (nit->second.commits > 1) {
      nit->second.commits -= 1;
    } else {
      pit->second.erase(nit);
      if (pit->second.empty()) bigrams_.erase(pit);
    }
    bigramsDirty_ = true;
  }
  for (const auto &r : dirtyReadings) rebuildReading(r);
  if (!userDir_.empty()) save();  // rewrite cleanly so undone entries don't linger in .wal
}

bool JaStore::removeLearned(std::string_view reading, std::string_view surface) {
  if (reading.empty() || surface.empty()) return false;
  const std::string r = katakanaToHiragana(reading);
  const std::string s(surface);
  auto it = byReading_.find(r);
  bool foundLearned = false;
  int64_t existingTime = 0;
  if (it != byReading_.end()) {
    for (const auto &m : it->second) {
      if (m.surface == s && m.learned && !m.myWord) {
        foundLearned = true;
        existingTime = m.lastTime;
        break;
      }
    }
  }
  if (!foundLearned) return false;
  const int64_t ts = std::max({nowSec(), forgotten_.here > 0 ? forgotten_.here + 1 : 0, existingTime});
  auto &e = own_[{r, s}];
  e.reading = r;
  e.surface = s;
  e.commits = 0;
  e.lastTime = ts;
  e.deleted = true;
  appendWal(e);
  rebuildReading(r);
  return true;
}

void JaStore::forget() {
  forgetError_.clear();
  const int64_t now = nowSec();
  JaForgottenState nextForgotten = forgotten_;
  if (!userDir_.empty()) {
    std::error_code ec;
    const fs::path forgPath = pathFromUtf8(userDir_) / "ja_learned.forgotten";
    const bool hasForg = fs::exists(forgPath, ec);
    if (ec) {
      forgetError_ = "failed to stat ja_learned.forgotten: " + ec.message();
      return;
    }
    if (hasForg) {
      std::string fbuf;
      if (!readFileToString(forgPath, fbuf)) {
        forgetError_ = "failed to read ja_learned.forgotten";
        return;
      }
      const JaForgottenState diskForg = parseForgotten(fbuf);
      nextForgotten.here = std::max(nextForgotten.here, diskForg.here);
      for (const auto &[dev, ts] : diskForg.devices) {
        auto &slot = nextForgotten.devices[dev];
        slot = std::max(slot, ts);
      }
    }
  }
  int64_t maxOwnTime = 0;
  for (const auto &[_, e] : own_) maxOwnTime = std::max(maxOwnTime, e.lastTime);
  nextForgotten.here = std::max({nextForgotten.here, now, maxOwnTime});
  for (const auto &[dev, items] : synced_) {
    int64_t latest = nextForgotten.devices.count(dev) ? nextForgotten.devices[dev] : 0;
    for (const auto &e : items) latest = std::max(latest, e.lastTime);
    if (latest > 0) nextForgotten.devices[dev] = latest;
  }

  // Persist watermarks BEFORE deleting local learned files so a write failure fails closed
  // without destroying history or losing Configurator-written peer watermarks.
  if (!userDir_.empty()) {
    const fs::path udir = pathFromUtf8(userDir_);
    if (!atomicWriteFile(udir / "ja_learned.forgotten", formatForgotten(nextForgotten))) {
      forgetError_ = "failed to write ja_learned.forgotten";
      return;
    }
  }

  forgotten_ = std::move(nextForgotten);
  own_.clear();
  bigrams_.clear();
  bigramsDirty_ = false;
  walWrites_ = 0;
  dirCreated_ = false;

  if (!userDir_.empty()) {
    std::error_code ec;
    const fs::path udir = pathFromUtf8(userDir_);
    auto rmFile = [&](const fs::path &p) {
      if (fs::exists(p, ec)) {
        fs::remove(p, ec);
        if (ec && forgetError_.empty()) forgetError_ = "failed to remove " + pathToUtf8(p) + ": " + ec.message();
      }
    };
    rmFile(udir / "ja_learned.tsv");
    rmFile(udir / "ja_learned.wal");
    rmFile(udir / "ja_bigrams.tsv");
  }
  rebuildIndex();
}

void JaStore::rebuildIndex() {
  byReading_.clear();
  orderedByReading_.clear();
  suppressed_.clear();
  syncedByReading_.clear();
  userWordsByReading_.clear();

  for (const auto &[dev, items] : synced_) {
    for (const auto &e : items) syncedByReading_[e.reading].emplace_back(dev, e);
  }
  for (const auto &w : userWords_) {
    if (w.posType == kPosSuppressionWord) {
      suppressed_.insert({w.reading, w.surface});
    } else {
      userWordsByReading_[w.reading].push_back(w);
    }
  }

  std::set<std::string> readings;
  for (const auto &[key, _] : own_) readings.insert(key.first);
  for (const auto &[r, _] : syncedByReading_) readings.insert(r);
  for (const auto &[r, _] : userWordsByReading_) readings.insert(r);
  for (const auto &r : readings) rebuildReading(r);
}

void JaStore::rebuildReading(const std::string &reading) {
  const int64_t now = nowSec();
  auto validTime = [now](int64_t t) { return t >= kEarliestTime && t <= now + kMaxFutureSkew; };

  struct MergedState {
    int32_t liveCommits = 0;
    int64_t maxLiveTime = 0;
    int64_t maxDeleteTime = 0;
  };
  std::map<std::string, MergedState> merged;

  auto mergeOne = [&](const JaLearnedEntry &e, int64_t cutoff) {
    if (!validTime(e.lastTime)) return;
    if (cutoff > 0 && e.lastTime <= cutoff) return;
    auto &st = merged[e.surface];
    if (e.deleted) {
      st.maxDeleteTime = std::max(st.maxDeleteTime, e.lastTime);
    } else {
      st.liveCommits += std::max(e.commits, 1);
      st.maxLiveTime = std::max(st.maxLiveTime, e.lastTime);
    }
  };

  for (auto it = own_.lower_bound({reading, ""}); it != own_.end() && it->first.first == reading; ++it) {
    mergeOne(it->second, forgotten_.here);
  }
  if (auto sit = syncedByReading_.find(reading); sit != syncedByReading_.end()) {
    for (const auto &[dev, e] : sit->second) {
      const int64_t cutoff = forgotten_.devices.count(dev) ? forgotten_.devices.at(dev) : 0;
      mergeOne(e, cutoff);
    }
  }

  std::vector<JaUserMatch> vec;
  for (const auto &[surface, st] : merged) {
    if (st.liveCommits <= 0 || st.maxDeleteTime >= st.maxLiveTime) continue;
    JaUserMatch m;
    m.reading = reading;
    m.surface = surface;
    m.posType = kPosNoun;
    m.commits = st.liveCommits;
    m.lastTime = st.maxLiveTime;
    m.learned = true;
    m.myWord = false;
    vec.push_back(std::move(m));
  }

  if (auto uit = userWordsByReading_.find(reading); uit != userWordsByReading_.end()) {
    for (const auto &w : uit->second) {
      bool updated = false;
      for (auto &m : vec) {
        if (m.surface == w.surface) {
          m.posType = w.posType;
          if (!w.comment.empty()) m.comment = w.comment;
          m.myWord = m.myWord || w.myWord;
          updated = true;
          break;
        }
      }
      if (!updated) {
        JaUserMatch m;
        m.reading = w.reading;
        m.surface = w.surface;
        m.comment = w.comment;
        m.posType = w.posType;
        m.commits = w.myWord ? 5 : 1;
        m.lastTime = 0;
        m.learned = w.myWord;
        m.myWord = w.myWord;
        vec.push_back(std::move(m));
      }
    }
  }

  std::erase_if(vec, [&](const JaUserMatch &m) { return suppressed_.count({reading, m.surface}) > 0; });
  if (vec.empty()) {
    byReading_.erase(reading);
    orderedByReading_.erase(reading);
    return;
  }
  std::sort(vec.begin(), vec.end(), [](const JaUserMatch &a, const JaUserMatch &b) {
    if (a.myWord != b.myWord) return a.myWord > b.myWord;
    if (a.lastTime != b.lastTime) return a.lastTime > b.lastTime;
    if (a.commits != b.commits) return a.commits > b.commits;
    return a.surface < b.surface;
  });
  byReading_[reading] = vec;
  orderedByReading_[reading] = std::move(vec);
}

std::vector<JaUserMatch> JaStore::lookupExact(std::string_view reading) const {
  const auto it = byReading_.find(std::string(reading));
  if (it == byReading_.end()) return {};
  return it->second;
}

std::vector<JaUserMatch> JaStore::lookupPrefix(std::string_view readingPrefix, size_t maxResults,
                                               bool katakanaFirst) const {
  std::vector<JaUserMatch> out;
  if (readingPrefix.empty() || maxResults == 0) return out;
  const std::string pfx(readingPrefix);
  const auto rankOrder = [](const JaUserMatch &a, const JaUserMatch &b) {
    if (a.myWord != b.myWord) return a.myWord > b.myWord;
    if (a.lastTime != b.lastTime) return a.lastTime > b.lastTime;
    if (a.commits != b.commits) return a.commits > b.commits;
    return a.reading.size() < b.reading.size();
  };

  if (katakanaFirst && hasKanaText(readingPrefix)) {
    const std::string exactKata = hiraganaToKatakana(readingPrefix);
    std::vector<JaUserMatch> kataOut;
    std::vector<JaUserMatch> otherOut;
    const size_t cap = maxResults * 4;
    for (auto it = orderedByReading_.lower_bound(pfx); it != orderedByReading_.end(); ++it) {
      if (!it->first.starts_with(pfx)) break;
      for (const auto &m : it->second) {
        if (m.surface == exactKata || isKatakanaText(m.surface)) {
          if (kataOut.size() < cap) kataOut.push_back(m);
        } else if (otherOut.size() < cap) {
          otherOut.push_back(m);
        }
        if (kataOut.size() >= cap) break;
      }
      if (kataOut.size() >= cap) break;
    }
    std::sort(kataOut.begin(), kataOut.end(), rankOrder);
    std::sort(otherOut.begin(), otherOut.end(), rankOrder);
    out.reserve(std::min(maxResults, kataOut.size() + otherOut.size()));
    for (auto &m : kataOut) {
      if (out.size() >= maxResults) break;
      out.push_back(std::move(m));
    }
    for (auto &m : otherOut) {
      if (out.size() >= maxResults) break;
      out.push_back(std::move(m));
    }
    return out;
  }

  for (auto it = orderedByReading_.lower_bound(pfx); it != orderedByReading_.end(); ++it) {
    if (!it->first.starts_with(pfx)) break;
    for (const auto &m : it->second) {
      out.push_back(m);
      if (out.size() >= maxResults * 4) break;
    }
    if (out.size() >= maxResults * 4) break;
  }
  std::sort(out.begin(), out.end(), rankOrder);
  if (out.size() > maxResults) out.resize(maxResults);
  return out;
}

std::vector<JaNextMatch> JaStore::lookupNext(std::string_view prevSurface, size_t maxResults) const {
  std::vector<JaNextMatch> out;
  if (prevSurface.empty() || maxResults == 0) return out;
  const auto it = bigrams_.find(std::string(prevSurface));
  if (it == bigrams_.end()) return out;
  out.reserve(it->second.size());
  for (const auto &[next, val] : it->second) {
    out.push_back({next, val.commits, val.lastTime});
  }
  std::sort(out.begin(), out.end(), [](const JaNextMatch &a, const JaNextMatch &b) {
    if (a.lastTime != b.lastTime) return a.lastTime > b.lastTime;
    if (a.commits != b.commits) return a.commits > b.commits;
    return a.surface < b.surface;
  });
  if (out.size() > maxResults) out.resize(maxResults);
  return out;
}

bool JaStore::isSuppressed(std::string_view reading, std::string_view surface) const {
  return suppressed_.count({std::string(reading), std::string(surface)}) > 0;
}

}  // namespace sebtype::ja
