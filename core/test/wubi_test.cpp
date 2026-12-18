// SebType core: unit tests for SebType's own 中文 Wubi 86 engine (wb86.dict, WubiStore, WubiEngine). Apache-2.0, SebType.
#include <sebtype/core.h>
#include <sebtype/hosts.h>
#include <sebtype/recent_context.h>

#include "wubi_dict.h"
#include "wubi_store.h"

#ifdef SEBTYPE_PINYIN
#include "pinyin_dict.h"
#endif

#include <gtest/gtest.h>

#include <algorithm>
#include <array>
#include <cmath>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <map>
#include <string>
#include <vector>

using namespace sebtype;
using namespace sebtype::wubi;
namespace fs = std::filesystem;

namespace {

constexpr uint32_t kBackSpace = 0xff08, kReturn = 0xff0d, kEscape = 0xff1b, kLeft = 0xff51, kUp = 0xff52,
                   kRight = 0xff53, kDown = 0xff54, kPageUp = 0xff55, kPageDown = 0xff56, kKP_1 = 0xffb1,
                   kShift_L = 0xffe1, kShift_R = 0xffe2, kCaps_Lock = 0xffe5, kDelete = 0xffff;

void typeStr(Engine &e, std::string_view s) {
  for (char c : s) e.key({static_cast<uint32_t>(static_cast<unsigned char>(c)), 0, false});
}

// Builds a valid SBWB v1 binary dictionary completely in-process (zero Python / network deps).
class MiniWubiDictBuilder {
 public:
  void add(const std::string &code, const std::string &text, uint16_t freq = 10000) {
    const uint32_t rank = rankPerCode_[code]++;
    entries_.push_back({packCode(code), rank, code, text, freq});
  }

  void addS2TChar(const std::string &s, const std::string &t) {
    s2tChars_.emplace_back(utf8Codepoints(s)[0], utf8Codepoints(t)[0]);
  }
  void addT2SChar(const std::string &t, const std::string &s) {
    t2sChars_.emplace_back(utf8Codepoints(t)[0], utf8Codepoints(s)[0]);
  }
  void addS2TPhrase(const std::string &s, const std::string &t) { s2tPhrases_.emplace_back(s, t); }
  void addT2SPhrase(const std::string &t, const std::string &s) { t2sPhrases_.emplace_back(t, s); }

  std::vector<uint8_t> build() {
    auto appendRaw = [](std::vector<uint8_t> &buf, const void *p, size_t n) {
      const auto *b = static_cast<const uint8_t *>(p);
      buf.insert(buf.end(), b, b + n);
    };
    auto align8 = [](std::vector<uint8_t> &buf) {
      while (buf.size() % 8 != 0) buf.push_back(0);
    };

    auto sorted = entries_;
    std::sort(sorted.begin(), sorted.end(), [](const RawEntry &a, const RawEntry &b) {
      return a.key != b.key ? a.key < b.key : a.rank < b.rank;
    });

    std::string strPool;
    std::map<std::string, std::pair<uint32_t, uint8_t>> intern;
    struct RevRec {
      uint8_t shortLen = 255;
      uint32_t shortRank = 0;
      uint32_t shortKey = 0;
      uint8_t fullLen = 0;
      uint32_t fullRank = 0;
      uint32_t fullKey = 0;
    };
    std::map<std::string, RevRec> revMap;

    std::vector<WbEntry> wbEntries;
    wbEntries.reserve(sorted.size());
    for (const auto &e : sorted) {
      auto it = intern.find(e.text);
      if (it == intern.end()) {
        const uint32_t off = static_cast<uint32_t>(strPool.size());
        const uint8_t len = static_cast<uint8_t>(e.text.size());
        strPool.append(e.text);
        it = intern.emplace(e.text, std::make_pair(off, len)).first;
      }
      uint8_t flags = 0;
      const auto cps = utf8Codepoints(e.text);
      if (isAllHan(e.text)) flags = cps.size() == 1 ? kFlagSingleChar : kFlagPhrase;
      else flags = kFlagSymbol;
      wbEntries.push_back({e.key, it->second.first, e.freq, it->second.second, flags});

      const uint8_t clen = static_cast<uint8_t>(e.code.size());
      auto rit = revMap.find(e.text);
      if (rit == revMap.end()) {
        revMap.emplace(e.text, RevRec{clen, e.rank, e.key, clen, e.rank, e.key});
      } else {
        auto &r = rit->second;
        if (std::tie(clen, e.rank, e.key) < std::tie(r.shortLen, r.shortRank, r.shortKey)) {
          r.shortLen = clen;
          r.shortRank = e.rank;
          r.shortKey = e.key;
        }
        if (std::tie(clen, r.fullRank, r.fullKey) > std::tie(r.fullLen, e.rank, e.key)) {
          if (clen > r.fullLen || (clen == r.fullLen && std::tie(e.rank, e.key) < std::tie(r.fullRank, r.fullKey))) {
            r.fullLen = clen;
            r.fullRank = e.rank;
            r.fullKey = e.key;
          }
        }
      }
    }

    // ENTR
    std::vector<uint8_t> entrSec;
    EntrySectionHeader eh{static_cast<uint32_t>(wbEntries.size()), static_cast<uint32_t>(strPool.size()), {0, 0}};
    appendRaw(entrSec, &eh, sizeof(eh));
    if (!wbEntries.empty()) appendRaw(entrSec, wbEntries.data(), wbEntries.size() * sizeof(WbEntry));
    if (!strPool.empty()) appendRaw(entrSec, strPool.data(), strPool.size());

    // REVX
    std::vector<uint8_t> revSec;
    RevSectionHeader rh{static_cast<uint32_t>(revMap.size()), {0, 0, 0}};
    appendRaw(revSec, &rh, sizeof(rh));
    for (const auto &[text, r] : revMap) {
      const auto [off, len] = intern.at(text);
      WbRevEntry re{off, r.shortKey, r.fullKey, len, {0, 0, 0}};
      appendRaw(revSec, &re, sizeof(re));
    }

    // CONV
    std::vector<uint8_t> convSec;
    std::sort(s2tChars_.begin(), s2tChars_.end());
    std::sort(t2sChars_.begin(), t2sChars_.end());
    std::sort(s2tPhrases_.begin(), s2tPhrases_.end());
    std::sort(t2sPhrases_.begin(), t2sPhrases_.end());
    std::string convPool;
    auto internConv = [&](const std::string &s) -> std::pair<uint32_t, uint16_t> {
      const uint32_t off = static_cast<uint32_t>(convPool.size());
      convPool.append(s);
      return {off, static_cast<uint16_t>(s.size())};
    };
    std::vector<ConvPhrase> s2tP, t2sP;
    uint32_t s2tMax = 0, t2sMax = 0;
    for (const auto &[k, v] : s2tPhrases_) {
      auto [ko, kl] = internConv(k);
      auto [vo, vl] = internConv(v);
      s2tMax = std::max<uint32_t>(s2tMax, kl);
      s2tP.push_back({ko, vo, kl, vl});
    }
    for (const auto &[k, v] : t2sPhrases_) {
      auto [ko, kl] = internConv(k);
      auto [vo, vl] = internConv(v);
      t2sMax = std::max<uint32_t>(t2sMax, kl);
      t2sP.push_back({ko, vo, kl, vl});
    }
    ConvSectionHeader ch{static_cast<uint32_t>(s2tChars_.size()),
                         static_cast<uint32_t>(s2tP.size()),
                         static_cast<uint32_t>(t2sChars_.size()),
                         static_cast<uint32_t>(t2sP.size()),
                         s2tMax,
                         t2sMax,
                         static_cast<uint32_t>(convPool.size()),
                         0};
    appendRaw(convSec, &ch, sizeof(ch));
    for (const auto &[s, d] : s2tChars_) {
      ConvChar cc{static_cast<uint32_t>(s), static_cast<uint32_t>(d)};
      appendRaw(convSec, &cc, sizeof(cc));
    }
    for (const auto &[s, d] : t2sChars_) {
      ConvChar cc{static_cast<uint32_t>(s), static_cast<uint32_t>(d)};
      appendRaw(convSec, &cc, sizeof(cc));
    }
    if (!s2tP.empty()) appendRaw(convSec, s2tP.data(), s2tP.size() * sizeof(ConvPhrase));
    if (!t2sP.empty()) appendRaw(convSec, t2sP.data(), t2sP.size() * sizeof(ConvPhrase));
    if (!convPool.empty()) appendRaw(convSec, convPool.data(), convPool.size());

    struct Sec {
      char tag[4];
      std::vector<uint8_t> data;
      uint32_t count;
    };
    std::vector<Sec> secs;
    secs.push_back({{'E', 'N', 'T', 'R'}, std::move(entrSec), static_cast<uint32_t>(wbEntries.size())});
    secs.push_back({{'R', 'E', 'V', 'X'}, std::move(revSec), static_cast<uint32_t>(revMap.size())});
    secs.push_back({{'C', 'O', 'N', 'V'}, std::move(convSec), static_cast<uint32_t>(s2tChars_.size() + s2tP.size())});

    std::vector<uint8_t> body(secs.size() * sizeof(SectionDesc), 0);
    align8(body);
    std::vector<SectionDesc> descs;
    for (const auto &s : secs) {
      align8(body);
      SectionDesc d{};
      std::memcpy(d.tag, s.tag, 4);
      d.offset = static_cast<uint32_t>(sizeof(WbDictHeader) + body.size());
      d.size = static_cast<uint32_t>(s.data.size());
      d.count = s.count;
      descs.push_back(d);
      body.insert(body.end(), s.data.begin(), s.data.end());
    }
    align8(body);
    std::memcpy(body.data(), descs.data(), descs.size() * sizeof(SectionDesc));

    WbDictHeader hdr{};
    std::memcpy(hdr.magic, "SBWB", 4);
    hdr.version = 1;
    hdr.flags = 0;
    hdr.fileSize = static_cast<uint32_t>(sizeof(WbDictHeader) + body.size());
    hdr.crc32 = crc32(body.data(), body.size());
    hdr.sectionCount = static_cast<uint32_t>(secs.size());

    std::vector<uint8_t> out;
    out.reserve(hdr.fileSize);
    appendRaw(out, &hdr, sizeof(hdr));
    out.insert(out.end(), body.begin(), body.end());
    return out;
  }

 private:
  struct RawEntry {
    uint32_t key;
    uint32_t rank;
    std::string code;
    std::string text;
    uint16_t freq;
  };
  std::vector<RawEntry> entries_;
  std::map<std::string, uint32_t> rankPerCode_;
  std::vector<std::pair<char32_t, char32_t>> s2tChars_, t2sChars_;
  std::vector<std::pair<std::string, std::string>> s2tPhrases_, t2sPhrases_;
};

MiniWubiDictBuilder makeStandardWubiFixture() {
  MiniWubiDictBuilder b;
  // Single-letter 一级简码 + 键名字
  b.add("g", "一", 60000);
  b.add("g", "王", 45000);
  b.add("g", "于", 30000);
  b.add("a", "工", 50000);
  b.add("a", "戈", 20000);
  b.add("w", "人", 58000);
  b.add("w", "八", 35000);
  b.add("k", "中", 59000);
  b.add("l", "国", 57000);
  b.add("v", "发", 48000);
  b.add("v", "女", 40000);
  b.add("v", "好", 55000);

  // 2-letter codes
  b.add("gg", "五", 50000);
  b.add("tt", "笔", 42000);
  b.add("wq", "你", 56000);
  b.add("ww", "从", 44000);
  b.add("vb", "好", 55000);
  b.add("kh", "中", 59000);
  b.add("ni", "快", 46000);   // overlaps with Pinyin syllable "ni"
  b.add("hao", "虚", 40000);  // overlaps with Pinyin syllable "hao" (tests partial Pinyin pick staying in Pinyin mode)

  // 3-letter codes
  b.add("aaa", "工", 50000);
  b.add("aab", "式", 35000);
  b.add("ggg", "王", 45000);
  b.add("ggl", "一", 60000);
  b.add("khl", "盅", 8000);
  b.add("wqi", "你", 56000);
  b.add("vbg", "好", 55000);
  b.add("khk", "中", 59000);
  b.add("lgy", "国", 57000);

  // 4-letter full codes (single chars + multi-char phrases)
  b.add("aaaa", "工", 50000);
  b.add("ggll", "一", 60000);
  b.add("gggg", "王", 45000);
  b.add("gghg", "五", 50000);
  b.add("ttfn", "笔", 42000);
  b.add("wqiy", "你", 56000);
  b.add("lgyi", "国", 57000);
  b.add("pfjf", "赛", 30000);
  b.add("fgef", "博", 30000);
  b.add("rsh", "打", 42000);
  b.add("pbf", "字", 45000);

  // Multi-candidate 4-letter phrases
  b.add("ggtt", "五笔", 52000);
  b.add("ggtt", "来来往往", 25000);
  b.add("ggtt", "开玩笑", 20000);
  b.add("ggte", "一般", 54000);
  b.add("ggtg", "一生", 48000);

  b.add("khlg", "中国", 62000);
  b.add("khlg", "跨国", 32000);
  b.add("khlg", "跑车", 28000);
  b.add("khlc", "中辍", 3000);

  b.add("wqvb", "你好", 58000);
  b.add("wqvb", "您好", 36000);

  // Unique 4-letter code (non-Pinyin) -> should 4th-key auto-commit
  b.add("ltif", "输入法", 46000);
  b.add("uxyi", "北京", 55000);

  // Real-table collision patterns with Pinyin / z-prefix Pinyin:
  // - 'wage' (代表), 'tayi' (长), 'wang' (佢): 4-char exact Wubi codes that are also exact Pinyin
  // - 'beij' (阴湿): 4-char exact Wubi code that is a Pinyin prefix of 'beijing'
  // - 'inih' (声波), 'tbei' (临阵脱逃): Wubi wildcard matches for 'znih' and 'zbei'
  b.add("wage", "代表", 48000);
  b.add("tayi", "长", 50000);
  b.add("wang", "佢", 15000);
  b.add("beij", "阴湿", 12000);
  b.add("inih", "声波", 20000);
  b.add("tbei", "临阵脱逃", 20000);

  // OpenCC s2t/t2s fixtures
  b.addS2TChar("国", "國");
  b.addT2SChar("國", "国");
  b.addS2TChar("笔", "筆");
  b.addT2SChar("筆", "笔");
  b.addS2TChar("发", "發");
  b.addT2SChar("發", "发");
  b.addS2TPhrase("输入法", "輸入法");
  b.addT2SPhrase("輸入法", "输入法");
  b.addS2TChar("后", "後");
  b.addS2TPhrase("皇后", "皇后");  // identity phrase rule must override single-char 后 -> 後

  return b;
}

std::string writeTempFile(const fs::path &dir, const std::string &name, const std::vector<uint8_t> &bytes) {
  fs::create_directories(dir);
  const fs::path p = dir / name;
  std::ofstream out(p, std::ios::binary);
  out.write(reinterpret_cast<const char *>(bytes.data()), static_cast<std::streamsize>(bytes.size()));
  out.close();
  return p.string();
}

// Lightweight fake Pinyin engine for deterministic unit tests (even when SEBTYPE_PINYIN is OFF).
class FakePinyinEngine final : public Engine {
 public:
  FakePinyinEngine() {
    table_["ni"] = {"你", "尼"};
    table_["hao"] = {"好", "号"};
    table_["nihao"] = {"你好", "拟好"};
    table_["zhong"] = {"中", "种", "重"};
    table_["zhongguo"] = {"中国", "忠国"};
    table_["wubi"] = {"五笔", "无比"};
    table_["beijing"] = {"北京", "背景"};
    table_["zuo"] = {"做", "作", "坐"};
    table_["zhao"] = {"找", "照", "招"};
    table_["gushi"] = {"股市", "故事"};
    table_["wage"] = {"瓦格"};
    table_["wager"] = {"瓦个人"};
    table_["tayi"] = {"他一"};
    table_["tayig"] = {"他一个"};
    // 30 distinct Han candidates for short 4-letter Pinyin "wang" to test paging past 8
    {
      static const char *kWang[] = {
          "王", "网", "忘", "望", "往", "旺", "亡", "妄", "汪", "枉", "惘", "魍", "辋", "迋", "尩",
          "尫", "彺", "暀", "朢", "棢", "瀇", "焹", "盳", "罓", "莣", "菵", "蚟", "蛧", "蝄", "誷",
      };
      for (const char *s : kWang) table_["wang"].emplace_back(s);
    }
    preedits_["nihao"] = "ni hao";
    preedits_["zhongguo"] = "zhong guo";
    preedits_["beijing"] = "bei jing";
  }

  bool key(const Key &k) override {
    if (k.release) return false;
    if (k.sym >= 'a' && k.sym <= 'z') {
      raw_.push_back(static_cast<char>(k.sym));
      return true;
    }
    return false;
  }
  std::string takeCommit() override { return {}; }
  Preedit preedit() override {
    Preedit p;
    if (!raw_.empty()) {
      auto it = preedits_.find(raw_);
      p.segments.push_back({it != preedits_.end() ? it->second : raw_, true, true});
    }
    return p;
  }
  bool composing() override { return !raw_.empty(); }
  void flush() override { clear(); }
  void clear() override { raw_.clear(); }
  bool latin() override { return false; }
  void setLatin(bool) override {}
  bool alternate() override { return false; }
  void setAlternate(bool) override {}
  void setContext(const std::string &before, const std::string & /*after*/, bool /*selection*/) override {
    lastContext_ = before;
  }
  void selectAt(int index) override {
    const auto cands = candidates(index + 1);
    if (index >= 0 && index < static_cast<int>(cands.size())) {
      lastSelected_ = cands[static_cast<size_t>(index)].text;
    }
    raw_.clear();
  }
  std::vector<Candidate> candidates(int max) override {
    std::vector<Candidate> out;
    auto it = table_.find(raw_);
    if (it == table_.end()) return out;
    std::vector<std::string> items = it->second;
    if (raw_ == "gushi" && lastContext_.ends_with("讲") && items.size() >= 2) {
      std::swap(items[0], items[1]);
    }
    for (const auto &s : items) {
      if (static_cast<int>(out.size()) >= max) break;
      out.push_back({s, {}, false, false});
    }
    return out;
  }

 private:
  std::string raw_;
  std::string lastContext_;
  std::string lastSelected_;
  std::map<std::string, std::vector<std::string>> table_;
  std::map<std::string, std::string> preedits_;
};

#ifdef SEBTYPE_PINYIN
// Builds a tiny real zh.dict binary for testing real PinyinEngine integration with WubiEngine.
std::vector<uint8_t> buildTinyZhDict() {
  using namespace sebtype::pinyin;
  auto appendRaw = [](std::vector<uint8_t> &buf, const void *p, size_t n) {
    const auto *b = static_cast<const uint8_t *>(p);
    buf.insert(buf.end(), b, b + n);
  };
  auto align8 = [](std::vector<uint8_t> &buf) {
    while (buf.size() % 8 != 0) buf.push_back(0);
  };

  const std::vector<std::string> syls = {"bei", "bi", "guo", "hao", "jing", "ni", "wu", "zhong"};
  std::map<std::string, uint16_t> sylId;
  for (size_t i = 0; i < syls.size(); ++i) sylId[syls[i]] = static_cast<uint16_t>(i + 1);

  std::vector<uint8_t> sylb;
  SylEntry empty{};
  appendRaw(sylb, &empty, sizeof(empty));
  for (const auto &s : syls) {
    SylEntry e{};
    std::memcpy(e.text, s.data(), s.size());
    e.len = static_cast<uint8_t>(s.size());
    e.initId = initialIdOf(s);
    appendRaw(sylb, &e, sizeof(e));
  }

  struct WDef {
    std::string text;
    std::vector<std::string> syms;
    float logP;
  };
  const std::vector<WDef> defs = {
      {"你", {"ni"}, -3.0f},         {"好", {"hao"}, -3.0f},        {"中", {"zhong"}, -3.0f},
      {"国", {"guo"}, -3.0f},        {"五", {"wu"}, -4.0f},         {"笔", {"bi"}, -4.0f},
      {"北", {"bei"}, -4.0f},        {"京", {"jing"}, -4.0f},       {"你好", {"ni", "hao"}, -1.5f},
      {"中国", {"zhong", "guo"}, -1.2f}, {"五笔", {"wu", "bi"}, -2.0f}, {"北京", {"bei", "jing"}, -1.8f},
  };

  std::map<char32_t, std::vector<uint16_t>> charMap;
  for (const auto &w : defs) {
    auto cps = pinyin::utf8Codepoints(w.text);
    for (size_t i = 0; i < cps.size() && i < w.syms.size(); ++i) {
      auto &v = charMap[cps[i]];
      uint16_t sid = sylId.at(w.syms[i]);
      if (std::ranges::find(v, sid) == v.end()) v.push_back(sid);
    }
  }
  std::vector<uint32_t> charCps, charOffs;
  std::vector<uint16_t> charSyls;
  std::map<char32_t, uint16_t> cpToCid;
  for (const auto &[cp, rs] : charMap) {
    cpToCid[cp] = static_cast<uint16_t>(charCps.size());
    charCps.push_back(static_cast<uint32_t>(cp));
    charOffs.push_back(static_cast<uint32_t>(charSyls.size()));
    for (uint16_t sid : rs) charSyls.push_back(sid);
  }
  charOffs.push_back(static_cast<uint32_t>(charSyls.size()));

  std::vector<uint8_t> charSec;
  CharSectionHeader ch{static_cast<uint32_t>(charCps.size()), static_cast<uint32_t>(charSyls.size()), {0, 0}};
  appendRaw(charSec, &ch, sizeof(ch));
  appendRaw(charSec, charCps.data(), charCps.size() * sizeof(uint32_t));
  appendRaw(charSec, charOffs.data(), charOffs.size() * sizeof(uint32_t));
  appendRaw(charSec, charSyls.data(), charSyls.size() * sizeof(uint16_t));

  std::vector<WordMeta> wmeta;
  std::vector<uint16_t> wchars;
  struct PostDef {
    std::vector<uint16_t> sids;
    uint32_t wid;
  };
  std::vector<PostDef> pdefs;
  for (uint32_t wid = 0; wid < defs.size(); ++wid) {
    auto cps = pinyin::utf8Codepoints(defs[wid].text);
    WordMeta m{static_cast<uint32_t>(wchars.size()), static_cast<uint16_t>(cps.size()),
               static_cast<int16_t>(std::lround(defs[wid].logP * 256.0f))};
    wmeta.push_back(m);
    for (char32_t cp : cps) wchars.push_back(cpToCid.at(cp));
    std::vector<uint16_t> sids;
    for (const auto &s : defs[wid].syms) sids.push_back(sylId.at(s));
    pdefs.push_back({sids, wid});
  }
  std::vector<uint8_t> wordSec;
  WordSectionHeader wh{static_cast<uint32_t>(wmeta.size()), static_cast<uint32_t>(wchars.size()), {0, 0}};
  appendRaw(wordSec, &wh, sizeof(wh));
  appendRaw(wordSec, wmeta.data(), wmeta.size() * sizeof(WordMeta));
  appendRaw(wordSec, wchars.data(), wchars.size() * sizeof(uint16_t));

  // Build trie
  struct BuildNode {
    std::map<uint16_t, uint32_t> children;
    std::vector<uint32_t> posts;
  };
  std::vector<BuildNode> nodes(1);
  for (const auto &pd : pdefs) {
    uint32_t cur = 0;
    for (uint16_t sid : pd.sids) {
      auto it = nodes[cur].children.find(sid);
      if (it == nodes[cur].children.end()) {
        uint32_t nxt = static_cast<uint32_t>(nodes.size());
        nodes.emplace_back();
        nodes[cur].children[sid] = nxt;
        cur = nxt;
      } else {
        cur = it->second;
      }
    }
    nodes[cur].posts.push_back(pd.wid);
  }
  std::vector<TrieNode> tnodes(nodes.size());
  std::vector<uint32_t> edgeTgt, postPool;
  std::vector<uint16_t> edgeSyl;
  for (size_t i = 0; i < nodes.size(); ++i) {
    tnodes[i].childStart = static_cast<uint32_t>(edgeSyl.size());
    tnodes[i].childCount = static_cast<uint16_t>(nodes[i].children.size());
    for (const auto &[sid, nxt] : nodes[i].children) {
      edgeSyl.push_back(sid);
      edgeTgt.push_back(nxt);
    }
    tnodes[i].postStart = static_cast<uint32_t>(postPool.size());
    tnodes[i].postCount = static_cast<uint16_t>(nodes[i].posts.size());
    for (uint32_t p : nodes[i].posts) postPool.push_back(p);
  }
  std::vector<uint8_t> trieSec;
  TrieSectionHeader th{static_cast<uint32_t>(tnodes.size()), static_cast<uint32_t>(edgeSyl.size()), {0, 0}};
  appendRaw(trieSec, &th, sizeof(th));
  appendRaw(trieSec, tnodes.data(), tnodes.size() * sizeof(TrieNode));
  appendRaw(trieSec, edgeTgt.data(), edgeTgt.size() * sizeof(uint32_t));
  appendRaw(trieSec, edgeSyl.data(), edgeSyl.size() * sizeof(uint16_t));

  std::vector<uint8_t> postSec;
  appendRaw(postSec, postPool.data(), postPool.size() * sizeof(uint32_t));

  struct Sec {
    char tag[4];
    std::vector<uint8_t> data;
    uint32_t count;
  };
  std::vector<Sec> secs = {
      {{'S', 'Y', 'L', 'B'}, std::move(sylb), static_cast<uint32_t>(syls.size() + 1)},
      {{'C', 'H', 'A', 'R'}, std::move(charSec), static_cast<uint32_t>(charCps.size())},
      {{'W', 'O', 'R', 'D'}, std::move(wordSec), static_cast<uint32_t>(wmeta.size())},
      {{'T', 'R', 'I', 'E'}, std::move(trieSec), static_cast<uint32_t>(tnodes.size())},
      {{'P', 'O', 'S', 'T'}, std::move(postSec), static_cast<uint32_t>(postPool.size())},
  };
  std::vector<uint8_t> body(secs.size() * sizeof(pinyin::SectionDesc), 0);
  align8(body);
  std::vector<pinyin::SectionDesc> descs;
  for (const auto &s : secs) {
    align8(body);
    pinyin::SectionDesc d{};
    std::memcpy(d.tag, s.tag, 4);
    d.offset = static_cast<uint32_t>(sizeof(ZhDictHeader) + body.size());
    d.size = static_cast<uint32_t>(s.data.size());
    d.count = s.count;
    descs.push_back(d);
    body.insert(body.end(), s.data.begin(), s.data.end());
  }
  align8(body);
  std::memcpy(body.data(), descs.data(), descs.size() * sizeof(pinyin::SectionDesc));

  ZhDictHeader hdr{};
  std::memcpy(hdr.magic, "SBZH", 4);
  hdr.version = 1;
  hdr.fileSize = static_cast<uint32_t>(sizeof(ZhDictHeader) + body.size());
  hdr.crc32 = pinyin::crc32(body.data(), body.size());
  hdr.sectionCount = static_cast<uint32_t>(secs.size());

  std::vector<uint8_t> out;
  appendRaw(out, &hdr, sizeof(hdr));
  out.insert(out.end(), body.begin(), body.end());
  return out;
}
#endif

struct WubiTest : testing::Test {
  fs::path tmpDir;
  std::string dictPath;

  void SetUp() override {
    const auto *info = testing::UnitTest::GetInstance()->current_test_info();
    tmpDir = fs::temp_directory_path() / ("sebtype-wubi-test-" + std::string(info->name()));
    fs::remove_all(tmpDir);
    fs::create_directories(tmpDir);
    dictPath = writeTempFile(tmpDir, "wb86.dict", makeStandardWubiFixture().build());
  }
  void TearDown() override { fs::remove_all(tmpDir); }
};

TEST(WubiDictTest, CodePackingAndMonotonicity) {
  EXPECT_TRUE(isValidWubiCode("a"));
  EXPECT_TRUE(isValidWubiCode("ggtt"));
  EXPECT_FALSE(isValidWubiCode(""));
  EXPECT_FALSE(isValidWubiCode("z"));
  EXPECT_FALSE(isValidWubiCode("ggtta"));
  EXPECT_TRUE(isValidWubiPattern("wz"));
  EXPECT_TRUE(isValidWubiPattern("zgg"));

  EXPECT_LT(packCode("a"), packCode("aa"));
  EXPECT_LT(packCode("aa"), packCode("aaa"));
  EXPECT_LT(packCode("aaa"), packCode("aaaa"));
  EXPECT_LT(packCode("aaaa"), packCode("ab"));
  EXPECT_LT(packCode("ayyy"), packCode("b"));

  EXPECT_EQ(unpackCode(packCode("g")), "g");
  EXPECT_EQ(unpackCode(packCode("ggtt")), "ggtt");
  EXPECT_EQ(codeLength(packCode("g")), 1);
  EXPECT_EQ(codeLength(packCode("wq")), 2);
  EXPECT_EQ(codeLength(packCode("khl")), 3);
  EXPECT_EQ(codeLength(packCode("ggtt")), 4);
}

TEST_F(WubiTest, DictExactPrefixWildcardReverseEncodeAndConv) {
  WubiDict dict;
  ASSERT_TRUE(dict.openFile(dictPath));
  EXPECT_TRUE(dict.verifyChecksum());

  // Exact lookup preserves table priority order
  const auto g = dict.lookupExact("g");
  ASSERT_GE(g.size(), 2u);
  EXPECT_EQ(g[0].text, "一");
  EXPECT_EQ(g[1].text, "王");

  const auto ggtt = dict.lookupExact("ggtt");
  ASSERT_EQ(ggtt.size(), 3u);
  EXPECT_EQ(ggtt[0].text, "五笔");
  EXPECT_EQ(ggtt[1].text, "来来往往");
  EXPECT_EQ(ggtt[2].text, "开玩笑");

  // Prefix completions rank higher-frequency Chinese phrases first
  const auto khlPref = dict.lookupPrefix("khl");
  ASSERT_FALSE(khlPref.empty());
  EXPECT_EQ(khlPref[0].text, "中国");
  EXPECT_EQ(unpackCode(khlPref[0].codeKey), "khlg");

  // Wildcard lookup
  const auto wz = dict.lookupWildcard("wz");
  ASSERT_GE(wz.size(), 2u);
  EXPECT_EQ(wz[0].text, "你");
  EXPECT_EQ(unpackCode(wz[0].codeKey), "wq");
  EXPECT_EQ(wz[1].text, "从");
  EXPECT_EQ(unpackCode(wz[1].codeKey), "ww");

  const auto ggtz = dict.lookupWildcard("ggtz");
  ASSERT_GE(ggtz.size(), 3u);
  EXPECT_TRUE(std::ranges::any_of(ggtz, [](const LookupMatch &m) { return m.text == "五笔"; }));

  const auto zgg = dict.lookupWildcard("zgg");
  ASSERT_FALSE(zgg.empty());
  EXPECT_EQ(zgg[0].text, "王");
  EXPECT_EQ(unpackCode(zgg[0].codeKey), "ggg");

  // Reverse lookup
  const auto revNi = dict.lookupReverse("你");
  ASSERT_TRUE(revNi.has_value());
  EXPECT_EQ(revNi->shortCode, "wq");
  EXPECT_EQ(revNi->fullCode, "wqiy");

  const auto revWb = dict.lookupReverse("五笔");
  ASSERT_TRUE(revWb.has_value());
  EXPECT_EQ(revWb->shortCode, "ggtt");

  // Phrase auto-encoding (2-char, 3-char, 4-char)
  EXPECT_EQ(dict.encodePhrase("五笔"), "ggtt");
  EXPECT_EQ(dict.encodePhrase("赛博打字"), "pfrp");
  EXPECT_EQ(dict.encodePhrase("你好国"), "wvlg");  // w (你) + v (好) + lg (国) = wvlg

  // OpenCC 简⇄繁 (including identity phrase rule overriding single-char mapping)
  EXPECT_EQ(dict.toTraditional("中国五笔输入法"), "中國五筆輸入法");
  EXPECT_EQ(dict.toSimplified("中國五筆輸入法"), "中国五笔输入法");
  EXPECT_EQ(dict.toTraditional("以后"), "以後");
  EXPECT_EQ(dict.toTraditional("皇后"), "皇后");

  // Corrupted magic and corrupted payload (bad CRC) both rejected on open
  std::vector<uint8_t> badMagic = makeStandardWubiFixture().build();
  badMagic[0] = 'X';
  WubiDict badDict;
  EXPECT_FALSE(badDict.openBuffer(badMagic));

  std::vector<uint8_t> badCrc = makeStandardWubiFixture().build();
  badCrc.back() ^= 0xFFu;
  WubiDict badCrcDict;
  EXPECT_FALSE(badCrcDict.openBuffer(badCrc));

  // Unaligned sub-file mmap fallback
  std::vector<uint8_t> raw = makeStandardWubiFixture().build();
  std::vector<uint8_t> padded(3, 0xAA);
  padded.insert(padded.end(), raw.begin(), raw.end());
  const std::string containerPath = writeTempFile(tmpDir, "container.bin", padded);
  WubiDict subDict;
  ASSERT_TRUE(subDict.openFile(containerPath, 3, static_cast<int64_t>(raw.size())));
  EXPECT_TRUE(subDict.verifyChecksum());
  EXPECT_EQ(subDict.lookupExact("g")[0].text, "一");
}

TEST_F(WubiTest, SingleCharPhraseLookupAndBasicEditing) {
  auto e = makeWubi({dictPath, 0, 0, (tmpDir / "user").string(), nullptr, {}});
  ASSERT_TRUE(e->available());

  // 'g' -> 一 (rank 0), 王 (rank 1)
  typeStr(*e, "g");
  EXPECT_TRUE(e->composing());
  EXPECT_EQ(e->preedit().text(), "g");
  auto cands = e->candidates(5);
  ASSERT_GE(cands.size(), 2u);
  EXPECT_EQ(cands[0].text, "一");
  EXPECT_EQ(cands[1].text, "王");

  // Digit '2' selects 王
  e->key({'2', 0, false});
  EXPECT_FALSE(e->composing());
  EXPECT_EQ(e->takeCommit(), "王");

  // 'ggtt' -> 五笔, 来来往往, 开玩笑; Space selects 五笔
  typeStr(*e, "ggtt");
  EXPECT_TRUE(e->composing());
  cands = e->candidates(5);
  ASSERT_EQ(cands.size(), 3u);
  EXPECT_EQ(cands[0].text, "五笔");
  e->key({' ', 0, false});
  EXPECT_EQ(e->takeCommit(), "五笔");

  // Return commits raw ASCII
  typeStr(*e, "gg");
  e->key({kReturn, 0, false});
  EXPECT_EQ(e->takeCommit(), "gg");
  EXPECT_FALSE(e->composing());

  // Escape clears
  typeStr(*e, "khl");
  e->key({kEscape, 0, false});
  EXPECT_FALSE(e->composing());
  EXPECT_EQ(e->takeCommit(), "");

  // 以词定字: '[' selects first char, ']' selects last char
  typeStr(*e, "khlg");
  e->key({'[', 0, false});
  EXPECT_EQ(e->takeCommit(), "中");
  typeStr(*e, "khlg");
  e->key({']', 0, false});
  EXPECT_EQ(e->takeCommit(), "国");

  // Traditional conversion (简 -> 繁)
  e->setAlternate(true);
  typeStr(*e, "khlg");
  e->key({' ', 0, false});
  EXPECT_EQ(e->takeCommit(), "中國");
  e->setAlternate(false);

  // Full-width punctuation and digit separator
  EXPECT_TRUE(e->key({',', 0, false}));
  EXPECT_EQ(e->takeCommit(), "，");
  EXPECT_FALSE(e->key({'3', 0, false}));  // ASCII digit passes through
  EXPECT_TRUE(e->key({'.', 0, false}));   // stays ASCII '.' after digit
  EXPECT_EQ(e->takeCommit(), ".");

  // Apostrophe mid-composition without Pinyin fallback commits top candidate and emits quote
  typeStr(*e, "kh");
  EXPECT_TRUE(e->key({'\'', 0, false}));
  EXPECT_FALSE(e->composing());
  EXPECT_EQ(e->takeCommit(), "中‘");

  // Dead 4-letter code (空码) without Pinyin fallback clears cleanly on 5th letter instead of growing unbounded
  typeStr(*e, "abcd");
  EXPECT_TRUE(e->composing());
  EXPECT_TRUE(e->candidates(5).empty());
  e->key({'g', 0, false});
  EXPECT_TRUE(e->composing());
  EXPECT_EQ(e->input(), "g");
  EXPECT_EQ(e->candidates(2)[0].text, "一");
  e->clear();
}

TEST_F(WubiTest, FixedCodeOrderPreservedAcrossPicks) {
  auto e = makeWubi({dictPath, 0, 0, (tmpDir / "user").string(), nullptr, {}});

  // Pick secondary candidate '王' under 'g' -> 'g' must keep fixed order [一, 王]
  typeStr(*e, "g");
  e->key({'2', 0, false});
  EXPECT_EQ(e->takeCommit(), "王");

  typeStr(*e, "g");
  auto cands = e->candidates(3);
  ASSERT_GE(cands.size(), 2u);
  EXPECT_EQ(cands[0].text, "一");
  EXPECT_EQ(cands[1].text, "王");
  e->key({' ', 0, false});
  EXPECT_EQ(e->takeCommit(), "一");

  // Same for 4-char code 'ggtt': picking '来来往往' must not displace '五笔'
  typeStr(*e, "ggtt");
  e->key({'2', 0, false});
  EXPECT_EQ(e->takeCommit(), "来来往往");

  typeStr(*e, "ggtt");
  cands = e->candidates(3);
  ASSERT_GE(cands.size(), 2u);
  EXPECT_EQ(cands[0].text, "五笔");
  EXPECT_EQ(cands[1].text, "来来往往");
}

TEST_F(WubiTest, FourthKeyUniqueAutoCommitAndFifthKeyCommitContinue) {
  auto e = makeWubi({dictPath, 0, 0, (tmpDir / "user").string(), nullptr, {}});

  // Unique 4-key code 'ltif' -> auto-commits 输入法 on 4th key
  typeStr(*e, "lti");
  EXPECT_TRUE(e->composing());
  EXPECT_EQ(e->takeCommit(), "");
  e->key({'f', 0, false});
  EXPECT_FALSE(e->composing());
  EXPECT_EQ(e->takeCommit(), "输入法");

  // Ambiguous 4-key code 'ggtt' (3 matches) waits; 5th key 'k' commits top (五笔) and starts "k"
  typeStr(*e, "ggtt");
  EXPECT_TRUE(e->composing());
  EXPECT_EQ(e->takeCommit(), "");
  e->key({'k', 0, false});
  EXPECT_EQ(e->takeCommit(), "五笔");
  EXPECT_TRUE(e->composing());
  EXPECT_EQ(e->input(), "k");
  typeStr(*e, "hlg");
  e->key({' ', 0, false});
  EXPECT_EQ(e->takeCommit(), "中国");
  EXPECT_FALSE(e->composing());
}

TEST_F(WubiTest, ZUniversalWildcardAndHints) {
  auto e = makeWubi({dictPath, 0, 0, (tmpDir / "user").string(), nullptr, {}});

  // Lone 'z' waits cleanly with aux hint; Space clears cleanly
  typeStr(*e, "z");
  EXPECT_TRUE(e->composing());
  EXPECT_FALSE(e->aux().empty());
  EXPECT_TRUE(e->candidates(5).empty());
  e->key({' ', 0, false});
  EXPECT_FALSE(e->composing());
  EXPECT_EQ(e->takeCommit(), "");

  // 'wz' matches '你' (wq) and '从' (ww) with code hints in comment
  typeStr(*e, "wz");
  auto cands = e->candidates(10);
  ASSERT_GE(cands.size(), 2u);
  EXPECT_EQ(cands[0].text, "你");
  EXPECT_EQ(cands[0].comment, "wq");
  EXPECT_EQ(cands[1].text, "从");
  EXPECT_EQ(cands[1].comment, "ww");
  e->clear();

  // 'aaz' matches '工' (aaa) and '式' (aab) with hints
  typeStr(*e, "aaz");
  cands = e->candidates(10);
  ASSERT_GE(cands.size(), 2u);
  EXPECT_EQ(cands[0].text, "工");
  EXPECT_EQ(cands[0].comment, "aaa");
  e->clear();

  // 'ggtz' matches 'ggtt' (五笔) with hint 'ggtt'
  typeStr(*e, "ggtz");
  cands = e->candidates(10);
  auto it = std::ranges::find_if(cands, [](const Candidate &c) { return c.text == "五笔"; });
  ASSERT_NE(it, cands.end());
  EXPECT_EQ(it->comment, "ggtt");
  e->clear();

  // Leading 'z': 'zgg' matches 'ggg' (王)
  typeStr(*e, "zgg");
  cands = e->candidates(10);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "王");
  EXPECT_EQ(cands[0].comment, "ggg");
  e->clear();

  // 5th letter after a 4-letter 'z' wildcard commits top wildcard candidate and starts fresh with 5th letter
  typeStr(*e, "ggtz");
  const std::string topWild = e->candidates(1).at(0).text;
  e->key({'k', 0, false});
  EXPECT_EQ(e->takeCommit(), topWild);
  EXPECT_TRUE(e->composing());
  EXPECT_EQ(e->input(), "k");
  e->clear();

  // Same 5th-letter commit-and-continue on 4-letter 'z' wildcard with Pinyin fallback enabled
  auto ePy = makeWubi({dictPath, 0, 0, (tmpDir / "user-py-wild").string(), std::make_unique<FakePinyinEngine>(), {}});
  typeStr(*ePy, "ggtz");
  const std::string topWildPy = ePy->candidates(1).at(0).text;
  ePy->key({'k', 0, false});
  EXPECT_EQ(ePy->takeCommit(), topWildPy);
  EXPECT_TRUE(ePy->composing());
  EXPECT_EQ(ePy->input(), "k");
}

TEST_F(WubiTest, PinyinFallbackMixedInputAndExactWubiPriority) {
  auto e = makeWubi({dictPath, 0, 0, (tmpDir / "user").string(), std::make_unique<FakePinyinEngine>(), {}});

  // 1. Pinyin 5+ letter words: nihao -> 你好 [wqvb], zhongguo -> 中国 [khlg]
  typeStr(*e, "nihao");
  EXPECT_TRUE(e->composing());
  EXPECT_EQ(e->preedit().text(), "ni hao");
  auto cands = e->candidates(5);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "你好");
  EXPECT_EQ(cands[0].comment, "wqvb");
  e->key({' ', 0, false});
  EXPECT_EQ(e->takeCommit(), "你好");

  typeStr(*e, "zhongguo");
  EXPECT_EQ(e->preedit().text(), "zhong guo");
  cands = e->candidates(5);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "中国");
  EXPECT_EQ(cands[0].comment, "khlg");
  e->key({' ', 0, false});
  EXPECT_EQ(e->takeCommit(), "中国");

  // 2. 4-letter Pinyin with no exact Wubi match: wubi -> 五笔 [ggtt]
  typeStr(*e, "wubi");
  cands = e->candidates(5);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "五笔");
  EXPECT_EQ(cands[0].comment, "ggtt");
  e->clear();

  // 3. Exact Wubi top-1 is NEVER displaced by Pinyin fallback ('ni' has Wubi exact '快', Pinyin '你' secondary)
  typeStr(*e, "ni");
  cands = e->candidates(10);
  ASSERT_GE(cands.size(), 2u);
  EXPECT_EQ(cands[0].text, "快");  // exact Wubi stays rank 0!
  auto niIt = std::ranges::find_if(cands, [](const Candidate &c) { return c.text == "你"; });
  ASSERT_NE(niIt, cands.end());
  EXPECT_EQ(niIt->comment, "wq");
  e->clear();

  // 4. Pure Wubi 5th-key 顶屏 muscle memory is preserved even when 4-char exact Wubi codes collide
  //    with Pinyin ('wage'+r -> 代表+r, 'tayi'+g -> 长+g), and never commits a Pinyin candidate!
  typeStr(*e, "wage");
  EXPECT_TRUE(e->composing());
  EXPECT_EQ(e->candidates(3)[0].text, "代表");
  e->key({'r', 0, false});
  EXPECT_EQ(e->takeCommit(), "代表");
  EXPECT_TRUE(e->composing());
  EXPECT_EQ(e->input(), "r");
  e->clear();

  typeStr(*e, "tayi");
  EXPECT_TRUE(e->composing());
  EXPECT_EQ(e->candidates(3)[0].text, "长");
  e->key({'g', 0, false});
  EXPECT_EQ(e->takeCommit(), "长");
  EXPECT_TRUE(e->composing());
  EXPECT_EQ(e->input(), "g");
  e->clear();

  // 5. Non-Pinyin unique 4-letter Wubi ('ltif') STILL auto-commits cleanly even with Pinyin fallback enabled!
  typeStr(*e, "ltif");
  EXPECT_FALSE(e->composing());
  EXPECT_EQ(e->takeCommit(), "输入法");

  // 6. z-prefixed Pinyin reverse lookup ('znihao', 'zbeijing') stays in Pinyin mode across 4th/5th keys
  //    even when 'znih'/'zbei' match Wubi wildcards ('声波', '临阵脱逃'), preserving leading 'z' in preedit.
  typeStr(*e, "znihao");
  EXPECT_EQ(e->takeCommit(), "");
  EXPECT_EQ(e->preedit().text(), "z ni hao");
  EXPECT_EQ(e->unfinished(), "znihao");
  cands = e->candidates(5);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "你好");
  EXPECT_EQ(cands[0].comment, "wqvb");
  e->clear();

  typeStr(*e, "zbeijing");
  EXPECT_EQ(e->takeCommit(), "");
  EXPECT_EQ(e->preedit().text(), "z bei jing");
  EXPECT_EQ(e->unfinished(), "zbeijing");
  cands = e->candidates(5);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "北京");
  EXPECT_EQ(cands[0].comment, "uxyi");
  e->clear();

  // 7. Leading-'z' real Pinyin word ('zuo' -> '做') and 'zhaov' never triggers Wubi 5th-key commit on Pinyin '找'
  typeStr(*e, "zuo");
  cands = e->candidates(5);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "做");
  e->clear();

  typeStr(*e, "zhaov");
  EXPECT_EQ(e->takeCommit(), "");
  EXPECT_TRUE(e->composing());
  EXPECT_EQ(e->input(), "zhaov");
  e->clear();

  // 8. Short 4-letter Pinyin fallback ('wang') sizes from requested page depth (reaches all 30 Pinyin cands, not capped at 8)
  typeStr(*e, "wang");
  const auto allWang = e->candidates(50);
  EXPECT_EQ(allWang.size(), 31u);  // 1 Wubi exact ('佢') + 30 Pinyin candidates
  EXPECT_EQ(allWang[0].text, "佢");
  EXPECT_EQ(allWang[1].text, "王");
  // Paging through with default pageSize=6 reaches every candidate with stable indices
  std::vector<std::string> pagedWang;
  for (int p = 0; p < 10; ++p) {
    Page pg = e->page();
    for (const auto &it : pg.items) pagedWang.push_back(it.text);
    if (!pg.hasNext) break;
    e->changePage(true);
  }
  ASSERT_EQ(pagedWang.size(), allWang.size());
  for (size_t i = 0; i < allWang.size(); ++i) EXPECT_EQ(pagedWang[i], allWang[i].text);
}

#ifdef SEBTYPE_PINYIN
TEST_F(WubiTest, RealPinyinEngineIntegration) {
  const std::string zhPath = writeTempFile(tmpDir, "zh.dict", buildTinyZhDict());
  auto py = makePinyin({zhPath, 0, 0, (tmpDir / "py-user").string(), false});
  ASSERT_TRUE(py->available());
  auto e = makeWubi({dictPath, 0, 0, (tmpDir / "wb-user").string(), std::move(py), {}});
  ASSERT_TRUE(e->available());

  // Pinyin fallback through real PinyinEngine
  typeStr(*e, "nihao");
  auto cands = e->candidates(5);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "你好");
  EXPECT_EQ(cands[0].comment, "wqvb");
  e->key({' ', 0, false});
  EXPECT_EQ(e->takeCommit(), "你好");

  typeStr(*e, "zhongguo");
  cands = e->candidates(5);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "中国");
  EXPECT_EQ(cands[0].comment, "khlg");
  e->key({' ', 0, false});
  EXPECT_EQ(e->takeCommit(), "中国");

  // Pure Wubi 86 still works at full speed
  typeStr(*e, "ggtt");
  EXPECT_EQ(e->candidates(3)[0].text, "五笔");
  e->key({' ', 0, false});
  EXPECT_EQ(e->takeCommit(), "五笔");

  // Partial Pinyin fallback selection: selecting '你' from 'nihao' keeps unconsumed 'hao' composing
  typeStr(*e, "nihao");
  cands = e->candidates(10);
  int niIdx = -1;
  for (int i = 0; i < static_cast<int>(cands.size()); ++i) {
    if (cands[i].text == "你") {
      niIdx = i;
      break;
    }
  }
  ASSERT_GE(niIdx, 0);
  e->selectAt(niIdx);
  EXPECT_EQ(e->takeCommit(), "你");
  EXPECT_TRUE(e->composing());
  EXPECT_EQ(e->input(), "hao");
  auto remCands = e->candidates(5);
  ASSERT_FALSE(remCands.empty());
  EXPECT_EQ(remCands[0].text, "好");
  e->key({' ', 0, false});
  EXPECT_EQ(e->takeCommit(), "好");
  EXPECT_FALSE(e->composing());
}
#endif

TEST_F(WubiTest, UserLearningMyWordsCtrlDeleteAndForget) {
  const fs::path userDir = tmpDir / "user";
  fs::create_directories(userDir);
  // Shared zh_my_words.tsv: Han phrases auto-encode to Wubi 86 ('pfrp' for 赛博打字, 'ggtt' for 一王笔笔),
  // while non-Han Pinyin shortcut ('Gmail\tgm') must NOT hijack Wubi code 'gm'.
  {
    std::ofstream out(userDir / "zh_my_words.tsv");
    out << "赛博打字\tsai bo da zi\t1000\n";
    out << "一王笔笔\tyi wang bi bi\t2000\n";
    out << "Gmail\tgm\t1000\n";
  }

  auto e = makeWubi({dictPath, 0, 0, userDir.string(), nullptr, {}});

  // Shared zh_my_words.tsv entry works via Wubi 86 auto-encoded code 'pfrp' (unique -> 4th-key auto-commit!)
  typeStr(*e, "pfrp");
  EXPECT_FALSE(e->composing());
  EXPECT_EQ(e->takeCommit(), "赛博打字");

  // Picking a My words entry must NOT copy it into wb86_learned.tsv, so removing it from zh_my_words.tsv removes it!
  e->save();
  {
    std::ofstream out(userDir / "zh_my_words.tsv");
    out << "一王笔笔\tyi wang bi bi\t2000\n";
    out << "Gmail\tgm\t1000\n";
  }
  e->reload();
  typeStr(*e, "pfrp");
  EXPECT_TRUE(e->candidates(5).empty());
  e->clear();

  // Non-Han Pinyin shortcut 'Gmail\tgm' in zh_my_words.tsv must NOT appear under Wubi 'gm'
  typeStr(*e, "gm");
  for (const auto &c : e->candidates(10)) EXPECT_NE(c.text, "Gmail");
  e->clear();

  // Shared zh_my_words.tsv entry pinned at rank 0 for colliding code 'ggtt'
  typeStr(*e, "ggtt");
  auto cands = e->candidates(5);
  ASSERT_GE(cands.size(), 4u);
  EXPECT_EQ(cands[0].text, "一王笔笔");
  EXPECT_EQ(cands[1].text, "五笔");
  EXPECT_EQ(cands[2].text, "来来往往");
  e->clear();

  // Engine::learn() receives Pinyin codes from chinese.cpp; it must ignore the Pinyin code ('ni')
  // and encode '你好国' under its canonical Wubi 86 code ('wvlg') without polluting 'ni'.
  e->learn("ni", "你好国");
  typeStr(*e, "ni");
  EXPECT_EQ(e->candidates(5)[0].text, "快");
  for (const auto &c : e->candidates(5)) EXPECT_NE(c.text, "你好国");
  e->clear();

  // Novel learned phrase persists across save/reload and is removable with Ctrl+Delete.
  e->learn("zhongguo", "中打国");  // k + r + lg = krlg (novel)
  e->learn("zhongguo", "中国好");  // k + l + vb = klvb (novel)
  e->save();

  auto e2 = makeWubi({dictPath, 0, 0, userDir.string(), nullptr, {}});
  typeStr(*e2, "krl");
  cands = e2->candidates(5);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "中打国");
  EXPECT_TRUE(cands[0].learned);
  e2->clear();

  // Learn a novel phrase colliding with existing 4-code 'ggtt' ('五笔' stays ahead; novel appears after dict)
  // '王一笔笔' -> g+g+t+t = ggtt!
  e2->learn("wangyibibi", "王一笔笔");
  typeStr(*e2, "ggtt");
  cands = e2->candidates(10);
  ASSERT_GE(cands.size(), 5u);
  EXPECT_EQ(cands[0].text, "一王笔笔");
  EXPECT_EQ(cands[1].text, "五笔");
  auto novelIt = std::ranges::find_if(cands, [](const Candidate &c) { return c.text == "王一笔笔"; });
  ASSERT_NE(novelIt, cands.end());
  const int novelIdx = static_cast<int>(novelIt - cands.begin());
  e2->highlightAt(novelIdx);
  // Ctrl+Delete removes learned entry
  e2->key({kDelete, mod::Ctrl, false});
  cands = e2->candidates(10);
  EXPECT_EQ(std::ranges::find_if(cands, [](const Candidate &c) { return c.text == "王一笔笔"; }), cands.end());
  e2->clear();

  // forget() wipes learned entries while preserving My words
  e2->forget();
  EXPECT_TRUE(e2->forgetError().empty());
  typeStr(*e2, "krl");
  EXPECT_TRUE(e2->candidates(5).empty());
  e2->clear();
  typeStr(*e2, "ggtt");
  EXPECT_EQ(e2->candidates(3)[0].text, "一王笔笔");
  e2->clear();

  // Learning disabled (incognito) does not learn
  e2->applySettings(Settings{}, false);
  e2->learn("zhongguo", "中打国");
  typeStr(*e2, "krl");
  EXPECT_TRUE(e2->candidates(5).empty());
}

TEST_F(WubiTest, ConcurrentStoresSavePreservesBothAndCtrlDeleteBeatsFutureSynced) {
  const fs::path userDir = tmpDir / "concurrent";
  fs::create_directories(userDir);
  WubiDict dict;
  ASSERT_TRUE(dict.openFile(dictPath));

  // 1. Two open stores sharing one profile: learning in both and saving only the first keeps both words.
  int64_t fakeNow = 1700000000;
  auto clk = [&] { return fakeNow; };
  WubiStore s1, s2;
  s1.init(userDir.string(), &dict, clk);
  s2.init(userDir.string(), &dict, clk);

  s1.learn("krlg", "中打国", true);
  s2.learn("klvb", "中国好", true);
  s1.save();  // must merge on-disk WAL from s2 before compacting!

  WubiStore s3;
  s3.init(userDir.string(), &dict, clk);
  ASSERT_EQ(s3.lookupExact("krlg").size(), 1u);
  EXPECT_EQ(s3.lookupExact("krlg")[0].text, "中打国");
  ASSERT_EQ(s3.lookupExact("klvb").size(), 1u);
  EXPECT_EQ(s3.lookupExact("klvb")[0].text, "中国好");

  // 2. Synced entry timestamped 60s ahead of local clock is cleanly suppressed by removeLearned().
  const fs::path syncDir = userDir / "sync" / "peer-laptop";
  fs::create_directories(syncDir);
  {
    std::ofstream out(syncDir / "wb86_learned.txt");
    out << WubiStore::kHeader;
    out << "wvlg\t你好国\t5\t" << (fakeNow + 60) << "\t0\n";
  }
  WubiStore s4;
  s4.init(userDir.string(), &dict, clk);
  ASSERT_EQ(s4.lookupExact("wvlg").size(), 1u);
  EXPECT_EQ(s4.lookupExact("wvlg")[0].text, "你好国");
  EXPECT_TRUE(s4.removeLearned("wvlg", "你好国"));
  EXPECT_TRUE(s4.lookupExact("wvlg").empty());
  s4.save();

  WubiStore s5;
  s5.init(userDir.string(), &dict, clk);
  EXPECT_TRUE(s5.lookupExact("wvlg").empty());

  // 3. Forgotten words stay forgotten AND stale in-memory learning in Store A is purged on save()
  //    so re-learning starts cleanly at count=1 (not 3).
  const fs::path userDir2 = tmpDir / "concurrent-forget";
  fs::create_directories(userDir2);
  WubiStore f1, f2;
  f1.init(userDir2.string(), &dict, clk);
  f2.init(userDir2.string(), &dict, clk);
  f1.learn("krlg", "中打国", true);
  f1.learn("krlg", "中打国", true);  // commits=2, timestamp bumped ahead of fakeNow
  f2.forget();
  f1.save();  // observes forget watermark and purges stale in-memory own_ + rebuilds index

  EXPECT_TRUE(f1.lookupExact("krlg").empty());
  WubiStore f3;
  f3.init(userDir2.string(), &dict, clk);
  EXPECT_TRUE(f3.lookupExact("krlg").empty());

  // Subsequent learning in f1 starts fresh at commits=1 (never reviving stale count=3)
  f1.learn("krlg", "中打国", true);
  ASSERT_EQ(f1.lookupExact("krlg").size(), 1u);
  EXPECT_EQ(f1.lookupExact("krlg")[0].commits, 1);
}

TEST_F(WubiTest, PagingDoesNotShiftLowerPriorityCandidateOnLastPage) {
  MiniWubiDictBuilder b;
  // Single chars needed so encodePhrase("自定义词") -> 'ipwy'
  b.add("iiii", "自", 40000);
  b.add("pppp", "定", 40000);
  b.add("wwww", "义", 40000);
  b.add("yyyy", "词", 40000);
  // 28 exact dictionary matches under 4-letter code 'ipwy'
  for (int i = 0; i < 28; ++i) {
    b.add("ipwy", "字" + std::to_string(i), static_cast<uint16_t>(50000 - i * 100));
  }
  const std::string p = writeTempFile(tmpDir, "exact_paging.dict", b.build());
  const fs::path udir = tmpDir / "exact-paging-user";
  fs::create_directories(udir);
  auto e = makeWubi({p, 0, 0, udir.string(), nullptr, {}});
  e->learn("zidingyici", "自定义词");  // learned novel word under 'ipwy' (appended after exact dict matches)
  Settings s;
  s.pageSize = 5;
  e->applySettings(s, true);

  typeStr(*e, "ipwy");
  // Page to the final page containing '自定义词'
  std::string displayedText;
  int slotOnPage = -1;
  for (int pgIdx = 0; pgIdx < 10; ++pgIdx) {
    Page pg = e->page();
    for (int i = 0; i < static_cast<int>(pg.items.size()); ++i) {
      if (pg.items[i].text == "自定义词") {
        displayedText = pg.items[i].text;
        slotOnPage = i;
        break;
      }
    }
    if (slotOnPage >= 0 || !pg.hasNext) break;
    e->changePage(true);
  }
  ASSERT_GE(slotOnPage, 0);
  e->select(slotOnPage);
  EXPECT_EQ(e->takeCommit(), displayedText);
}

TEST_F(WubiTest, PagingDoesNotStopPrematurelyAfterDeduplication) {
  MiniWubiDictBuilder b;
  b.add("a", "工", 60000);
  b.add("a", "戈", 55000);
  // Duplicate exact texts under longer codes (like real wbx.txt: a/aaa/aaaa -> 工)
  b.add("aa", "工", 60000);
  b.add("aaa", "工", 60000);
  b.add("aaaa", "工", 60000);
  b.add("aaab", "戈", 55000);
  // 40 distinct prefix completions under 'a'
  for (int i = 0; i < 40; ++i) {
    std::string code = "a";
    code.push_back(static_cast<char>('a' + (i / 20)));
    code.push_back(static_cast<char>('b' + (i % 20)));
    b.add(code, "词" + std::to_string(i), static_cast<uint16_t>(50000 - i * 100));
  }
  const std::string p = writeTempFile(tmpDir, "paging.dict", b.build());
  auto e = makeWubi({p, 0, 0, "", nullptr, {}});
  typeStr(*e, "a");

  // Page through all 42 distinct candidates (2 exact + 40 prefix) using default pageSize=6
  int totalSeen = 0;
  for (int pIdx = 0; pIdx < 20; ++pIdx) {
    Page pg = e->page();
    totalSeen += static_cast<int>(pg.items.size());
    if (!pg.hasNext) break;
    e->changePage(true);
  }
  EXPECT_EQ(totalSeen, 42);
}

TEST_F(WubiTest, OptionalLmTieBreaking) {
  auto lm = [](const std::string &ctx, const std::vector<std::string> &texts) -> std::vector<float> {
    std::vector<float> scores;
    for (const auto &t : texts) {
      if (ctx.find("是一家") != std::string::npos && t == "跨国") scores.push_back(-1.0f);
      else scores.push_back(-6.0f);
    }
    return scores;
  };
  auto e = makeWubi({dictPath, 0, 0, (tmpDir / "user").string(), nullptr, lm});

  // Without context: default dict order ('中国' first)
  typeStr(*e, "khlg");
  EXPECT_EQ(e->candidates(3)[0].text, "中国");
  e->clear();

  // With strong context favoring '跨国' on 4-char ambiguous code: LM promotes '跨国' to rank 0
  e->setContext("是一家", {}, false);
  typeStr(*e, "khlg");
  EXPECT_EQ(e->candidates(3)[0].text, "跨国");
  e->clear();

  // 1..3 char fixed 简码 ('g') is never reordered by LM
  typeStr(*e, "g");
  EXPECT_EQ(e->candidates(3)[0].text, "一");
}

TEST_F(WubiTest, CapsLockSyncsWithModLockAndNeverInverts) {
  auto e = makeWubi({dictPath, 0, 0, (tmpDir / "user").string(), nullptr, {}});
  ASSERT_TRUE(e->available());

  // Caps Lock ON (mods=0) commits active raw input and enters Latin.
  typeStr(*e, "kh");
  EXPECT_FALSE(e->key({kCaps_Lock, 0, false}));
  EXPECT_TRUE(e->latin());
  EXPECT_EQ(e->takeCommit(), "kh");

  // Pressing Caps Lock ON again while already in Latin stays in Latin (no blind flip).
  EXPECT_FALSE(e->key({kCaps_Lock, 0, false}));
  EXPECT_TRUE(e->latin());

  // Caps Lock OFF (mod::Lock) returns to Chinese; repeating OFF stays in Chinese (no inversion).
  EXPECT_FALSE(e->key({kCaps_Lock, mod::Lock, false}));
  EXPECT_FALSE(e->latin());
  EXPECT_FALSE(e->key({kCaps_Lock, mod::Lock, false}));
  EXPECT_FALSE(e->latin());

  // Keys with mod::Lock set pass through without Chinese punctuation interception (and commit composing input).
  typeStr(*e, "kh");
  EXPECT_FALSE(e->key({'A', mod::Lock, false}));
  EXPECT_EQ(e->takeCommit(), "kh");
  EXPECT_FALSE(e->key({',', mod::Lock, false}));
  EXPECT_TRUE(e->takeCommit().empty());

  // Shift-English (abc) -> Caps Lock ON -> Caps Lock OFF restores Shift-English (abc).
  e->setLatin(true);
  EXPECT_FALSE(e->key({kCaps_Lock, 0, false}));
  EXPECT_TRUE(e->latin());
  EXPECT_FALSE(e->key({kCaps_Lock, mod::Lock, false}));
  EXPECT_TRUE(e->latin());
  e->setLatin(false);

  // Ctrl/Alt + Caps Lock chords do not toggle Latin.
  EXPECT_FALSE(e->key({kCaps_Lock, mod::Ctrl, false}));
  EXPECT_FALSE(e->key({kCaps_Lock, mod::Alt, false}));
  EXPECT_FALSE(e->latin());
}

TEST_F(WubiTest, ContextPrivacyHygienePunctuationRecentContextAndSessionCache) {
  MiniWubiDictBuilder b;
  b.add("g", "一", 60000);
  b.add("g", "王", 50000);
  b.add("qwer", "甲词", 50000);
  b.add("qwer", "乙词", 40000);
  const std::string p = writeTempFile(tmpDir, "ctx_hygiene.dict", b.build());

  std::string lastLmCtx;
  int lmCalls = 0;
  bool favorSecondSlightly = false;
  WubiPaths wp{p, 0, 0, (tmpDir / "user-ctx").string(), nullptr, {}};
  wp.lmScore = [&](const std::string &ctx, const std::vector<std::string> &cands) {
    lastLmCtx = ctx;
    ++lmCalls;
    std::vector<float> scores(cands.size(), -2.0f);
    if (favorSecondSlightly && cands.size() >= 2) {
      // Candidate 1 leads by +1.2 nats (< 2.5*ln(2) = 1.733 prior alone, so SessionCache +0.8 breaks the close tie).
      scores[0] = -2.5f;
      scores[1] = -1.3f;
    }
    return scores;
  };
  auto e = makeWubi(std::move(wp));
  ASSERT_TRUE(e->available());

  // 1. Normal commit + full-width punctuation + Caps-Lock commit preserve and append to contextBefore_.
  typeStr(*e, "qwer");
  e->key({' ', 0, false});
  EXPECT_EQ(e->takeCommit(), "甲词");
  EXPECT_TRUE(e->key({',', 0, false}));
  EXPECT_EQ(e->takeCommit(), "，");
  typeStr(*e, "ab");
  EXPECT_FALSE(e->key({'A', mod::Lock, false}));  // Caps-Lock commit preserves earlier contextBefore_
  EXPECT_EQ(e->takeCommit(), "ab");
  lmCalls = 0;
  typeStr(*e, "qwer");
  (void)e->candidates(4);
  EXPECT_GT(lmCalls, 0);
  EXPECT_EQ(lastLmCtx, "甲词，ab");

  // 2. Idle Alt+BackSpace (word-delete) clears contextBefore_, and clear() wipes contextBefore_.
  e->clear();
  e->setContext("北京上海", "", false);
  EXPECT_FALSE(e->key({kBackSpace, mod::Alt, false}));
  lmCalls = 0;
  lastLmCtx.clear();
  typeStr(*e, "qwer");
  (void)e->candidates(4);
  EXPECT_EQ(lmCalls, 0);  // Alt+BackSpace cleared contextBefore_

  e->clear();
  e->setContext("北京", "", false);
  e->clear();
  lmCalls = 0;
  lastLmCtx.clear();
  typeStr(*e, "qwer");
  (void)e->candidates(4);
  EXPECT_EQ(lmCalls, 0);  // no live context and no RecentContext -> lmScore skipped

  // 3. setField(Field::Password) wipes contextBefore_ and refuses setContext().
  e->setContext("北京", "", false);
  e->setField(Field::Password);
  e->setContext("secret", "", false);
  e->setField(Field::Text);
  lmCalls = 0;
  typeStr(*e, "qwer");
  (void)e->candidates(4);
  EXPECT_EQ(lmCalls, 0);

  // 3b. Digit-separator state survives digit-ending setContext() and clears after literal non-digit commits.
  e->clear();
  EXPECT_FALSE(e->key({'1', 0, false}));
  e->setContext("1", "", false);
  EXPECT_TRUE(e->key({'.', 0, false}));
  EXPECT_EQ(e->takeCommit(), ".");
  EXPECT_FALSE(e->key({'1', 0, false}));
  e->setContext("1$", "", false);
  EXPECT_TRUE(e->key({'.', 0, false}));
  EXPECT_EQ(e->takeCommit(), "。");
  EXPECT_FALSE(e->key({'1', 0, false}));
  e->setContext("1.", "", false);
  EXPECT_TRUE(e->key({'.', 0, false}));
  EXPECT_EQ(e->takeCommit(), "。");

  // 4. forget() wipes contextBefore_.
  e->clear();
  e->setContext("北京", "", false);
  e->forget();
  lmCalls = 0;
  typeStr(*e, "qwer");
  (void)e->candidates(4);
  EXPECT_EQ(lmCalls, 0);

  // 5. RecentContext fallback supplies cross-Enter context to lmScore when contextBefore_ is empty,
  //    and SessionCache acts as a gentle tie-breaker with LM without flipping fixed defaults alone.
  e->clear();
  auto now = std::chrono::steady_clock::time_point{std::chrono::seconds(6000)};
  RecentContext rc([&] { return now; });
  rc.recordTurn("app.wubi", "热爱祖国");
  rc.recordCommit("app.wubi", "乙词", "qwer", Lang::Chinese);
  rc.recordCommit("app.wubi", "王", "g", Lang::Chinese);
  e->setRecentContext(&rc, "app.wubi");

  // With flat LM scores, gentle SessionCache boost (+0.8) does NOT flip fixed 4-key default ("甲词" stays #1).
  lmCalls = 0;
  lastLmCtx.clear();
  favorSecondSlightly = false;
  typeStr(*e, "qwer");
  const auto cFlat = e->candidates(4);
  ASSERT_GE(cFlat.size(), 2u);
  EXPECT_GT(lmCalls, 0);
  EXPECT_NE(lastLmCtx.find("热爱祖国"), std::string::npos);
  EXPECT_EQ(cFlat[0].text, "甲词");
  e->clear();

  // When LM leans toward "乙词" (close tie), SessionCache gently breaks the tie in favor of "乙词".
  favorSecondSlightly = true;
  typeStr(*e, "qwer");
  const auto cTie = e->candidates(4);
  ASSERT_GE(cTie.size(), 2u);
  EXPECT_EQ(cTie[0].text, "乙词");
  e->clear();

  // Without any LM scorer, a single SessionCache commit NEVER flips fixed 4-key Space defaults.
  auto noLm = makeWubi({p, 0, 0, (tmpDir / "user-nolm").string(), nullptr, {}});
  noLm->setRecentContext(&rc, "app.wubi");
  typeStr(*noLm, "qwer");
  ASSERT_GE(noLm->candidates(4).size(), 2u);
  EXPECT_EQ(noLm->candidates(4)[0].text, "甲词");

  // 1-char fixed 简码 'g' MUST NEVER be perturbed by SessionCache ("一" stays #1 even though "王" is in SessionCache).
  typeStr(*e, "g");
  const auto c1 = e->candidates(4);
  ASSERT_GE(c1.size(), 2u);
  EXPECT_EQ(c1[0].text, "一");
}

TEST_F(WubiTest, PinyinFallbackContextForwardingAndFixedShortCodes) {
  MiniWubiDictBuilder b;
  b.add("g", "一", 60000);
  b.add("g", "王", 50000);
  b.add("gg", "五", 55000);
  b.add("gg", "王", 45000);
  b.add("qwe", "甲三", 50000);
  b.add("qwe", "乙三", 40000);
  b.add("qwer", "甲四", 50000);
  b.add("qwer", "乙四", 40000);
  const std::string p = writeTempFile(tmpDir, "ctx_py_3char.dict", b.build());

  float secondBoost = 0.0f;
  WubiPaths wp{p, 0, 0, (tmpDir / "user-py3").string(), std::make_unique<FakePinyinEngine>(), {}};
  wp.lmScore = [&](const std::string & /*ctx*/, const std::vector<std::string> &cands) {
    std::vector<float> scores(cands.size(), -4.0f);
    if (cands.size() >= 2) scores[1] = -4.0f + secondBoost;
    return scores;
  };
  auto e = makeWubi(std::move(wp));
  ASSERT_TRUE(e->available());

  // 1. Pinyin fallback receives effective context (live contextBefore_ + RecentContext fallback) and keeps selectAt in sync.
  typeStr(*e, "zgushi");
  ASSERT_GE(e->candidates(4).size(), 2u);
  EXPECT_EQ(e->candidates(4)[0].text, "股市");
  e->clear();

  e->setContext("讲", "", false);
  typeStr(*e, "zgushi");
  ASSERT_GE(e->candidates(4).size(), 2u);
  EXPECT_EQ(e->candidates(4)[0].text, "故事");
  e->selectAt(0);
  EXPECT_EQ(e->takeCommit(), "故事");

  // RecentContext fallback supplies cross-Enter "讲" to Pinyin fallback when live contextBefore_ is empty.
  e->setContext("", "", false);
  auto now = std::chrono::steady_clock::time_point{std::chrono::seconds(7000)};
  RecentContext rc([&] { return now; });
  rc.recordTurn("app.wubi", "讲");
  e->setRecentContext(&rc, "app.wubi");
  typeStr(*e, "zgushi");
  ASSERT_GE(e->candidates(4).size(), 2u);
  EXPECT_EQ(e->candidates(4)[0].text, "故事");
  e->clear();

  // Password field suppresses context forwarding to Pinyin fallback.
  e->setField(Field::Password);
  e->setField(Field::Text);
  e->setRecentContext(&rc, "");
  typeStr(*e, "zgushi");
  ASSERT_GE(e->candidates(4).size(), 2u);
  EXPECT_EQ(e->candidates(4)[0].text, "股市");
  e->clear();

  // 2. 1-char ('g'), 2-char ('gg'), and 3-char ('qwe') fixed 简码 MUST stay strictly untouched even with +4.0 LM boost
  //    and non-empty context (#740), while 4-char ambiguous codes ('qwer') still tie-break via LM!
  secondBoost = 4.0f;
  for (const auto &[code, first] : std::vector<std::pair<const char *, const char *>>{
           {"g", "一"}, {"gg", "五"}, {"qwe", "甲三"}}) {
    e->setContext("关于", "", false);
    typeStr(*e, code);
    ASSERT_GE(e->candidates(4).size(), 2u);
    EXPECT_EQ(e->candidates(4)[0].text, first) << "fixed short code=" << code;
    e->clear();
  }

  e->setContext("关于", "", false);
  typeStr(*e, "qwer");
  ASSERT_GE(e->candidates(4).size(), 2u);
  EXPECT_EQ(e->candidates(4)[0].text, "乙四");
  e->clear();
}

}  // namespace
