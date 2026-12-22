// SebType core: unit tests for SebType's own 中文 Pinyin engine (zh.dict, lattice, UserStore, Engine). Apache-2.0, SebType.
#include <sebtype/core.h>
#include <sebtype/hosts.h>

#include "pinyin_dict.h"
#include "pinyin_lattice.h"
#include "pinyin_store.h"

#include <gtest/gtest.h>

#include <algorithm>
#include <cmath>
#include <cstdlib>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <map>
#include <regex>
#include <string>
#include <vector>

using namespace sebtype;
using namespace sebtype::pinyin;
namespace fs = std::filesystem;

namespace {

constexpr uint32_t kBackSpace = 0xff08, kReturn = 0xff0d, kEscape = 0xff1b, kLeft = 0xff51, kUp = 0xff52,
                   kRight = 0xff53, kDown = 0xff54, kPageUp = 0xff55, kPageDown = 0xff56, kKP_1 = 0xffb1,
                   kShift_L = 0xffe1, kShift_R = 0xffe2, kCaps_Lock = 0xffe5, kDelete = 0xffff;

// Helper to build a valid SBZH v1 binary fixture completely in-process (zero network / Python dependency).
class MiniDictBuilder {
 public:
  MiniDictBuilder() {
    // Sorted canonical syllables needed by tests (must be strictly ASCII sorted!)
    static const char *kSyls[] = {
        "a",    "ai",    "an",    "ang",   "ao",   "ba",   "bai",  "ban",  "bang", "bao",  "bei",  "ben",  "beng", "bi",   "bian", "bin",
        "bing", "bu",    "ca",    "cai",  "can",  "cang", "cha",  "chai", "chan", "chang","chao", "che",  "chen", "cheng","chi",  "chong",
        "chu",  "chun",  "ci",    "cun",  "da",   "dan",  "dang", "dao",  "de",   "di",   "dian", "dou",  "dong", "du",   "duan",
        "duo",  "e",     "en",    "eng",  "er",   "fa",   "fan",  "fang", "fei",  "fen",  "feng", "fu",   "ga",
        "gan",  "gang",  "gao",   "ge",   "gei",  "gen",  "geng", "gong", "gou",  "gu",   "gua",  "guan", "guang","guo",  "ha",
        "hai",  "han",   "hang",  "hao",  "he",   "hen",  "heng", "hong", "hou",  "hu",   "hua",  "huan", "huang","hui",
        "ji",   "jia",   "jian",  "jiang","jiao", "jie",  "jin",  "jing", "jiu",  "ju",   "jue",  "ka",   "kai",  "kan",
        "kang", "ke",    "ken",   "keng", "kong", "ku",   "kuai", "kuan", "kuang","la",   "lai",  "lan",  "lang",
        "lao",  "le",    "lei",   "li",   "lian", "liang","lin",  "ling", "liu",  "long", "lu",   "luan", "lv",
        "lve",  "m",     "ma",    "mai",  "man",  "mang", "mao",  "me",   "mei",  "men",  "meng", "mi",   "mian", "min",
        "ming", "mo",    "mu",    "na",   "nai",  "nan",  "nang", "ne",   "nei",  "nen",  "neng", "ni",   "nian",
        "niang","nin",   "ning",  "niu",  "nu",   "nuan", "nv",   "nve",  "o",    "pa",   "pan",  "pang", "pi",
        "pian", "pin",   "ping",  "po",   "pu",   "qi",   "qian", "qiang","qing", "qu",   "quan", "que",  "ran",
        "rang", "re",    "ren",   "reng", "ri",   "rong", "ru",   "ruan", "sa",   "san",  "sang", "se",   "sen",
        "seng", "sha",   "shan",  "shang","she",  "shei", "shen", "sheng","shi",  "shou", "shu",  "shua", "shuan",
        "shuang","shui", "shuo",  "si",   "song", "su",   "suan", "ta",   "tai",  "tan",  "tang", "te",   "teng",
        "ti",   "tian",  "ting",  "tong", "tou",  "tu",   "tuan", "wa",   "wai",  "wan",  "wang", "wei",  "wen",
        "weng", "wo",    "wu",    "xi",   "xia",  "xian", "xiang","xiao", "xie",  "xin",  "xing", "xiong","xu",   "xuan",
        "xue",  "xun",   "ya",    "yan",   "yang", "yao",  "ye",   "yi",   "yin",  "ying", "yong", "you",  "yu",   "yuan",
        "yue",  "yun",   "za",    "zai",  "zan",  "zang", "zao",  "ze",   "zen",  "zeng", "zha",  "zhan", "zhang",
        "zhao", "zhe",   "zhen",  "zheng","zhi",  "zhong","zhou", "zhu",  "zhuan","zhuang","zi",  "zong", "zou",  "zu",
        "zuan", "zuo",
    };
    for (const char *s : kSyls) {
      syls_.emplace_back(s);
    }
    std::sort(syls_.begin(), syls_.end());
    syls_.erase(std::unique(syls_.begin(), syls_.end()), syls_.end());
    for (size_t i = 0; i < syls_.size(); ++i) sylToId_[syls_[i]] = static_cast<uint16_t>(i + 1);
  }

  void addChar(const std::string &utf8, const std::vector<std::string> &readings, float logP = -5.0f) {
    const auto cps = utf8Codepoints(utf8);
    ASSERT_EQ(cps.size(), 1u);
    char32_t cp = cps[0];
    auto &rlist = charReadings_[cp];
    for (const auto &r : readings) {
      uint16_t sid = sylToId_.at(r);
      if (std::ranges::find(rlist, sid) == rlist.end()) rlist.push_back(sid);
    }
    // Also add as single-char word
    uint32_t wid = ensureWord(utf8, logP);
    for (size_t i = 0; i < readings.size(); ++i) {
      postings_.push_back({{sylToId_.at(readings[i])}, wid, static_cast<uint16_t>(i == 0 ? 0 : 128)});
    }
  }

  uint32_t addWord(const std::string &utf8, const std::vector<std::string> &syls, float logP, bool addAbbr = true) {
    const auto cps = utf8Codepoints(utf8);
    for (size_t i = 0; i < cps.size() && i < syls.size(); ++i) {
      uint16_t sid = sylToId_.at(syls[i]);
      auto &rlist = charReadings_[cps[i]];
      if (std::ranges::find(rlist, sid) == rlist.end()) rlist.push_back(sid);
    }
    uint32_t wid = ensureWord(utf8, logP);
    std::vector<uint16_t> sids;
    for (const auto &s : syls) sids.push_back(sylToId_.at(s));
    postings_.push_back({sids, wid, 0});
    if (addAbbr && sids.size() >= 2 && sids.size() <= 4) {
      std::array<uint8_t, 5> inits{};
      for (size_t i = 0; i < sids.size() && i < 4; ++i) inits[i] = initialIdOf(syls[i]);
      uint32_t key = packAbbrKey(inits.data(), sids.size());
      abbrs_[key].push_back({logP, wid});
    }
    return wid;
  }

  void addBigram(uint32_t prevWid, uint32_t nextWid, float logP) {
    bigrams_[prevWid].push_back({nextWid, static_cast<uint16_t>(std::clamp<int>(std::lround(-logP * 64.0f), 0, 4095))});
  }

  void addS2TChar(const std::string &s, const std::string &t) {
    s2tChars_.emplace_back(utf8Codepoints(s)[0], utf8Codepoints(t)[0]);
  }
  void addT2SChar(const std::string &t, const std::string &s) {
    t2sChars_.emplace_back(utf8Codepoints(t)[0], utf8Codepoints(s)[0]);
  }
  void addS2TPhrase(const std::string &s, const std::string &t) { s2tPhrases_.emplace_back(s, t); }
  void addT2SPhrase(const std::string &t, const std::string &s) { t2sPhrases_.emplace_back(t, s); }
  void addEmoji(const std::string &word, const std::string &emojis) { emojis_.emplace_back(word, emojis); }
  void addLatin(const std::string &key, const std::string &val, float score, uint8_t kind) {
    latins_.push_back({key, val, static_cast<int16_t>(std::lround(score * 256.0f)), kind});
  }

  std::vector<uint8_t> build() {
    auto appendRaw = [](std::vector<uint8_t> &buf, const void *p, size_t n) {
      const auto *b = static_cast<const uint8_t *>(p);
      buf.insert(buf.end(), b, b + n);
    };
    auto align8 = [](std::vector<uint8_t> &buf) {
      while (buf.size() % 8 != 0) buf.push_back(0);
    };
    auto finalOf = [](const std::string &s) -> uint8_t {
      if (s.ends_with("iang")) return 8;
      if (s.ends_with("ian")) return 7;
      if (s.ends_with("uang")) return 10;
      if (s.ends_with("uan")) return 9;
      if (s.ends_with("ang")) return 2;
      if (s.ends_with("an")) return 1;
      if (s.ends_with("eng")) return 4;
      if (s.ends_with("en")) return 3;
      if (s.ends_with("ing")) return 6;
      if (s.ends_with("in")) return 5;
      return 0;
    };

    // 1. SYLB
    std::vector<uint8_t> sylb;
    SylEntry emptySyl{};
    appendRaw(sylb, &emptySyl, sizeof(emptySyl));
    for (const auto &s : syls_) {
      SylEntry e{};
      std::memcpy(e.text, s.data(), std::min<size_t>(s.size(), 7));
      e.len = static_cast<uint8_t>(s.size());
      e.initId = initialIdOf(s);
      e.finalId = finalOf(s);
      appendRaw(sylb, &e, sizeof(e));
    }

    // 2. CHAR
    std::vector<uint32_t> charCps;
    std::map<char32_t, uint16_t> cpToCid;
    for (const auto &[cp, _] : charReadings_) {
      cpToCid[cp] = static_cast<uint16_t>(charCps.size());
      charCps.push_back(static_cast<uint32_t>(cp));
    }
    std::vector<uint32_t> readOffs{0};
    std::vector<uint16_t> readSyls;
    for (const auto &[cp, rlist] : charReadings_) {
      readSyls.insert(readSyls.end(), rlist.begin(), rlist.end());
      readOffs.push_back(static_cast<uint32_t>(readSyls.size()));
    }
    std::vector<uint8_t> charSec;
    CharSectionHeader chdr{static_cast<uint32_t>(charCps.size()), static_cast<uint32_t>(readSyls.size()), {0, 0}};
    appendRaw(charSec, &chdr, sizeof(chdr));
    appendRaw(charSec, charCps.data(), charCps.size() * sizeof(uint32_t));
    appendRaw(charSec, readOffs.data(), readOffs.size() * sizeof(uint32_t));
    appendRaw(charSec, readSyls.data(), readSyls.size() * sizeof(uint16_t));

    // 3. WORD
    std::vector<WordMeta> wmetas;
    std::vector<uint16_t> wchars;
    for (const auto &w : words_) {
      const auto cps = utf8Codepoints(w.text);
      WordMeta m{static_cast<uint32_t>(wchars.size()), static_cast<uint16_t>(cps.size()),
                 static_cast<int16_t>(std::clamp<int>(std::lround(w.logP * 256.0f), -32767, 0))};
      wmetas.push_back(m);
      for (char32_t cp : cps) wchars.push_back(cpToCid.at(cp));
    }
    std::vector<uint8_t> wordSec;
    WordSectionHeader whdr{static_cast<uint32_t>(wmetas.size()), static_cast<uint32_t>(wchars.size()), {0, 0}};
    appendRaw(wordSec, &whdr, sizeof(whdr));
    appendRaw(wordSec, wmetas.data(), wmetas.size() * sizeof(WordMeta));
    appendRaw(wordSec, wchars.data(), wchars.size() * sizeof(uint16_t));

    // 4 & 5. TRIE + POST (with MSB=1 leaf optimization)
    struct NodeBuild {
      std::map<uint16_t, uint32_t> children;
      std::vector<std::tuple<float, uint32_t, uint16_t>> posts;
    };
    std::vector<NodeBuild> nodes(1);
    for (const auto &p : postings_) {
      uint32_t cur = 0;
      for (uint16_t sid : p.syls) {
        auto [it, ins] = nodes[cur].children.emplace(sid, static_cast<uint32_t>(nodes.size()));
        if (ins) nodes.emplace_back();
        cur = it->second;
      }
      float eff = words_[p.wid].logP - p.penQ6 / 64.0f;
      nodes[cur].posts.emplace_back(-eff, p.wid, p.penQ6);
    }
    std::vector<std::vector<uint32_t>> cleanPosts(nodes.size());
    for (size_t i = 0; i < nodes.size(); ++i) {
      auto &ps = nodes[i].posts;
      std::sort(ps.begin(), ps.end());
      std::vector<uint32_t> seenW;
      for (const auto &[_, wid, pen] : ps) {
        if (std::ranges::find(seenW, wid) != seenW.end()) continue;
        seenW.push_back(wid);
        cleanPosts[i].push_back((wid & 0xFFFFFu) | (static_cast<uint32_t>(pen & 0xFFFu) << 20));
      }
    }
    std::map<uint32_t, uint32_t> oldToNew;
    std::vector<uint32_t> kept;
    for (uint32_t i = 0; i < nodes.size(); ++i) {
      if (i == 0 || !nodes[i].children.empty() || cleanPosts[i].size() != 1) {
        oldToNew[i] = static_cast<uint32_t>(kept.size());
        kept.push_back(i);
      }
    }
    std::vector<uint32_t> allPosts;
    std::map<uint32_t, uint32_t> leafPostIdx;
    for (uint32_t i = 0; i < nodes.size(); ++i) {
      if (!oldToNew.count(i)) {
        leafPostIdx[i] = static_cast<uint32_t>(allPosts.size());
        allPosts.push_back(cleanPosts[i][0]);
      }
    }
    std::vector<TrieNode> tnodes;
    std::vector<uint32_t> edgeTgt;
    std::vector<uint16_t> edgeSyl;
    for (uint32_t oldId : kept) {
      TrieNode tn{};
      tn.childStart = static_cast<uint32_t>(edgeTgt.size());
      for (const auto &[sid, childOld] : nodes[oldId].children) {
        edgeSyl.push_back(sid);
        edgeTgt.push_back(oldToNew.count(childOld) ? oldToNew[childOld] : (kTrieLeafBit | leafPostIdx[childOld]));
      }
      tn.childCount = static_cast<uint16_t>(nodes[oldId].children.size());
      tn.postStart = static_cast<uint32_t>(allPosts.size());
      allPosts.insert(allPosts.end(), cleanPosts[oldId].begin(), cleanPosts[oldId].end());
      tn.postCount = static_cast<uint16_t>(cleanPosts[oldId].size());
      tnodes.push_back(tn);
    }
    std::vector<uint8_t> trieSec;
    TrieSectionHeader thdr{static_cast<uint32_t>(tnodes.size()), static_cast<uint32_t>(edgeTgt.size()), {0, 0}};
    appendRaw(trieSec, &thdr, sizeof(thdr));
    appendRaw(trieSec, tnodes.data(), tnodes.size() * sizeof(TrieNode));
    appendRaw(trieSec, edgeTgt.data(), edgeTgt.size() * sizeof(uint32_t));
    appendRaw(trieSec, edgeSyl.data(), edgeSyl.size() * sizeof(uint16_t));

    std::vector<uint8_t> postSec;
    appendRaw(postSec, allPosts.data(), allPosts.size() * sizeof(uint32_t));

    // 6. ABBR
    std::vector<AbbrEntry> aentries;
    std::vector<uint32_t> awids;
    for (auto &[key, vec] : abbrs_) {
      std::sort(vec.begin(), vec.end(), [](const auto &a, const auto &b) { return a.first > b.first; });
      AbbrEntry ae{key, static_cast<uint32_t>(awids.size()), static_cast<uint32_t>(vec.size())};
      for (const auto &[_, wid] : vec) awids.push_back(wid);
      aentries.push_back(ae);
    }
    std::vector<uint8_t> abbrSec;
    AbbrSectionHeader ahdr{static_cast<uint32_t>(aentries.size()), static_cast<uint32_t>(awids.size()), {0, 0}};
    appendRaw(abbrSec, &ahdr, sizeof(ahdr));
    appendRaw(abbrSec, aentries.data(), aentries.size() * sizeof(AbbrEntry));
    appendRaw(abbrSec, awids.data(), awids.size() * sizeof(uint32_t));

    // 7. BIGR
    std::vector<uint8_t> bigrSec;
    uint32_t bigrCnt = 0;
    if (!bigrams_.empty()) {
      std::vector<uint32_t> boffs{0};
      std::vector<uint32_t> bents;
      for (uint32_t pw = 0; pw < words_.size(); ++pw) {
        if (auto it = bigrams_.find(pw); it != bigrams_.end()) {
          auto row = it->second;
          std::sort(row.begin(), row.end());
          for (const auto &[nw, q6] : row) bents.push_back((nw & 0xFFFFFu) | (static_cast<uint32_t>(q6 & 0xFFFu) << 20));
        }
        boffs.push_back(static_cast<uint32_t>(bents.size()));
      }
      bigrCnt = static_cast<uint32_t>(bents.size());
      BigrSectionHeader bhdr{static_cast<uint32_t>(words_.size()), bigrCnt, {0, 0}};
      appendRaw(bigrSec, &bhdr, sizeof(bhdr));
      appendRaw(bigrSec, boffs.data(), boffs.size() * sizeof(uint32_t));
      appendRaw(bigrSec, bents.data(), bents.size() * sizeof(uint32_t));
    } else {
      BigrSectionHeader bhdr{0, 0, {0, 0}};
      appendRaw(bigrSec, &bhdr, sizeof(bhdr));
    }

    // 8. CONV
    std::sort(s2tChars_.begin(), s2tChars_.end());
    std::sort(t2sChars_.begin(), t2sChars_.end());
    std::sort(s2tPhrases_.begin(), s2tPhrases_.end());
    std::sort(t2sPhrases_.begin(), t2sPhrases_.end());
    std::string cpool;
    std::vector<ConvPhrase> s2tP, t2sP;
    uint32_t s2tMax = 0, t2sMax = 0;
    for (const auto &[k, v] : s2tPhrases_) {
      s2tMax = std::max<uint32_t>(s2tMax, static_cast<uint32_t>(k.size()));
      uint32_t ko = static_cast<uint32_t>(cpool.size());
      cpool += k;
      uint32_t vo = static_cast<uint32_t>(cpool.size());
      cpool += v;
      s2tP.push_back({ko, vo, static_cast<uint16_t>(k.size()), static_cast<uint16_t>(v.size())});
    }
    for (const auto &[k, v] : t2sPhrases_) {
      t2sMax = std::max<uint32_t>(t2sMax, static_cast<uint32_t>(k.size()));
      uint32_t ko = static_cast<uint32_t>(cpool.size());
      cpool += k;
      uint32_t vo = static_cast<uint32_t>(cpool.size());
      cpool += v;
      t2sP.push_back({ko, vo, static_cast<uint16_t>(k.size()), static_cast<uint16_t>(v.size())});
    }
    std::vector<uint8_t> convSec;
    ConvSectionHeader cvhdr{static_cast<uint32_t>(s2tChars_.size()),
                            static_cast<uint32_t>(s2tP.size()),
                            static_cast<uint32_t>(t2sChars_.size()),
                            static_cast<uint32_t>(t2sP.size()),
                            s2tMax,
                            t2sMax,
                            static_cast<uint32_t>(cpool.size()),
                            0};
    appendRaw(convSec, &cvhdr, sizeof(cvhdr));
    for (const auto &[s, d] : s2tChars_) {
      ConvChar c{static_cast<uint32_t>(s), static_cast<uint32_t>(d)};
      appendRaw(convSec, &c, sizeof(c));
    }
    for (const auto &[s, d] : t2sChars_) {
      ConvChar c{static_cast<uint32_t>(s), static_cast<uint32_t>(d)};
      appendRaw(convSec, &c, sizeof(c));
    }
    appendRaw(convSec, s2tP.data(), s2tP.size() * sizeof(ConvPhrase));
    appendRaw(convSec, t2sP.data(), t2sP.size() * sizeof(ConvPhrase));
    appendRaw(convSec, cpool.data(), cpool.size());

    // 9. EMOJ
    std::sort(emojis_.begin(), emojis_.end());
    std::string epool;
    std::vector<EmojEntry> eents;
    for (const auto &[k, v] : emojis_) {
      uint32_t ko = static_cast<uint32_t>(epool.size());
      epool += k;
      uint32_t vo = static_cast<uint32_t>(epool.size());
      epool += v;
      eents.push_back({ko, vo, static_cast<uint16_t>(k.size()), static_cast<uint16_t>(v.size())});
    }
    std::vector<uint8_t> emojSec;
    EmojSectionHeader ehdr{static_cast<uint32_t>(eents.size()), static_cast<uint32_t>(epool.size()), {0, 0}};
    appendRaw(emojSec, &ehdr, sizeof(ehdr));
    appendRaw(emojSec, eents.data(), eents.size() * sizeof(EmojEntry));
    appendRaw(emojSec, epool.data(), epool.size());

    // 10. LATN
    std::sort(latins_.begin(), latins_.end(), [](const LatnItem &a, const LatnItem &b) {
      if (a.key != b.key) return a.key < b.key;
      return a.scoreQ8 > b.scoreQ8;
    });
    std::string lpool;
    std::vector<LatnEntry> lents;
    for (const auto &li : latins_) {
      uint32_t ko = static_cast<uint32_t>(lpool.size());
      lpool += li.key;
      uint32_t vo = static_cast<uint32_t>(lpool.size());
      lpool += li.val;
      lents.push_back(
          {ko, vo, static_cast<uint16_t>(li.key.size()), static_cast<uint16_t>(li.val.size()), li.scoreQ8, li.kind, 0});
    }
    std::vector<uint8_t> latnSec;
    LatnSectionHeader lhdr{static_cast<uint32_t>(lents.size()), static_cast<uint32_t>(lpool.size()), {0, 0}};
    appendRaw(latnSec, &lhdr, sizeof(lhdr));
    appendRaw(latnSec, lents.data(), lents.size() * sizeof(LatnEntry));
    appendRaw(latnSec, lpool.data(), lpool.size());

    struct SecItem {
      const char *tag;
      std::vector<uint8_t> *buf;
      uint32_t count;
    };
    std::vector<SecItem> secs = {
        {"SYLB", &sylb, static_cast<uint32_t>(syls_.size() + 1)},
        {"CHAR", &charSec, static_cast<uint32_t>(charCps.size())},
        {"WORD", &wordSec, static_cast<uint32_t>(wmetas.size())},
        {"TRIE", &trieSec, static_cast<uint32_t>(tnodes.size())},
        {"POST", &postSec, static_cast<uint32_t>(allPosts.size())},
        {"ABBR", &abbrSec, static_cast<uint32_t>(aentries.size())},
        {"BIGR", &bigrSec, bigrCnt},
        {"CONV", &convSec, static_cast<uint32_t>(s2tChars_.size() + s2tP.size() + t2sChars_.size() + t2sP.size())},
        {"EMOJ", &emojSec, static_cast<uint32_t>(eents.size())},
        {"LATN", &latnSec, static_cast<uint32_t>(lents.size())},
    };

    const size_t bodyStart = ((sizeof(ZhDictHeader) + secs.size() * sizeof(SectionDesc) + 7) / 8) * 8;
    std::vector<uint8_t> dirBuf, payload;
    uint32_t curOff = static_cast<uint32_t>(bodyStart);
    for (const auto &s : secs) {
      SectionDesc d{};
      std::memcpy(d.tag, s.tag, 4);
      d.offset = curOff;
      d.size = static_cast<uint32_t>(s.buf->size());
      d.count = s.count;
      appendRaw(dirBuf, &d, sizeof(d));
      payload.insert(payload.end(), s.buf->begin(), s.buf->end());
      align8(payload);
      curOff = static_cast<uint32_t>(bodyStart + payload.size());
    }
    while (sizeof(ZhDictHeader) + dirBuf.size() < bodyStart) dirBuf.push_back(0);
    std::vector<uint8_t> after = dirBuf;
    after.insert(after.end(), payload.begin(), payload.end());
    ZhDictHeader hdr{};
    std::memcpy(hdr.magic, "SBZH", 4);
    hdr.version = 1;
    hdr.flags = 0;
    hdr.fileSize = static_cast<uint32_t>(sizeof(ZhDictHeader) + after.size());
    hdr.crc32 = crc32(after.data(), after.size());
    hdr.sectionCount = static_cast<uint32_t>(secs.size());

    std::vector<uint8_t> out;
    appendRaw(out, &hdr, sizeof(hdr));
    out.insert(out.end(), after.begin(), after.end());
    return out;
  }

 private:
  struct WordItem {
    std::string text;
    float logP;
  };
  struct PostingItem {
    std::vector<uint16_t> syls;
    uint32_t wid;
    uint16_t penQ6;
  };
  struct LatnItem {
    std::string key, val;
    int16_t scoreQ8;
    uint8_t kind;
  };

  uint32_t ensureWord(const std::string &utf8, float logP) {
    auto it = wordToId_.find(utf8);
    if (it != wordToId_.end()) {
      words_[it->second].logP = std::max(words_[it->second].logP, logP);
      return it->second;
    }
    uint32_t wid = static_cast<uint32_t>(words_.size());
    wordToId_[utf8] = wid;
    words_.push_back({utf8, logP});
    return wid;
  }

  std::vector<std::string> syls_;
  std::map<std::string, uint16_t> sylToId_;
  std::map<char32_t, std::vector<uint16_t>> charReadings_;
  std::vector<WordItem> words_;
  std::map<std::string, uint32_t> wordToId_;
  std::vector<PostingItem> postings_;
  std::map<uint32_t, std::vector<std::pair<float, uint32_t>>> abbrs_;
  std::map<uint32_t, std::vector<std::pair<uint32_t, uint16_t>>> bigrams_;
  std::vector<std::pair<char32_t, char32_t>> s2tChars_, t2sChars_;
  std::vector<std::pair<std::string, std::string>> s2tPhrases_, t2sPhrases_;
  std::vector<std::pair<std::string, std::string>> emojis_;
  std::vector<LatnItem> latins_;
};

std::vector<uint8_t> makeStandardTestDict() {
  MiniDictBuilder b;
  // Single characters (including multiple homophones for paging tests)
  b.addChar("你", {"ni"}, -3.0f);
  b.addChar("尼", {"ni"}, -6.0f);
  b.addChar("拟", {"ni"}, -6.5f);
  b.addChar("泥", {"ni"}, -7.0f);
  b.addChar("逆", {"ni"}, -7.2f);
  b.addChar("匿", {"ni"}, -7.5f);
  b.addChar("腻", {"ni"}, -7.8f);
  b.addChar("溺", {"ni"}, -8.0f);
  b.addChar("好", {"hao"}, -3.2f);
  b.addChar("号", {"hao"}, -5.5f);
  b.addChar("我", {"wo"}, -2.5f);
  b.addChar("是", {"shi"}, -2.6f);
  b.addChar("的", {"de", "di"}, -1.8f);
  b.addChar("没", {"mei"}, -3.5f);
  b.addChar("们", {"men"}, -3.4f);
  b.addChar("中", {"zhong"}, -3.6f);
  b.addChar("国", {"guo"}, -3.7f);
  b.addChar("人", {"ren"}, -3.1f);
  b.addChar("知", {"zhi"}, -4.0f);
  b.addChar("道", {"dao"}, -4.1f);
  b.addChar("然", {"ran"}, -4.5f);
  b.addChar("后", {"hou"}, -4.2f);
  b.addChar("西", {"xi"}, -4.3f);
  b.addChar("安", {"an"}, -4.4f);
  b.addChar("先", {"xian"}, -4.0f);
  b.addChar("城", {"cheng"}, -4.6f);
  b.addChar("市", {"shi"}, -4.5f);
  b.addChar("想", {"xiang"}, -3.9f);
  b.addChar("健", {"jian"}, -5.0f);
  b.addChar("身", {"shen"}, -4.8f);
  b.addChar("个", {"ge"}, -3.0f);
  b.addChar("间", {"jian"}, -4.6f);
  b.addChar("隔", {"ge"}, -5.5f);
  b.addChar("神", {"shen"}, -5.0f);
  b.addChar("江", {"jiang"}, -4.2f);
  b.addChar("越", {"yue"}, -4.5f);
  b.addChar("来", {"lai"}, -3.5f);
  b.addChar("小", {"xiao"}, -3.8f);
  b.addChar("绿", {"lv"}, -5.0f);
  b.addChar("女", {"nv"}, -4.5f);
  b.addChar("略", {"lve"}, -5.5f);
  b.addChar("虐", {"nve"}, -6.0f);
  b.addChar("居", {"ju"}, -5.2f);
  b.addChar("鱼", {"yu"}, -5.0f);
  b.addChar("在", {"zai"}, -3.0f);
  b.addChar("早", {"zao"}, -4.5f);
  b.addChar("找", {"zhao"}, -4.2f);
  b.addChar("才", {"cai"}, -4.2f);
  b.addChar("柴", {"chai"}, -5.0f);
  b.addChar("四", {"si"}, -4.3f);
  b.addChar("南", {"nan"}, -4.4f);
  b.addChar("蓝", {"lan"}, -4.8f);
  b.addChar("发", {"fa"}, -4.1f);
  b.addChar("花", {"hua"}, -4.6f);
  b.addChar("胡", {"hu"}, -5.0f);
  b.addChar("福", {"fu"}, -4.7f);
  b.addChar("热", {"re"}, -4.7f);
  b.addChar("乐", {"le", "yue"}, -4.5f);
  b.addChar("看", {"kan"}, -3.6f);
  b.addChar("干", {"gan"}, -4.3f);
  b.addChar("半", {"ban"}, -4.5f);
  b.addChar("帮", {"bang"}, -4.4f);
  b.addChar("分", {"fen"}, -4.1f);
  b.addChar("风", {"feng"}, -4.5f);
  b.addChar("今", {"jin"}, -4.2f);
  b.addChar("京", {"jing"}, -4.6f);
  b.addChar("见", {"jian"}, -4.0f);
  b.addChar("关", {"guan"}, -4.3f);
  b.addChar("光", {"guang"}, -4.5f);
  b.addChar("天", {"tian"}, -3.8f);
  b.addChar("气", {"qi"}, -4.4f);
  b.addChar("真", {"zhen"}, -4.2f);
  b.addChar("哈", {"ha"}, -5.0f);
  b.addChar("软", {"ruan"}, -5.2f);
  b.addChar("件", {"jian"}, -4.8f);
  b.addChar("皇", {"huang"}, -5.5f);
  b.addChar("一", {"yi"}, -2.7f);
  b.addChar("有", {"you"}, -2.8f);
  b.addChar("猫", {"mao"}, -5.0f);
  b.addChar("狗", {"gou"}, -5.1f);
  b.addChar("就", {"jiu"}, -3.1f);
  b.addChar("要", {"yao"}, -3.2f);

  // Multi-char words
  uint32_t wNihao = b.addWord("你好", {"ni", "hao"}, -3.5f);
  uint32_t wWoshi = b.addWord("我是", {"wo", "shi"}, -3.6f);
  uint32_t wZhongguo = b.addWord("中国", {"zhong", "guo"}, -3.8f);
  uint32_t wZhongguoren = b.addWord("中国人", {"zhong", "guo", "ren"}, -4.0f);
  b.addWord("知道", {"zhi", "dao"}, -3.7f);
  b.addWord("然后", {"ran", "hou"}, -3.9f);
  b.addWord("西安", {"xi", "an"}, -4.2f);
  b.addWord("城市", {"cheng", "shi"}, -4.1f);
  b.addWord("健身", {"jian", "shen"}, -4.3f);
  b.addWord("间隔", {"jian", "ge"}, -5.2f);
  b.addWord("越来越", {"yue", "lai", "yue"}, -4.1f);
  b.addWord("越来越小", {"yue", "lai", "yue", "xiao"}, -4.2f);
  b.addWord("我们", {"wo", "men"}, -3.4f);
  b.addWord("我没", {"wo", "mei"}, -5.5f);
  b.addWord("今天", {"jin", "tian"}, -3.8f);
  b.addWord("天气", {"tian", "qi"}, -4.2f);
  b.addWord("真好", {"zhen", "hao"}, -4.6f);
  b.addWord("哈哈", {"ha", "ha"}, -4.5f);
  b.addWord("软件", {"ruan", "jian"}, -4.4f);
  b.addWord("皇后", {"huang", "hou"}, -5.0f);
  b.addWord("后来", {"hou", "lai"}, -4.3f);
  b.addWord("猫狗", {"mao", "gou"}, -6.0f);
  b.addWord("就要", {"jiu", "yao"}, -4.5f);

  // Bigrams
  b.addBigram(wWoshi, wZhongguoren, -1.2f);
  b.addBigram(wNihao, wZhongguo, -2.0f);

  // OpenCC s2t & t2s
  b.addS2TChar("国", "國");
  b.addS2TChar("后", "後");
  b.addS2TChar("来", "來");
  b.addS2TChar("软", "軟");
  b.addS2TPhrase("软件", "軟體");
  b.addS2TPhrase("皇后", "皇后");  // phrase exception: 皇后 stays 皇后 while 后来 -> 後來!
  b.addT2SChar("國", "国");
  b.addT2SChar("後", "后");
  b.addT2SChar("來", "来");
  b.addT2SChar("軟", "软");
  b.addT2SPhrase("軟體", "软件");

  // Emoji
  b.addEmoji("哈哈", "😂\x1f🤣");
  b.addEmoji("你好", "👋");

  // Latin / CN-EN / Pinned
  b.addLatin("wifi", "WiFi", -2.0f, 1);
  b.addLatin("agu", "A股", -2.0f, 1);
  b.addLatin("hello", "hello", -3.0f, 0);
  b.addLatin("ig", "一个", -0.5f, 2);
  b.addLatin("umu", "有没有", -0.5f, 2);
  b.addLatin("d", "的", -0.5f, 2);

  return b.build();
}

struct TempDir {
  fs::path path;
  explicit TempDir(const std::string &tag) {
    path = fs::temp_directory_path() / ("sebtype-pinyin-test-" + tag + "-" + std::to_string(std::rand()));
    fs::remove_all(path);
    fs::create_directories(path);
  }
  ~TempDir() {
    std::error_code ec;
    fs::remove_all(path, ec);
  }
  std::string str() const { return path.string(); }
};

std::string writeDictFile(const fs::path &dir, const std::vector<uint8_t> &bytes, size_t prefixPad = 0) {
  const fs::path p = dir / "zh.dict";
  std::ofstream out(p, std::ios::binary);
  if (prefixPad > 0) {
    std::vector<uint8_t> pad(prefixPad, 0xAB);
    out.write(reinterpret_cast<const char *>(pad.data()), static_cast<std::streamsize>(pad.size()));
  }
  out.write(reinterpret_cast<const char *>(bytes.data()), static_cast<std::streamsize>(bytes.size()));
  return p.string();
}

void typeStr(Engine &e, std::string_view s) {
  for (char c : s) e.key({static_cast<uint32_t>(static_cast<unsigned char>(c)), 0, false});
}

}  // namespace

// --- 1. Settings tests ---

TEST(PinyinSettingsTest, FuzzyAndPageSizeRoundTrip) {
  // Default serialization must stay identical to existing behavior.
  EXPECT_EQ(Settings{}.serialize(), "[Languages]\nOrder=en,zh,ja\n");

  const std::string ini =
      "[Languages]\nOrder=en,zh\n"
      "[Chinese]\nTraditional=true\nFuzzy=z_zh,l_n,an_ang,ian_iang\n"
      "[Candidates]\nPinyinRow=0\nPageSize=9\n";
  const Settings s = Settings::parse(ini);
  EXPECT_EQ(s.traditional, true);
  EXPECT_EQ(s.fuzzyPinyin, fuzzy::Z_ZH | fuzzy::L_N | fuzzy::AN_ANG | fuzzy::IAN_IANG);
  EXPECT_FALSE(s.pinyinRow);
  EXPECT_EQ(s.pageSize, 9);
  EXPECT_EQ(s.serialize(), ini);

  // Case-insensitive Android enum style names also parse cleanly
  const Settings s2 = Settings::parse("[Chinese]\nFuzzy=Z_ZH, UAN_UANG\n[Candidates]\nPageSize=999\n");
  EXPECT_EQ(s2.fuzzyPinyin, fuzzy::Z_ZH | fuzzy::UAN_UANG);
  EXPECT_EQ(s2.pageSize, 6);  // out-of-range PageSize keeps default 6
}

// --- 2. PinyinDict binary format, mmap offset/length, checksum, OpenCC ---

TEST(PinyinDictTest, ChecksumOffsetMmapAndLookup) {
  const auto bytes = makeStandardTestDict();
  TempDir tmp("dict");

  // Direct mmap with non-zero offset (simulating Android APK uncompressed asset)
  const size_t pad = 12345;
  const std::string path = writeDictFile(tmp.path, bytes, pad);
  PinyinDict dict;
  ASSERT_TRUE(dict.openFile(path, static_cast<int64_t>(pad), static_cast<int64_t>(bytes.size())));
  EXPECT_TRUE(dict.valid());
  EXPECT_TRUE(dict.verifyChecksum());

  // Alias normalization & prefix ranges
  EXPECT_NE(dict.findSyllable("lv"), 0);
  EXPECT_EQ(dict.findSyllable("lue"), dict.findSyllable("lve"));
  EXPECT_EQ(dict.findSyllable("nue"), dict.findSyllable("nve"));
  EXPECT_EQ(dict.findSyllable("jv"), dict.findSyllable("ju"));
  EXPECT_EQ(dict.findSyllable("yv"), dict.findSyllable("yu"));
  EXPECT_EQ(dict.findSyllable("lü"), dict.findSyllable("lv"));

  const auto [lo, hi] = dict.syllablePrefixRange("zh");
  EXPECT_LE(lo, hi);
  for (uint16_t id = lo; id <= hi; ++id) {
    EXPECT_TRUE(dict.syllableText(id).starts_with("zh"));
  }

  // OpenCC s2t & t2s phrase + char conversion
  EXPECT_EQ(dict.toTraditional("中国软件"), "中國軟體");
  EXPECT_EQ(dict.toTraditional("皇后后来"), "皇后後來");
  EXPECT_EQ(dict.toSimplified("中國軟體"), "中国软件");
  EXPECT_EQ(dict.toSimplified("後來"), "后来");

  // Char readings
  const auto deReadings = dict.charReadings(utf8Codepoints("的")[0]);
  ASSERT_EQ(deReadings.size(), 2u);
  EXPECT_EQ(deReadings[0], "de");
  EXPECT_EQ(deReadings[1], "di");

  // Corrupt byte fails checksum; truncated buffer fails open
  auto bad = bytes;
  bad.back() ^= 0xFF;
  PinyinDict badDict;
  ASSERT_TRUE(badDict.openBuffer(bad));
  EXPECT_FALSE(badDict.verifyChecksum());

  PinyinDict trunc;
  EXPECT_FALSE(trunc.openBuffer(std::vector<uint8_t>(bytes.begin(), bytes.begin() + 16)));
  EXPECT_FALSE(trunc.valid());
}

// --- 3. Core Pinyin Decoder, Fuzzy, Slips, 个-split, Coverage ---

TEST(PinyinDecoderTest, FullPinyinAbbrPartialApostropheGeSplitAndLongCoverage) {
  TempDir tmp("decode");
  const std::string dictPath = writeDictFile(tmp.path, makeStandardTestDict());
  auto engine = makePinyin({dictPath, 0, 0, tmp.str(), true});
  ASSERT_TRUE(engine->available());

  // Basic full pinyin
  auto cands = engine->tryTyping("nihao", 8, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "你好");

  // Abbreviation (zd -> 知道, chsh -> 城市 with digraphs)
  cands = engine->tryTyping("zd", 8, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "知道");

  cands = engine->tryTyping("chsh", 8, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "城市");

  // Partial last syllable (ranh -> 然后)
  cands = engine->tryTyping("ranh", 8, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "然后");

  // Apostrophe hard boundary (xi'an -> 西安, not 先)
  cands = engine->tryTyping("xi'an", 8, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "西安");

  // Bigram sentence decoding
  cands = engine->tryTyping("woshizhongguoren", 8, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "我是中国人");

  // Verb-object 个-split (#484: jiangeshen -> 健个身)
  cands = engine->tryTyping("jiangeshen", 8, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "健个身");

  // Pinned shortcuts & CN-EN
  cands = engine->tryTyping("ig", 8, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "一个");

  cands = engine->tryTyping("umu", 8, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "有没有");

  cands = engine->tryTyping("wifi", 8, Field::Text);
  EXPECT_TRUE(std::ranges::any_of(cands, [](const Candidate &c) { return c.text == "WiFi"; }));

  // Guaranteed full-span coverage on long 20-syllable sentence (#563)
  const std::string long20 =
      "woshizhongguorennihaowoshizhongguorennihaowoshizhongguorennihao";
  cands = engine->tryTyping(long20, 6, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(utf8Codepoints(cands[0].text).size(), 21u);

  // Unparseable garbage still produces full-span passthrough without crashing or dropping input
  cands = engine->tryTyping("vvv", 4, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "vvv");
}

TEST(PinyinDecoderTest, AllTwelveSymmetricFuzzyPairs) {
  TempDir tmp("fuzzy");
  const std::string dictPath = writeDictFile(tmp.path, makeStandardTestDict());
  auto engine = makePinyin({dictPath, 0, 0, tmp.str(), false});
  ASSERT_TRUE(engine->available());

  struct Case {
    uint16_t bit;
    const char *typed;
    const char *want;
  };
  const std::vector<Case> cases = {
      {fuzzy::Z_ZH, "zao", "找"},      {fuzzy::Z_ZH, "zhao", "早"},
      {fuzzy::C_CH, "cai", "柴"},      {fuzzy::C_CH, "chai", "才"},
      {fuzzy::S_SH, "si", "是"},       {fuzzy::S_SH, "shi", "四"},
      {fuzzy::L_N, "lan", "南"},       {fuzzy::L_N, "nan", "蓝"},
      {fuzzy::F_H, "fu", "胡"},        {fuzzy::F_H, "hu", "福"},
      {fuzzy::R_L, "re", "乐"},        {fuzzy::R_L, "le", "热"},
      {fuzzy::K_G, "kan", "干"},       {fuzzy::K_G, "gan", "看"},
      {fuzzy::AN_ANG, "ban", "帮"},    {fuzzy::AN_ANG, "bang", "半"},
      {fuzzy::EN_ENG, "fen", "风"},    {fuzzy::EN_ENG, "feng", "分"},
      {fuzzy::IN_ING, "jin", "京"},    {fuzzy::IN_ING, "jing", "今"},
      {fuzzy::IAN_IANG, "jian", "江"}, {fuzzy::IAN_IANG, "jiang", "见"},
      {fuzzy::UAN_UANG, "guan", "光"}, {fuzzy::UAN_UANG, "guang", "关"},
  };

  // Helper: returns true if `want` appears as a full-span candidate (selecting it finishes composition).
  auto hasFullCandidate = [&](const char *typed, const char *want) {
    engine->clear();
    typeStr(*engine, typed);
    const auto list = engine->candidates(20);
    for (int i = 0; i < static_cast<int>(list.size()); ++i) {
      if (list[i].text == want) {
        engine->selectAt(i);
        const bool finished = !engine->composing();
        engine->clear();
        engine->takeCommit();
        return finished;
      }
    }
    engine->clear();
    return false;
  };

  for (const auto &tc : cases) {
    // Off -> target character should NOT appear as a full-span match
    Settings off;
    off.fuzzyPinyin = 0;
    engine->applySettings(off, true);
    EXPECT_FALSE(hasFullCandidate(tc.typed, tc.want))
        << "unexpected fuzzy match when off for " << tc.typed << " -> " << tc.want;

    // On -> target character appears immediately with zero redeploy!
    Settings on;
    on.fuzzyPinyin = tc.bit;
    engine->applySettings(on, true);
    EXPECT_TRUE(hasFullCandidate(tc.typed, tc.want))
        << "missing fuzzy match when on for " << tc.typed << " -> " << tc.want;
  }

  // Verify AN_ANG does NOT leak into -ian/-iang when IAN_IANG is off
  Settings onlyAnAng;
  onlyAnAng.fuzzyPinyin = fuzzy::AN_ANG;
  engine->applySettings(onlyAnAng, true);
  EXPECT_FALSE(hasFullCandidate("jian", "江"));
}

TEST(PinyinDecoderTest, Pass2TypoSlipsAndCorrections) {
  TempDir tmp("typo");
  const std::string dictPath = writeDictFile(tmp.path, makeStandardTestDict());
  auto engine = makePinyin({dictPath, 0, 0, tmp.str(), true});
  ASSERT_TRUE(engine->available());
  EXPECT_TRUE(engine->corrects());

  // Transposition slip: xiagn -> 想
  auto cands = engine->tryTyping("xiagn", 8, Field::Text);
  EXPECT_TRUE(std::ranges::any_of(cands, [](const Candidate &c) { return c.text == "想"; }));

  // Neighbouring key substitution: nihap (p next to o) -> 你好
  cands = engine->tryTyping("nihap", 8, Field::Text);
  EXPECT_TRUE(std::ranges::any_of(cands, [](const Candidate &c) { return c.text == "你好"; }));

  // Doubling slip: nihaao -> 你好
  cands = engine->tryTyping("nihaao", 8, Field::Text);
  EXPECT_TRUE(std::ranges::any_of(cands, [](const Candidate &c) { return c.text == "你好"; }));

  // Valid-pinyin omission slip via corrections() (#478: yuelaiyuxiao -> 越来越小)
  auto corr = engine->corrections("yuelaiyuxiao", 5);
  ASSERT_FALSE(corr.empty());
  EXPECT_EQ(corr[0].text, "越来越小");
}

TEST(PinyinDecoderTest, TransposedPinyinPass2FullWordsAlignedPrefixesAndLearning) {
  MiniDictBuilder b;
  b.addChar("黄", {"huang"}, -3.5f);
  b.addChar("皇", {"huang"}, -4.0f);
  b.addChar("晃", {"huang"}, -4.5f);
  b.addChar("慌", {"huang"}, -4.7f);
  b.addChar("荒", {"huang"}, -4.9f);
  b.addChar("煌", {"huang"}, -5.1f);
  b.addChar("幌", {"huang"}, -5.3f);
  b.addChar("谎", {"huang"}, -5.5f);
  b.addChar("话", {"hua"}, -3.2f);
  b.addChar("花", {"hua"}, -3.4f);
  b.addChar("华", {"hua"}, -3.6f);
  b.addChar("化", {"hua"}, -3.7f);
  b.addChar("画", {"hua"}, -3.8f);
  b.addChar("划", {"hua"}, -4.0f);
  b.addChar("滑", {"hua"}, -4.2f);
  b.addChar("桦", {"hua"}, -4.5f);
  b.addChar("哈", {"ha"}, -3.6f);
  b.addChar("蛤", {"ha"}, -4.8f);
  b.addChar("门", {"men"}, -3.8f);
  b.addChar("们", {"men"}, -3.5f);
  b.addChar("焖", {"men"}, -5.5f);
  b.addChar("个", {"ge"}, -3.0f);
  b.addChar("能", {"neng"}, -3.5f);
  b.addWord("功能", {"gong", "neng"}, -4.0f);
  b.addWord("黄门", {"huang", "men"}, -5.0f);
  b.addWord("黄焖", {"huang", "men"}, -5.4f);
  b.addWord("皇门", {"huang", "men"}, -5.8f);
  b.addWord("晃门", {"huang", "men"}, -6.1f);
  b.addWord("慌门", {"huang", "men"}, -6.4f);

  TempDir tmp("transposed");
  const std::string dictPath = writeDictFile(tmp.path, b.build());
  auto engine = makePinyin({dictPath, 0, 0, tmp.str(), false});
  ASSERT_TRUE(engine->available());

  // 1. Clean and both transposed spellings (ng->gn, ua->au) recover all >4 full-span huang-men words
  //    AND surface aligned huang single-char prefixes (黄, 皇, ...) ahead of unaligned Pass 1 hua/ha scraps.
  for (const auto &[typed, wantPre] :
       std::vector<std::pair<std::string, std::string>>{
           {"huangmen", "huang men"}, {"huagnmen", "huagn men"}, {"haungmen", "haung men"}}) {
    engine->clear();
    typeStr(*engine, typed);
    EXPECT_EQ(engine->preedit().text(), wantPre) << typed;
    const auto cands = engine->candidates(24);
    auto idxOf = [&](std::string_view txt) -> int {
      for (size_t i = 0; i < cands.size(); ++i)
        if (cands[i].text == txt) return static_cast<int>(i);
      return -1;
    };
    EXPECT_EQ(idxOf("黄门"), 0) << typed;
    EXPECT_EQ(idxOf("黄焖"), 1) << typed;
    EXPECT_GE(idxOf("慌门"), 0) << typed;  // 5th full-span dict word (past Pass 2's 4-best Viterbi cap)
    EXPECT_LT(idxOf("慌门"), 6) << typed;

    const int huangIdx = idxOf("黄");
    const int huang2Idx = idxOf("皇");
    ASSERT_GE(huangIdx, 0) << typed;
    ASSERT_GE(huang2Idx, 0) << typed;
    EXPECT_TRUE(cands[huangIdx].partial) << typed;
    EXPECT_LT(huangIdx, 8) << typed;
    // Unaligned Pass 1 hua/ha scraps must never jump ahead of aligned Pass 2 huang single characters.
    for (const char *scrap : {"话", "花", "画", "哈"}) {
      const int scrapIdx = idxOf(scrap);
      if (scrapIdx >= 0) EXPECT_LT(huangIdx, scrapIdx) << typed << " scrap=" << scrap;
    }
  }

  // 2. Single-syllable transposition ("huagn" / "haung") surfaces >4 huang characters without Pass 1 junk cutting in.
  for (const std::string &single : {"huagn", "haung"}) {
    const auto cands = engine->tryTyping(single, 8, Field::Text);
    ASSERT_GE(cands.size(), 6u) << single;
    EXPECT_EQ(cands[0].text, "黄") << single;
    EXPECT_EQ(cands[4].text, "荒") << single;
    EXPECT_EQ(cands[5].text, "煌") << single;
  }

  // 3. Partial-picking aligned Pass 2 prefix "黄" on "huagnmen" leaves "men", commits "黄焖", and learns it
  //    under canonical "huang men" so subsequent huangmen/huagnmen/haungmen rank "黄焖" first.
  engine->clear();
  typeStr(*engine, "huagnmen");
  const auto cands = engine->candidates(12);
  int huangIdx = -1;
  for (size_t i = 0; i < cands.size(); ++i) {
    if (cands[i].text == "黄") {
      huangIdx = static_cast<int>(i);
      break;
    }
  }
  ASSERT_GE(huangIdx, 0);
  engine->selectAt(huangIdx);
  EXPECT_TRUE(engine->composing());
  EXPECT_EQ(engine->preedit().text(), "黄men");
  const auto rem = engine->candidates(10);
  int menIdx = -1;
  for (size_t i = 0; i < rem.size(); ++i) {
    if (rem[i].text == "焖") {
      menIdx = static_cast<int>(i);
      break;
    }
  }
  ASSERT_GE(menIdx, 0);
  engine->selectAt(menIdx);
  EXPECT_FALSE(engine->composing());
  EXPECT_EQ(engine->takeCommit(), "黄焖");

  for (const std::string &typed : {"huangmen", "huagnmen", "haungmen"}) {
    const auto learned = engine->tryTyping(typed, 6, Field::Text);
    ASSERT_FALSE(learned.empty()) << typed;
    EXPECT_EQ(learned[0].text, "黄焖") << typed;
  }
}

// --- 4. Engine interaction: partial picks, paging, modes, punctuation, date/time ---

TEST(PinyinEngineTest, PartialPicksPreeditBackspaceAndPaging) {
  TempDir tmp("interact");
  const std::string dictPath = writeDictFile(tmp.path, makeStandardTestDict());
  auto engine = makePinyin({dictPath, 0, 0, tmp.str(), false});
  ASSERT_TRUE(engine->available());

  // Type "nihao", find partial prefix candidate "你", pick it
  typeStr(*engine, "nihao");
  EXPECT_TRUE(engine->composing());
  EXPECT_EQ(engine->input(), "nihao");
  EXPECT_EQ(engine->unfinished(), "nihao");
  const auto p0 = engine->preedit();
  ASSERT_EQ(p0.segments.size(), 1u);
  EXPECT_TRUE(p0.segments[0].highlight);
  EXPECT_EQ(p0.cursor, 0);

  auto list = engine->candidates(20);
  int niIdx = -1;
  for (int i = 0; i < static_cast<int>(list.size()); ++i) {
    if (list[i].text == "你") {
      niIdx = i;
      break;
    }
  }
  ASSERT_GE(niIdx, 0);
  engine->selectAt(niIdx);
  EXPECT_TRUE(engine->composing());
  EXPECT_TRUE(engine->takeCommit().empty());

  const auto p1 = engine->preedit();
  ASSERT_EQ(p1.segments.size(), 2u);
  EXPECT_EQ(p1.segments[0].text, "你");
  EXPECT_FALSE(p1.segments[0].highlight);
  EXPECT_EQ(p1.segments[1].text, "hao");
  EXPECT_TRUE(p1.segments[1].highlight);
  EXPECT_EQ(engine->unfinished(), "你hao");

  // Backspace reverts partial pick before deleting letters!
  engine->key({kBackSpace, 0, false});
  EXPECT_EQ(engine->input(), "nihao");
  EXPECT_EQ(engine->preedit().segments.size(), 1u);

  // Re-pick partial "你", then press Space to finish "好" -> commits "你好"
  engine->selectAt(niIdx);
  engine->key({' ', 0, false});
  EXPECT_FALSE(engine->composing());
  EXPECT_EQ(engine->takeCommit(), "你好");

  // Paging on "ni" (8 characters, pageSize = 3)
  Settings s;
  s.pageSize = 3;
  engine->applySettings(s, true);
  typeStr(*engine, "ni");
  auto page1 = engine->page();
  EXPECT_EQ(page1.items.size(), 3u);
  EXPECT_FALSE(page1.hasPrev);
  EXPECT_TRUE(page1.hasNext);
  EXPECT_EQ(page1.cursor, 0);

  engine->key({'=', 0, false});  // page down
  auto page2 = engine->page();
  EXPECT_TRUE(page2.hasPrev);
  EXPECT_EQ(engine->highlighted(), 3);
  engine->key({'-', 0, false});  // page up
  EXPECT_EQ(engine->highlighted(), 0);

  // [ and ] select first / last character of highlighted multi-char word
  engine->clear();
  typeStr(*engine, "nihao");
  engine->key({'[', 0, false});
  EXPECT_EQ(engine->takeCommit(), "你");
  EXPECT_FALSE(engine->composing());

  typeStr(*engine, "nihao");
  engine->key({']', 0, false});
  EXPECT_EQ(engine->takeCommit(), "好");
  EXPECT_FALSE(engine->composing());

  // KP_1 selects first candidate, Return commits raw input, Escape cancels
  typeStr(*engine, "nihao");
  engine->key({kKP_1, 0, false});
  EXPECT_EQ(engine->takeCommit(), "你好");

  typeStr(*engine, "nihao");
  engine->key({kReturn, 0, false});
  EXPECT_EQ(engine->takeCommit(), "nihao");

  typeStr(*engine, "nihao");
  engine->key({kEscape, 0, false});
  EXPECT_FALSE(engine->composing());
  EXPECT_TRUE(engine->takeCommit().empty());
}

TEST(PinyinEngineTest, ModesTraditionalEmojiPunctuationAndDateTime) {
  TempDir tmp("modes");
  const std::string dictPath = writeDictFile(tmp.path, makeStandardTestDict());
  auto engine = makePinyin({dictPath, 0, 0, tmp.str(), false});
  ASSERT_TRUE(engine->available());

  // Shift_L switches, Shift_R does not; Latin commits raw input
  EXPECT_TRUE(engine->shiftTapSwitches(kShift_L));
  EXPECT_FALSE(engine->shiftTapSwitches(kShift_R));
  typeStr(*engine, "nihao");
  engine->setLatin(true);
  EXPECT_TRUE(engine->latin());
  EXPECT_EQ(engine->takeCommit(), "nihao");
  EXPECT_FALSE(engine->key({'a', 0, false}));  // Latin passes keys straight through
  // Deterministic Caps Lock sync: turning Caps Lock ON while in Shift-English (abc) keeps Latin on,
  // and turning OFF restores Shift-English (abc). Turning Caps Lock ON/OFF from Chinese returns to Chinese.
  engine->key({kCaps_Lock, 0, false});
  EXPECT_TRUE(engine->latin());
  engine->key({kCaps_Lock, mod::Lock, false});
  EXPECT_TRUE(engine->latin());
  engine->setLatin(false);
  engine->key({kCaps_Lock, 0, false});
  EXPECT_TRUE(engine->latin());
  engine->key({kCaps_Lock, mod::Lock, false});
  EXPECT_FALSE(engine->latin());
  // Turning Caps Lock OFF when already in Chinese must not invert into Latin.
  engine->key({kCaps_Lock, mod::Lock, false});
  EXPECT_FALSE(engine->latin());
  // Typing with mod::Lock set passes letters and punctuation straight through (committing active composition).
  typeStr(*engine, "ni");
  EXPECT_FALSE(engine->key({'A', mod::Lock, false}));
  EXPECT_EQ(engine->takeCommit(), "ni");
  EXPECT_FALSE(engine->key({',', mod::Lock, false}));
  EXPECT_TRUE(engine->takeCommit().empty());
  // Ctrl/Alt + Caps Lock chords do not toggle Latin.
  engine->key({kCaps_Lock, mod::Ctrl, false});
  engine->key({kCaps_Lock, mod::Alt, false});
  EXPECT_FALSE(engine->latin());

  // Password & Plain fields pass through without composing
  engine->setField(Field::Password);
  EXPECT_FALSE(engine->key({'a', 0, false}));
  engine->setField(Field::Plain);
  EXPECT_FALSE(engine->key({'a', 0, false}));
  engine->setField(Field::Text);

  // 简 ⇄ 繁 toggle
  engine->setAlternate(true);
  EXPECT_TRUE(engine->alternate());
  auto cands = engine->tryTyping("ruanjian", 4, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "軟體");
  engine->setAlternate(false);

  // Emoji on vs off
  Settings s;
  s.emoji = true;
  engine->applySettings(s, true);
  cands = engine->tryTyping("haha", 6, Field::Text);
  EXPECT_TRUE(std::ranges::any_of(cands, [](const Candidate &c) { return c.text == "😂"; }));
  s.emoji = false;
  engine->applySettings(s, true);
  cands = engine->tryTyping("haha", 6, Field::Text);
  EXPECT_TRUE(std::ranges::none_of(cands, [](const Candidate &c) { return c.text == "😂"; }));

  // Chinese punctuation + auto-commit on punct + paired quotes + digit separators
  typeStr(*engine, "nihao");
  EXPECT_TRUE(engine->key({',', 0, false}));
  EXPECT_EQ(engine->takeCommit(), "你好，");

  EXPECT_TRUE(engine->key({'"', 0, false}));
  EXPECT_TRUE(engine->key({'"', 0, false}));
  EXPECT_EQ(engine->takeCommit(), "“”");

  // Digit separator: 1.5 keeps ASCII '.', double-tapping '.' produces '。'
  EXPECT_FALSE(engine->key({'1', 0, false}));
  EXPECT_TRUE(engine->key({'.', 0, false}));
  EXPECT_EQ(engine->takeCommit(), ".");
  EXPECT_TRUE(engine->key({'.', 0, false}));
  EXPECT_EQ(engine->takeCommit(), "。");

  // Raw setContext() (called internally by Chinese::syncBaseContext during changed()) must NOT clear
  // digit-separator state; explicit resetDigitSeparator() (called on external non-digit updates) clears it.
  EXPECT_FALSE(engine->key({'1', 0, false}));
  engine->setContext("你", "", false);
  EXPECT_TRUE(engine->key({'.', 0, false}));
  EXPECT_EQ(engine->takeCommit(), ".");
  EXPECT_FALSE(engine->key({'1', 0, false}));
  engine->resetDigitSeparator();
  EXPECT_TRUE(engine->key({'.', 0, false}));
  EXPECT_EQ(engine->takeCommit(), "。");

  // All 7 date/time triggers matching android/test/chinese-lm/score.py
  const std::vector<std::pair<const char *, const char *>> clockChecks = {
      {"rq", R"(\d{4}-\d\d-\d\d)"},
      {"sj", R"(\d\d:\d\d)"},
      {"xq", R"((?:星期|礼拜|周).+)"},
      {"dt", R"(\d{4}-\d\d-\d\d \d\d:\d\d:\d\d)"},
      {"ts", R"(\d{10})"},
      {"rqzh", R"(.+年.+月.+日)"},
      {"rqen", R"([A-Z][a-z]+ \d{1,2}(?:st|nd|rd|th), \d{4})"},
  };
  for (const auto &[trigger, pat] : clockChecks) {
    auto list = engine->tryTyping(trigger, 8, Field::Text);
    const std::regex re(pat);
    EXPECT_TRUE(std::ranges::any_of(list, [&](const Candidate &c) { return std::regex_match(c.text, re); }))
        << "date/time trigger failed: " << trigger;
  }

  // Deterministic clock freeze for harness reproducibility (UTC 1735689600 = 2025-01-01T00:00:00Z, Wednesday)
  struct EnvGuard {
    std::string prev;
    bool had = false;
    explicit EnvGuard(const char *val) {
      if (const char *old = std::getenv("SEBTYPE_PINYIN_FIXED_TIME")) {
        had = true;
        prev = old;
      }
#ifdef _WIN32
      _putenv_s("SEBTYPE_PINYIN_FIXED_TIME", val);
#else
      setenv("SEBTYPE_PINYIN_FIXED_TIME", val, 1);
#endif
    }
    ~EnvGuard() {
#ifdef _WIN32
      _putenv_s("SEBTYPE_PINYIN_FIXED_TIME", had ? prev.c_str() : "");
#else
      if (had) setenv("SEBTYPE_PINYIN_FIXED_TIME", prev.c_str(), 1);
      else unsetenv("SEBTYPE_PINYIN_FIXED_TIME");
#endif
    }
  } guard("1735689600");

  const std::vector<std::pair<const char *, const char *>> fixedChecks = {
      {"rq", "2025-01-01"},
      {"sj", "00:00"},
      {"xq", "星期三"},
      {"dt", "2025-01-01 00:00:00"},
      {"ts", "1735689600"},
      {"rqzh", "二〇二五年一月一日"},
      {"rqen", "January 1st, 2025"},
  };
  for (const auto &[trigger, expected] : fixedChecks) {
    auto list = engine->tryTyping(trigger, 8, Field::Text);
    EXPECT_TRUE(std::ranges::any_of(list, [&](const Candidate &c) { return c.text == expected; }))
        << "fixed-clock trigger failed: " << trigger << " expected " << expected;
  }
}

// --- 5. UserStore: learning, abbrev resolution (#510/#518), incognito, Ctrl+Delete, forget, CRDT sync ---

TEST(PinyinStoreTest, LearnAbbrevIncognitoDeleteForgetAndCrdtSync) {
  TempDir tmp("store");
  const std::string dictPath = writeDictFile(tmp.path, makeStandardTestDict());
  const fs::path userDir = tmp.path / "user";
  fs::create_directories(userDir);

  // Pre-populate My words & imported user words
  {
    std::ofstream my(userDir / "zh_my_words.tsv");
    my << "# My words\nsebword\tqqzz\t5000\n";
    std::ofstream uw(userDir / "zh_user_words.tsv");
    uw << "你好国\tni hao guo\t200\n";
  }

  auto engine = makePinyin({dictPath, 0, 0, userDir.string(), false});
  ASSERT_TRUE(engine->available());

  // My words custom code pins at rank 0 with learned=true
  auto cands = engine->tryTyping("qqzz", 5, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "sebword");
  EXPECT_TRUE(cands[0].learned);

  // Abbreviation learning (#510/#518): learn("w m", "我没") resolves to canonical "wo mei"
  // and pins "我没" at rank 0 over "我们" when typing BOTH "wm" and "womei"!
  engine->learn("w m", "我没");
  cands = engine->tryTyping("wm", 5, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "我没");
  EXPECT_TRUE(cands[0].learned);

  cands = engine->tryTyping("womei", 5, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "我没");
  EXPECT_TRUE(cands[0].learned);

  // Incognito (learning=false): reads learned words without writing new ones (#374)
  Settings s;
  engine->applySettings(s, false);
  cands = engine->tryTyping("wm", 5, Field::Text);
  EXPECT_EQ(cands[0].text, "我没");
  engine->learn("ni hao", "你号");
  cands = engine->tryTyping("nihao", 5, Field::Text);
  EXPECT_EQ(cands[0].text, "你好");  // "你号" was NOT learned in incognito!

  // Re-enable learning, test Ctrl+Delete tombstoning
  engine->applySettings(s, true);
  typeStr(*engine, "wm");
  auto beforeDel = engine->candidates(5);
  ASSERT_EQ(beforeDel[0].text, "我没");
  ASSERT_TRUE(beforeDel[0].learned);
  EXPECT_TRUE(engine->key({kDelete, mod::Ctrl, false}));
  auto afterDel = engine->candidates(5);
  ASSERT_FALSE(afterDel.empty());
  EXPECT_EQ(afterDel[0].text, "我们");  // tombstoned!
  engine->clear();

  // Save & verify reload keeps tombstone
  engine->save();
  engine->reload();
  cands = engine->tryTyping("wm", 5, Field::Text);
  EXPECT_EQ(cands[0].text, "我们");

  // Re-learn "猫狗就要" for typo code "mao gou ji ya" (#518), then test forget() preserves My words
  engine->learn("mao gou ji ya", "猫狗就要");
  cands = engine->tryTyping("maogoujiya", 5, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "猫狗就要");
  EXPECT_TRUE(cands[0].learned);

  engine->forget();
  EXPECT_TRUE(engine->forgetError().empty());
  cands = engine->tryTyping("maogoujiya", 5, Field::Text);
  EXPECT_TRUE(cands.empty() || !cands[0].learned);
  // My words MUST survive forget()!
  cands = engine->tryTyping("qqzz", 5, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "sebword");
  EXPECT_TRUE(cands[0].learned);
}

TEST(PinyinStoreTest, CrdtSyncMergeAndForgetWatermark) {
  TempDir tmp("sync");
  const auto bytes = makeStandardTestDict();
  PinyinDict dict;
  ASSERT_TRUE(dict.openBuffer(bytes));

  const fs::path userDir = tmp.path / "user";
  const fs::path devA = userDir / "sync" / "device-a";
  const fs::path devB = userDir / "sync" / "device-b";
  const fs::path devFuture = userDir / "sync" / "device-future";
  fs::create_directories(devA);
  fs::create_directories(devB);
  fs::create_directories(devFuture);

  int64_t fakeNow = 1765000000;
  // Device A learned "我没" (commits=2, t=1764990000)
  {
    std::ofstream f(devA / "zh_learned.txt");
    f << "# SebType zh_learned 1\n"
      << "wo mei\t我没\t2\t1764990000\t0\n";
  }
  // Another device has a future bogus timestamp (ignored by validity filter)
  {
    std::ofstream f(devFuture / "zh_learned.txt");
    f << "# SebType zh_learned 1\n"
      << "ni hao\t未来\t5\t1999999999\t0\n";
  }
  // Device B has a legacy Rime userdb snapshot learning "我没" (c=3) and a deleted entry (c=-1)
  {
    std::ofstream f(devB / "rime_ice.userdb.txt");
    f << "# Rime user dictionary\n"
      << "wo mei \t我没\tc=3 d=0.5 t=1764995000\n"
      << "ni hao \t已删\tc=-1 d=0.1 t=1764995000\n";
  }

  UserStore store;
  store.init(userDir.string(), &dict, [&] { return fakeNow; });

  // Commits summed across Device A (2) + Device B (3) = 5; lastTime = max = 1764995000
  auto matches = store.lookupExact("wo mei");
  ASSERT_EQ(matches.size(), 1u);
  EXPECT_EQ(matches[0].text, "我没");
  EXPECT_EQ(matches[0].commits, 5);
  EXPECT_EQ(matches[0].lastTime, 1764995000);

  // Bogus future timestamp & deleted Rime entry excluded
  EXPECT_TRUE(store.lookupExact("ni hao").empty());

  // Forget records per-device watermarks so reloading same sync files does NOT resurrect "我没"
  store.forget();
  EXPECT_TRUE(store.lookupExact("wo mei").empty());
  store.reload();
  EXPECT_TRUE(store.lookupExact("wo mei").empty());

  // A newer pick from Device A (after watermark) IS accepted after reload!
  {
    std::ofstream f(devA / "zh_learned.txt");
    f << "# SebType zh_learned 1\n"
      << "wo mei\t我没\t1\t1765000100\t0\n";
  }
  fakeNow = 1765000200;
  store.reload();
  matches = store.lookupExact("wo mei");
  ASSERT_EQ(matches.size(), 1u);
  EXPECT_EQ(matches[0].text, "我没");
  EXPECT_EQ(matches[0].commits, 1);
}

TEST(PinyinRegressionTest, MalformedDictOverflowAndBadSylLenRejected) {
  auto bytes = makeStandardTestDict();
  // Corrupt BIGR wordCount to 0xFFFFFFFF (32-bit +1 overflow test)
  ZhDictHeader hdr{};
  std::memcpy(&hdr, bytes.data(), sizeof(hdr));
  for (uint32_t i = 0; i < hdr.sectionCount; ++i) {
    SectionDesc d{};
    std::memcpy(&d, bytes.data() + sizeof(ZhDictHeader) + i * sizeof(SectionDesc), sizeof(d));
    if (std::memcmp(d.tag, "BIGR", 4) == 0) {
      BigrSectionHeader bh{};
      std::memcpy(&bh, bytes.data() + d.offset, sizeof(bh));
      bh.wordCount = 0xFFFFFFFFu;
      std::memcpy(bytes.data() + d.offset, &bh, sizeof(bh));
      break;
    }
  }
  PinyinDict badBigr;
  EXPECT_FALSE(badBigr.openBuffer(bytes));
  EXPECT_FALSE(badBigr.valid());

  // Corrupt a SylEntry::len to 99 (past 8-byte text buffer)
  auto badSylBytes = makeStandardTestDict();
  for (uint32_t i = 0; i < hdr.sectionCount; ++i) {
    SectionDesc d{};
    std::memcpy(&d, badSylBytes.data() + sizeof(ZhDictHeader) + i * sizeof(SectionDesc), sizeof(d));
    if (std::memcmp(d.tag, "SYLB", 4) == 0) {
      SylEntry se{};
      std::memcpy(&se, badSylBytes.data() + d.offset + sizeof(SylEntry), sizeof(se));
      se.len = 99;
      std::memcpy(badSylBytes.data() + d.offset + sizeof(SylEntry), &se, sizeof(se));
      break;
    }
  }
  PinyinDict badSyl;
  EXPECT_FALSE(badSyl.openBuffer(badSylBytes));
  EXPECT_FALSE(badSyl.valid());
}

TEST(PinyinRegressionTest, FuzzyOnlySpellingsExactPriorityMultiSylPagingAndLongInputs) {
  MiniDictBuilder b;
  b.addChar("听", {"ting"}, -3.5f);
  b.addChar("话", {"hua"}, -3.6f);
  b.addChar("你", {"ni"}, -3.0f);
  b.addChar("好", {"hao"}, -3.2f);
  b.addChar("利", {"li"}, -3.0f);
  b.addChar("我", {"wo"}, -2.5f);
  b.addChar("是", {"shi"}, -2.6f);
  b.addChar("中", {"zhong"}, -3.0f);
  b.addChar("国", {"guo"}, -3.1f);
  b.addChar("人", {"ren"}, -2.9f);
  b.addChar("啊", {"a"}, -3.5f);
  b.addChar("哈", {"ha"}, -4.0f);
  b.addWord("听话", {"ting", "hua"}, -3.8f);
  b.addWord("你好", {"ni", "hao"}, -4.0f);
  b.addWord("利好", {"li", "hao"}, -3.5f);  // Higher unigram than 你好, must still lose to exact "nihao"!
  b.addWord("哈哈", {"ha", "ha"}, -4.0f);
  b.addEmoji("哈哈", "😂\x1f🤣");

  // 10 homophones for 2-syllable "ni ha" to verify multi-syllable deep paging (> 6)
  const char *homophones[] = {"你哈", "利哈", "听哈", "话哈", "好哈", "我哈", "是哈", "中哈", "国哈", "人哈"};
  for (int i = 0; i < 10; ++i) {
    b.addWord(homophones[i], {"ni", "ha"}, -5.0f - static_cast<float>(i) * 0.1f, false);
  }

  TempDir tmp("regress");
  const std::string dictPath = writeDictFile(tmp.path, b.build(), 4096);  // 8-byte aligned offset
  auto engine = makePinyin({dictPath, 4096, static_cast<int64_t>(b.build().size()), tmp.str(), false});
  ASSERT_TRUE(engine->available());

  // 1. Fuzzy-only spelling ("tinhua" -> 听话 when IN_ING is on, even though "tin" is not a canonical syllable)
  Settings s;
  s.fuzzyPinyin = fuzzy::IN_ING | fuzzy::L_N;
  engine->applySettings(s, true);
  auto cands = engine->tryTyping("tinhua", 8, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "听话");

  // 2. Exact match beats higher-unigram fuzzy match ("nihao" -> 你好 before 利好 even with L_N on!)
  cands = engine->tryTyping("nihao", 8, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "你好");

  // 3. Multi-syllable deep paging returns all 10 homophones (not capped at 6)
  cands = engine->tryTyping("niha", 20, Field::Text);
  int foundHomophones = 0;
  for (const char *h : homophones) {
    if (std::ranges::any_of(cands, [&](const Candidate &c) { return c.text == h; })) ++foundHomophones;
  }
  EXPECT_EQ(foundHomophones, 10);

  // 4. Long learned phrase (7 syllables) is recalled at rank 0
  engine->learn("wo shi zhong guo ren ni hao", "我是中国人你好");
  cands = engine->tryTyping("woshizhongguorennihao", 5, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "我是中国人你好");
  EXPECT_TRUE(cands[0].learned);

  // 5. Very long composition (260 repetitions) still returns guaranteed full-span candidate
  std::string longStr(260, 'v');
  cands = engine->tryTyping(longStr, 4, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text.size(), 260u);

  // 6. Disabling emoji mid-composition invalidates cached emoji candidates immediately
  s.emoji = true;
  engine->applySettings(s, true);
  typeStr(*engine, "haha");
  auto withEmoji = engine->candidates(6);
  EXPECT_TRUE(std::ranges::any_of(withEmoji, [](const Candidate &c) { return c.text == "😂"; }));
  s.emoji = false;
  engine->applySettings(s, true);
  auto withoutEmoji = engine->candidates(6);
  EXPECT_TRUE(std::ranges::none_of(withoutEmoji, [](const Candidate &c) { return c.text == "😂"; }));

  // 7. Left arrow moves visible preedit cursor
  engine->clear();
  typeStr(*engine, "nihao");
  EXPECT_EQ(engine->preedit().cursor, 0);
  engine->key({kLeft, 0, false});
  EXPECT_GT(engine->preedit().cursor, 0);
}

TEST(PinyinRegressionTest, ClockStepBackwardsLateDeviceForgetAndHugeCommits) {
  TempDir tmp("store-regress");
  PinyinDict dict;
  ASSERT_TRUE(dict.openBuffer(makeStandardTestDict()));
  const fs::path userDir = tmp.path / "user";
  fs::create_directories(userDir);

  // Imported user word with unspaced code ("nihao") and apostrophe code ("xi'an")
  {
    std::ofstream uw(userDir / "zh_user_words.tsv");
    uw << "西安\txi'an\t500\n你好\tnihao\t500\n";
  }

  int64_t fakeNow = 1765000000;
  UserStore store;
  store.init(userDir.string(), &dict, [&] { return fakeNow; });
  EXPECT_FALSE(store.lookupExact("xi an").empty());
  EXPECT_FALSE(store.lookupExact("ni hao").empty());

  // Learn -> save -> clock steps backwards 10s -> removeLearned -> reload MUST stay deleted!
  store.learn("wo mei", "我没", true);
  store.save();
  fakeNow -= 10;
  EXPECT_TRUE(store.removeLearned("wo mei", "我没"));
  store.reload();
  EXPECT_TRUE(store.lookupExact("wo mei").empty());

  // Huge commit count (4294967295) saturates cleanly without wrapping negative
  const auto huge = UserStore::parseLearnedTsv("# SebType zh_learned 1\nwo mei\t我没\t4294967295\t1765000000\t0\n");
  ASSERT_EQ(huge.size(), 1u);
  EXPECT_GT(huge[0].commits, 0);

  // Forget covers a brand-new sync device that arrives AFTER forget with pre-forget timestamp,
  // AND a pick made in the very same second as forget is immediately visible!
  fakeNow = 1765001000;
  store.forget();
  store.learn("ni hao", "你号", true);  // same second as forget!
  EXPECT_FALSE(store.lookupExact("ni hao").empty());

  const fs::path lateDev = userDir / "sync" / "brand-new-device";
  fs::create_directories(lateDev);
  {
    std::ofstream f(lateDev / "zh_learned.txt");
    f << "# SebType zh_learned 1\nwo mei\t我没\t3\t1765000500\t0\n";  // before forget time 1765001000!
  }
  store.reload();
  EXPECT_TRUE(store.lookupExact("wo mei").empty());  // suppressed by forgotten_.here!
}

TEST(PinyinStoreTest, ConsecutiveForgetsPreserveExternalFutureWatermarks) {
  TempDir tmp("store-forget-wm");
  const fs::path userDir = tmp.path / "user";
  fs::create_directories(userDir);
  int64_t fakeNow = 1765001000;

  UserStore store;
  store.init(userDir.string(), nullptr, [&] { return fakeNow; });

  // First forget writes zh_learned.forgotten with here = 1765001000.
  store.forget();
  EXPECT_TRUE(store.forgetError().empty());

  // Simulate Configurator externally recording a future-timestamp remote device watermark
  // (e.g. phone clock +3600s ahead) into zh_learned.forgotten while the server stays running.
  const int64_t futurePhoneTs = fakeNow + 3600;
  {
    std::ofstream f(userDir / "zh_learned.forgotten", std::ios::binary | std::ios::trunc);
    f << fakeNow << "\nphone-future\t" << futurePhoneTs << "\n";
  }

  // A second forget() before any reload() MUST merge disk watermarks instead of overwriting them.
  fakeNow += 10;
  store.forget();
  EXPECT_TRUE(store.forgetError().empty());

  std::ifstream in(userDir / "zh_learned.forgotten", std::ios::binary);
  std::stringstream ss;
  ss << in.rdbuf();
  const auto persisted = UserStore::parseForgotten(ss.str());
  EXPECT_EQ(persisted.here, fakeNow);
  ASSERT_TRUE(persisted.devices.count("phone-future") == 1u);
  EXPECT_EQ(persisted.devices.at("phone-future"), futurePhoneTs);

  // A synced snapshot from phone-future at futurePhoneTs (still ahead of fakeNow) stays suppressed!
  const fs::path devDir = userDir / "sync" / "phone-future";
  fs::create_directories(devDir);
  {
    std::ofstream f(devDir / "zh_learned.txt", std::ios::binary);
    f << "# SebType zh_learned 1\nwo mei\t我没\t3\t" << futurePhoneTs << "\t0\n";
  }
  store.reload();
  EXPECT_TRUE(store.lookupExact("wo mei").empty());
}

TEST(PinyinRegressionTest, Round2PartialCommitPunctAbbrPagingAndMyWordPriority) {
  MiniDictBuilder b;
  b.addChar("你", {"ni"}, -3.0f);
  b.addChar("尼", {"ni"}, -5.0f);
  b.addChar("好", {"hao"}, -3.2f);
  b.addChar("号", {"hao"}, -5.0f);
  b.addChar("哈", {"ha"}, -4.5f);
  b.addChar("海", {"hai"}, -4.5f);
  b.addChar("汉", {"han"}, -4.5f);
  b.addChar("航", {"hang"}, -4.5f);
  b.addChar("和", {"he"}, -4.5f);
  b.addChar("很", {"hen"}, -4.5f);
  b.addChar("红", {"hong"}, -4.5f);
  b.addChar("后", {"hou"}, -4.5f);
  b.addChar("湖", {"hu"}, -4.5f);
  b.addChar("花", {"hua"}, -4.5f);
  // 10 distinct 2-char words matching abbreviation "nh" to verify abbreviation paging > 6
  const std::vector<std::pair<const char *, std::vector<std::string>>> nhWords = {
      {"你好", {"ni", "hao"}},  {"尼号", {"ni", "hao"}},  {"你哈", {"ni", "ha"}},   {"你海", {"ni", "hai"}},
      {"你汉", {"ni", "han"}},  {"你航", {"ni", "hang"}}, {"你和", {"ni", "he"}},   {"你很", {"ni", "hen"}},
      {"你红", {"ni", "hong"}}, {"你后", {"ni", "hou"}},
  };
  for (size_t i = 0; i < nhWords.size(); ++i) {
    b.addWord(nhWords[i].first, nhWords[i].second, -3.5f - static_cast<float>(i) * 0.1f, true);
  }

  TempDir tmp("r2");
  const fs::path userDir = tmp.path / "user";
  fs::create_directories(userDir);
  {
    std::ofstream my(userDir / "zh_my_words.tsv");
    my << "尼\tni\t5000\n"
       << "你号\tnihao\t1\n"
       << "你好\tnihao\t100\n"
       << "lowword\tqqzz\t1\n"
       << "highword\tqqzz\t100\n";
  }
  const auto bytes = b.build();
  const std::string dictPath = writeDictFile(tmp.path, bytes);
  auto engine = makePinyin({dictPath, 0, 0, userDir.string(), false});
  ASSERT_TRUE(engine->available());

  // 0. Higher-weight My words beat lower-weight My words for both pinyin and custom codes
  auto myPinyin = engine->tryTyping("nihao", 5, Field::Text);
  ASSERT_GE(myPinyin.size(), 2u);
  EXPECT_EQ(myPinyin[0].text, "你好");
  EXPECT_EQ(myPinyin[1].text, "你号");

  auto myCustom = engine->tryTyping("qqzz", 5, Field::Text);
  ASSERT_GE(myCustom.size(), 2u);
  EXPECT_EQ(myCustom[0].text, "highword");
  EXPECT_EQ(myCustom[1].text, "lowword");

  // 1. My word ("尼") must outrank learned word ("你") on same code "ni"
  engine->learn("ni", "你");
  auto cands = engine->tryTyping("ni", 5, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "尼");
  EXPECT_TRUE(cands[0].learned);

  // 2. Abbreviation paging returns all 10 "nh" words (not capped at 6)
  cands = engine->tryTyping("nh", 20, Field::Text);
  int nhFound = 0;
  for (const auto &[w, _] : nhWords) {
    if (std::ranges::any_of(cands, [&](const Candidate &c) { return c.text == w; })) ++nhFound;
  }
  EXPECT_EQ(nhFound, 10);

  // 3. Highlighting partial prefix "你" on "nihao" then pressing ',' commits full text BEFORE '，'
  typeStr(*engine, "nihao");
  auto list = engine->candidates(20);
  int niIdx = -1;
  for (int i = 0; i < static_cast<int>(list.size()); ++i) {
    if (list[i].text == "你") {
      niIdx = i;
      break;
    }
  }
  ASSERT_GE(niIdx, 0);
  engine->highlightAt(niIdx);
  EXPECT_TRUE(engine->key({',', 0, false}));
  EXPECT_FALSE(engine->composing());
  EXPECT_EQ(engine->takeCommit(), "你好，");

  // 4. Partial pick "你" then ']' preserves locked prefix -> commits "你好"
  typeStr(*engine, "nihao");
  engine->selectAt(niIdx);
  EXPECT_TRUE(engine->key({']', 0, false}));
  EXPECT_FALSE(engine->composing());
  EXPECT_EQ(engine->takeCommit(), "你好");

  // 5. Partial pick "你" then Enter preserves locked prefix -> commits "你hao"
  typeStr(*engine, "nihao");
  engine->selectAt(niIdx);
  EXPECT_TRUE(engine->key({kReturn, 0, false}));
  EXPECT_FALSE(engine->composing());
  EXPECT_EQ(engine->takeCommit(), "你hao");
}

TEST(PinyinLatticeTest, EmojiHomophoneAndTrailingPartialPenalty) {
  MiniDictBuilder b;
  b.addChar("睡", {"shui"}, -4.5f);
  b.addChar("觉", {"jiao", "jue"}, -4.5f);
  b.addChar("水", {"shui"}, -4.2f);
  b.addChar("饺", {"jiao"}, -5.5f);
  b.addWord("睡觉", {"shui", "jiao"}, -3.8f);
  b.addWord("水饺", {"shui", "jiao"}, -4.5f);
  b.addEmoji("睡觉", "😴\x1f😪\x1f🛏️");

  b.addChar("车", {"che"}, -4.5f);
  b.addChar("站", {"zhan"}, -4.5f);
  b.addChar("长", {"zhang", "chang"}, -4.2f);
  b.addChar("个", {"ge"}, -2.5f);
  b.addWord("车站", {"che", "zhan"}, -3.8f);
  b.addWord("然后", {"ran", "hou"}, -3.9f);
  b.addChar("然", {"ran"}, -4.8f);
  b.addChar("后", {"hou"}, -4.2f);

  PinyinDict dict;
  ASSERT_TRUE(dict.openBuffer(b.build()));
  PinyinLattice lattice;
  lattice.init(&dict, true);

  // 1. Multiple emojis must not push homophone "水饺" out of top-3 (and prefix consistency holds across sizes)
  auto c3 = lattice.decode("shuijiao", nullptr, 3, true);
  auto c6 = lattice.decode("shuijiao", nullptr, 6, true);
  ASSERT_GE(c3.size(), 3u);
  EXPECT_EQ(c3[0].text, "睡觉");
  EXPECT_EQ(c3[1].text, "😴");
  EXPECT_EQ(c3[2].text, "水饺");
  ASSERT_GE(c6.size(), 5u);
  for (size_t i = 0; i < 3; ++i) EXPECT_EQ(c3[i].text, c6[i].text);
  EXPECT_TRUE(std::ranges::any_of(c6, [](const DecodedCandidate &c) { return c.text == "😪"; }));

  // 2. Exact full-pinyin "che zhang" ("车长") beats trailing single-char partial "che zhan + g" ("车站个"),
  //    while genuine multi-char partial-last "ranh" -> "然后" still wins at rank 0.
  auto cz = lattice.decode("chezhang", nullptr, 5, false);
  ASSERT_FALSE(cz.empty());
  EXPECT_EQ(cz[0].text, "车长");

  auto rh = lattice.decode("ranh", nullptr, 5, false);
  ASSERT_FALSE(rh.empty());
  EXPECT_EQ(rh[0].text, "然后");
}

TEST(PinyinLatticeTest, PartialLastMNNoSplitCollapseAndCleanCorrections) {
  MiniDictBuilder b;
  b.addChar("我", {"wo"}, -2.5f);
  b.addChar("们", {"men"}, -3.0f);
  b.addChar("呣", {"m"}, -12.0f);
  b.addChar("学", {"xue"}, -3.8f);
  b.addChar("习", {"xi"}, -4.0f);
  b.addChar("校", {"xiao"}, -4.2f);
  b.addChar("哦", {"o"}, -4.5f);
  b.addChar("胸", {"xiong"}, -5.5f);
  b.addChar("血", {"xue"}, -5.2f);
  b.addChar("天", {"tian"}, -3.4f);
  b.addChar("提", {"ti"}, -5.2f);
  b.addChar("案", {"an"}, -5.5f);
  b.addChar("啊", {"a"}, -4.5f);
  b.addChar("选", {"xuan"}, -4.2f);
  b.addChar("需", {"xu"}, -5.0f);
  b.addChar("今", {"jin"}, -4.0f);
  b.addChar("好", {"hao"}, -2.8f);
  b.addChar("杀", {"sha"}, -5.0f);
  b.addChar("猪", {"zhu"}, -5.2f);
  b.addChar("盘", {"pan"}, -5.0f);
  b.addChar("萨", {"sa"}, -6.5f);
  b.addChar("组", {"zu"}, -6.0f);
  b.addChar("潘", {"pan"}, -6.8f);
  b.addChar("大", {"da"}, -3.2f);
  b.addChar("国", {"guo"}, -3.5f);
  b.addChar("法", {"fa"}, -3.0f);
  b.addChar("补", {"bu"}, -5.0f);
  b.addChar("觉", {"jiao", "jue"}, -4.8f);
  b.addChar("不", {"bu"}, -2.2f);
  b.addChar("叫", {"jiao"}, -4.5f);
  b.addChar("个", {"ge"}, -2.6f);
  b.addChar("微", {"wei"}, -5.2f);
  b.addChar("软", {"ruan"}, -5.4f);
  b.addChar("主", {"zhu"}, -4.2f);
  b.addChar("任", {"ren"}, -4.4f);
  b.addChar("而", {"er"}, -3.5f);
  b.addChar("这", {"zhe"}, -2.5f);
  b.addChar("后", {"hou"}, -3.2f);
  b.addChar("春", {"chun"}, -4.8f);
  b.addChar("节", {"jie"}, -4.6f);
  b.addChar("会", {"hui"}, -3.1f);
  b.addChar("然", {"ran"}, -4.5f);
  b.addChar("西", {"xi"}, -4.3f);
  b.addChar("安", {"an"}, -4.4f);
  b.addChar("人", {"ren"}, -3.0f);
  b.addChar("夏", {"xia"}, -4.8f);
  b.addChar("日", {"ri"}, -4.5f);

  b.addWord("我们", {"wo", "men"}, -3.0f);
  b.addWord("学习", {"xue", "xi"}, -3.8f);
  b.addWord("学校", {"xue", "xiao"}, -4.0f);
  b.addWord("血胸", {"xue", "xiong"}, -9.5f);
  b.addWord("提案", {"ti", "an"}, -6.8f);
  b.addWord("今天", {"jin", "tian"}, -3.5f);
  b.addWord("杀猪盘", {"sha", "zhu", "pan"}, -6.0f);
  b.addWord("大国", {"da", "guo"}, -4.5f);
  b.addWord("法国", {"fa", "guo"}, -3.8f);
  b.addWord("补觉", {"bu", "jiao"}, -6.0f);
  b.addWord("不叫", {"bu", "jiao"}, -4.0f);
  b.addWord("微软", {"wei", "ruan"}, -5.5f);
  b.addWord("主任", {"zhu", "ren"}, -5.0f);
  b.addWord("春节", {"chun", "jie"}, -4.8f);
  b.addWord("不会", {"bu", "hui"}, -3.6f);
  b.addWord("然后", {"ran", "hou"}, -3.9f);
  b.addWord("西安", {"xi", "an"}, -4.5f);
  b.addWord("夏日", {"xia", "ri"}, -5.8f);

  PinyinDict dict;
  ASSERT_TRUE(dict.openBuffer(b.build()));
  PinyinLattice lattice;
  lattice.init(&dict, true);

  // 1. Trailing 1-letter exact syllable 'm' still expands as partial-last inside multi-syllable words (wom -> 我们)
  auto wom = lattice.decode("wom", nullptr, 5, false);
  ASSERT_FALSE(wom.empty());
  EXPECT_EQ(wom[0].text, "我们");

  // 2. Trailing multi-letter span splittable into two exact syllables ("xio" = "xi" + "o") prefers "学习哦" over "血胸",
  //    while common unfinished syllables ("tia"->"天", "xua"->"选", "jintiantia"->"今天天") still win over split reads.
  auto xxo = lattice.decode("xuexio", nullptr, 5, false);
  ASSERT_FALSE(xxo.empty());
  EXPECT_EQ(xxo[0].text, "学习哦");

  auto tia = lattice.decode("tia", nullptr, 5, false);
  ASSERT_FALSE(tia.empty());
  EXPECT_EQ(tia[0].text, "天");

  auto xua = lattice.decode("xua", nullptr, 5, false);
  ASSERT_FALSE(xua.empty());
  EXPECT_EQ(xua[0].text, "选");

  auto jtt = lattice.decode("jintiantia", nullptr, 5, false);
  ASSERT_FALSE(jtt.empty());
  EXPECT_EQ(jtt[0].text, "今天天");

  // 3. 3-letter typos ("hoa"/"hso" -> "好") and multi-edit slips ("sazupan" -> "杀猪盘") recover cleanly,
  //    and every returned correction has hasSlip == true (no exact parses mixed into decodeCorrections output).
  for (const char *typo : {"hoa", "hso"}) {
    auto c3 = lattice.decodeCorrections(typo, 4);
    ASSERT_FALSE(c3.empty()) << typo;
    EXPECT_EQ(c3[0].text, "好") << typo;
    for (const auto &cand : c3) EXPECT_TRUE(cand.hasSlip) << typo << " -> " << cand.text;
  }

  auto corrXuexio = lattice.decodeCorrections("xuexio", 4);
  ASSERT_FALSE(corrXuexio.empty());
  EXPECT_EQ(corrXuexio[0].text, "学校");
  for (const auto &cand : corrXuexio) EXPECT_TRUE(cand.hasSlip) << cand.text;

  auto corrFuzzy = lattice.decodeCorrections("sazupan", 4);
  ASSERT_FALSE(corrFuzzy.empty());
  EXPECT_EQ(corrFuzzy[0].text, "杀猪盘");
  for (const auto &cand : corrFuzzy) EXPECT_TRUE(cand.hasSlip) << cand.text;

  // 4. Clean exact words ("daguo"), single-letter/partial-last prefixes ("b", "chunj", "buh", "ranh"),
  //    and abbreviations ("wr", "wr'", "zhr", "xar") do NOT emit bogus corrections
  for (const char *clean : {"daguo", "b", "chunj", "buh", "ranh", "wr", "wr'", "zhr", "xar"}) {
    EXPECT_TRUE(lattice.decodeCorrections(clean, 4).empty()) << clean;
  }

  // 5. Synthetic 个-split skips non-verb prefix "不" ("不叫" -> not "不个叫"), keeping "补个觉" first
  auto bgj = lattice.decode("bugejiao", nullptr, 5, false);
  ASSERT_FALSE(bgj.empty());
  EXPECT_EQ(bgj[0].text, "补个觉");

  // 6. Out-of-range SEBTYPE_PINYIN_FIXED_TIME falls back cleanly to a valid 4-digit year for date/time triggers
  {
    TempDir tmp("fixed_time_overflow");
    const std::string dictPath = writeDictFile(tmp.path, makeStandardTestDict());
    auto engine = makePinyin({dictPath, 0, 0, tmp.str(), false});
    ASSERT_TRUE(engine->available());
    const char *prev = std::getenv("SEBTYPE_PINYIN_FIXED_TIME");
    std::string prevVal = prev ? prev : "";
#ifdef _WIN32
    _putenv_s("SEBTYPE_PINYIN_FIXED_TIME", "9223372036854775807");
#else
    setenv("SEBTYPE_PINYIN_FIXED_TIME", "9223372036854775807", 1);
#endif
    auto rq = engine->tryTyping("rq", 8, Field::Text);
#ifdef _WIN32
    _putenv_s("SEBTYPE_PINYIN_FIXED_TIME", prevVal.c_str());
#else
    if (prev) setenv("SEBTYPE_PINYIN_FIXED_TIME", prevVal.c_str(), 1);
    else unsetenv("SEBTYPE_PINYIN_FIXED_TIME");
#endif
    const std::regex validDate(R"(\d{4}-\d\d-\d\d)");
    EXPECT_TRUE(std::ranges::any_of(rq, [&](const Candidate &c) { return std::regex_match(c.text, validDate); }));
  }
}

TEST(PinyinLatticeTest, LearnedPrefixNoPoisonSyntheticCapAndSingleCharSurfacing) {
  MiniDictBuilder b;
  // shuixing / shuixi / ng
  b.addChar("睡", {"shui"}, -9.8f);
  b.addChar("醒", {"xing"}, -10.5f);
  b.addChar("水", {"shui"}, -8.3f);
  b.addChar("星", {"xing"}, -9.5f);
  b.addChar("性", {"xing"}, -9.0f);
  b.addChar("洗", {"xi"}, -9.8f);
  b.addChar("那", {"na"}, -6.5f);
  b.addChar("哪", {"na"}, -8.0f);
  b.addChar("个", {"ge"}, -5.5f);
  b.addChar("你", {"ni"}, -5.8f);
  b.addChar("跟", {"gen"}, -8.5f);
  b.addWord("睡醒", {"shui", "xing"}, -12.3f);
  b.addWord("水星", {"shui", "xing"}, -12.6f);
  b.addWord("水性", {"shui", "xing"}, -12.8f);
  b.addWord("水洗", {"shui", "xi"}, -14.3f);
  b.addWord("那个", {"na", "ge"}, -7.0f);
  b.addWord("哪个", {"na", "ge"}, -9.1f);
  b.addWord("你跟", {"ni", "gen"}, -10.0f);

  // shenji / shen / ji
  b.addChar("神", {"shen"}, -8.8f);
  b.addChar("身", {"shen"}, -9.2f);
  b.addChar("深", {"shen"}, -9.4f);
  b.addChar("审", {"shen"}, -10.8f);
  b.addChar("及", {"ji"}, -6.8f);
  b.addChar("即", {"ji"}, -7.9f);
  b.addChar("级", {"ji"}, -9.1f);
  b.addChar("计", {"ji"}, -9.2f);
  b.addChar("迹", {"ji"}, -10.0f);
  b.addChar("技", {"ji"}, -9.5f);
  b.addWord("审计", {"shen", "ji"}, -10.8f);
  b.addWord("神级", {"shen", "ji"}, -12.7f);
  b.addWord("神迹", {"shen", "ji"}, -13.7f);
  b.addWord("神技", {"shen", "ji"}, -16.3f);

  // jintian (few real words + many single chars that used to form cartesian combos)
  b.addChar("今", {"jin"}, -8.3f);
  b.addChar("金", {"jin"}, -8.4f);
  b.addChar("进", {"jin"}, -8.5f);
  b.addChar("近", {"jin"}, -8.6f);
  b.addChar("仅", {"jin"}, -8.7f);
  b.addChar("天", {"tian"}, -7.5f);
  b.addChar("田", {"tian"}, -9.0f);
  b.addWord("今天", {"jin", "tian"}, -8.3f);
  b.addWord("津田", {"jin", "tian"}, -13.7f);

  // shiji (prolific 2-char homophones so single chars must interleave ahead of deepFull tail)
  b.addChar("是", {"shi"}, -4.3f);
  b.addChar("时", {"shi"}, -6.4f);
  b.addChar("事", {"shi"}, -7.9f);
  b.addChar("市", {"shi"}, -8.0f);
  const char *shijiWords[] = {"世纪", "实际", "时机", "事迹", "市级", "史记",
                              "诗集", "试剂", "市集", "史迹", "十几", "史籍"};
  for (int i = 0; i < 12; ++i) {
    b.addWord(shijiWords[i], {"shi", "ji"}, -8.5f - static_cast<float>(i) * 0.4f, false);
  }

  // de & ang (single syllables competing with abbr / partial-last words)
  b.addChar("的", {"de"}, -3.2f);
  b.addChar("得", {"de"}, -6.7f);
  b.addChar("德", {"de"}, -8.1f);
  b.addChar("地", {"di", "de"}, -6.6f);  // secondary reading pen=2.0 -> eff=-8.6
  b.addChar("第", {"di"}, -7.5f);
  b.addChar("二", {"er"}, -7.2f);
  b.addChar("点", {"dian"}, -7.8f);
  b.addChar("儿", {"er"}, -8.2f);
  b.addWord("第二", {"di", "er"}, -8.5f);
  b.addWord("点儿", {"dian", "er"}, -9.2f);

  b.addChar("昂", {"ang"}, -10.8f);
  b.addChar("盎", {"ang"}, -13.2f);
  b.addChar("肮", {"ang"}, -14.5f);
  b.addChar("安", {"an"}, -8.0f);
  b.addChar("国", {"guo"}, -7.5f);
  b.addChar("钢", {"gang"}, -9.5f);
  b.addWord("安国", {"an", "guo"}, -12.0f);
  b.addWord("鞍钢", {"an", "gang"}, -12.5f);

  const auto bytes = b.build();
  PinyinDict dict;
  ASSERT_TRUE(dict.openBuffer(bytes));
  PinyinLattice lattice;
  lattice.init(&dict, false);

  UserStore store;
  store.init("", &dict);
  store.learn("shui xi", "水洗", true);
  store.learn("shen", "身", true);
  store.learn("di er", "第二", true);

  // 1. Exact full-span learned entries still pin at rank 0
  auto sx = lattice.decode("shuixi", &store, 6, false);
  ASSERT_FALSE(sx.empty());
  EXPECT_EQ(sx[0].text, "水洗");
  EXPECT_TRUE(sx[0].learned);

  auto sh = lattice.decode("shen", &store, 6, false);
  ASSERT_FALSE(sh.empty());
  EXPECT_EQ(sh[0].text, "身");
  EXPECT_TRUE(sh[0].learned);

  // 2. Learned prefix "水洗" does NOT poison "shuixing" with "水洗那个"/"shui xi n g" (#759)
  auto shuixing = lattice.decode("shuixing", &store, 12, false);
  ASSERT_GE(shuixing.size(), 3u);
  EXPECT_EQ(shuixing[0].text, "睡醒");
  EXPECT_EQ(shuixing[0].preedit, "shui xing");
  EXPECT_EQ(shuixing[1].text, "水星");
  EXPECT_EQ(shuixing[2].text, "水性");
  // Neither the head words nor the surfaced prefixes contain the poisoned split
  for (size_t i = 0; i < std::min<size_t>(shuixing.size(), 6u); ++i) {
    EXPECT_NE(shuixing[i].text, "水洗那个");
    EXPECT_NE(shuixing[i].text, "水洗哪个");
    EXPECT_NE(shuixing[i].text, "水洗你跟");
    EXPECT_NE(shuixing[i].preedit, "shui xi n g");
  }

  // 3. Learned prefix "身" does NOT poison "shenji" with synthetic "身及"/"身即"/"身级" (#759)
  auto shenji = lattice.decode("shenji", &store, 12, false);
  ASSERT_GE(shenji.size(), 5u);
  EXPECT_EQ(shenji[0].text, "审计");
  EXPECT_EQ(shenji[1].text, "神级");
  EXPECT_EQ(shenji[2].text, "神迹");
  EXPECT_EQ(shenji[3].text, "神技");
  // Learned "身" surfaces immediately as the first single-char prefix right after the real words
  EXPECT_EQ(shenji[4].text, "身");
  EXPECT_LT(shenji[4].rawEnd, 6u);
  for (size_t i = 0; i < std::min<size_t>(shenji.size(), 8u); ++i) {
    EXPECT_NE(shenji[i].text, "身及");
    EXPECT_NE(shenji[i].text, "身即");
    EXPECT_NE(shenji[i].text, "身级");
  }

  // 4. Synthetic multi-arc spam deferred behind single chars on jintian & shiji (#760)
  auto jintian = lattice.decode("jintian", nullptr, 20, false);
  ASSERT_GE(jintian.size(), 6u);
  EXPECT_EQ(jintian[0].text, "今天");
  auto jinPos = std::ranges::find_if(jintian, [](const DecodedCandidate &c) { return c.text == "今"; });
  auto jinEnd = std::ranges::find_if(jintian, [](const DecodedCandidate &c) { return c.text == "仅"; });
  ASSERT_NE(jinPos, jintian.end());
  ASSERT_NE(jinEnd, jintian.end());
  EXPECT_LE(jinPos - jintian.begin(), 3);
  for (const char *synth : {"金天", "进天", "近天"}) {
    auto it = std::ranges::find_if(jintian, [&](const DecodedCandidate &c) { return c.text == synth; });
    EXPECT_TRUE(it == jintian.end() || it > jinEnd) << synth << " cut ahead of single chars";
  }

  auto shiji = lattice.decode("shiji", nullptr, 25, false);
  auto shiPos = std::ranges::find_if(shiji, [](const DecodedCandidate &c) { return c.text == "是"; });
  ASSERT_NE(shiPos, shiji.end());
  EXPECT_EQ(shiPos - shiji.begin(), 12);  // all 12 real 2-char words come before 1-char prefixes
  // Deep paging still preserves all 12 two-char homophones
  int shijiFound = 0;
  for (const char *w : shijiWords) {
    if (std::ranges::any_of(shiji, [&](const DecodedCandidate &c) { return c.text == w; })) ++shijiFound;
  }
  EXPECT_EQ(shijiFound, 12);

  // 5. Common single syllables ("de", "ang"): single chars ahead of abbr/partial-last words,
  //    and learned abbreviation "第二" does not hijack exact single syllable "de" (#759, #760)
  auto de = lattice.decode("de", &store, 12, false);
  auto diChar = std::ranges::find_if(de, [](const DecodedCandidate &c) { return c.text == "地"; });
  auto diEr = std::ranges::find_if(de, [](const DecodedCandidate &c) { return c.text == "第二"; });
  ASSERT_NE(diChar, de.end());
  EXPECT_EQ(de[0].text, "的");
  EXPECT_TRUE(diEr == de.end() || diChar < diEr);

  auto ang = lattice.decode("ang", nullptr, 12, false);
  auto angChar = std::ranges::find_if(ang, [](const DecodedCandidate &c) { return c.text == "肮"; });
  auto anGuo = std::ranges::find_if(ang, [](const DecodedCandidate &c) { return c.text == "安国"; });
  auto anPrefix = std::ranges::find_if(ang, [](const DecodedCandidate &c) { return c.text == "安"; });
  ASSERT_NE(angChar, ang.end());
  EXPECT_TRUE(anGuo == ang.end() || angChar < anGuo);
  // Split-prefix candidate "安" is preserved in deep paging behind single-syllable "ang" readings
  ASSERT_NE(anPrefix, ang.end());
  EXPECT_GT(anPrefix, angChar);

  // 6. PinyinEngine::preeditFor(index) returns the exact preedit for a non-zero full-span candidate
  TempDir tmp("preedit_for");
  const std::string dictPath = writeDictFile(tmp.path, bytes);
  auto eng = makePinyin({dictPath, 0, 0, tmp.str(), false});
  ASSERT_TRUE(eng->available());
  typeStr(*eng, "shuixing");
  EXPECT_EQ(eng->preeditFor(0).text(), "shui xing");
  EXPECT_EQ(eng->preeditFor(1).text(), "shui xing");
}

TEST(PinyinLatticeTest, RealDictLearnedPrefixAndSingleCharSurfacing) {
  const char *dictEnv = std::getenv("SEBTYPE_TEST_ZH_DICT");
#ifdef SEBTYPE_ZH_DICT
  const std::string realDict = (dictEnv && *dictEnv) ? std::string(dictEnv) : std::string(SEBTYPE_ZH_DICT);
#else
  const std::string realDict = (dictEnv && *dictEnv) ? std::string(dictEnv) : std::string{};
#endif
  if (realDict.empty() || !fs::exists(realDict))
    GTEST_SKIP() << "Set SEBTYPE_TEST_ZH_DICT to a zh.dict path to run real-dictionary #759/#760 tests";

  PinyinDict dict;
  ASSERT_TRUE(dict.openFile(realDict));
  PinyinLattice lattice;
  lattice.init(&dict, false);

  UserStore store;
  store.init("", &dict);
  store.learn("shui xi", "水洗", true);
  store.learn("shen", "身", true);

  // shuixing: clean & with 水洗 learned
  for (const UserStore *st : {static_cast<const UserStore *>(nullptr), static_cast<const UserStore *>(&store)}) {
    auto c = lattice.decode("shuixing", st, 12, false);
    ASSERT_GE(c.size(), 3u);
    EXPECT_EQ(c[0].text, "睡醒");
    EXPECT_EQ(c[0].preedit, "shui xing");
    for (const auto &item : c) {
      EXPECT_NE(item.preedit, "shui xi n g");
      EXPECT_NE(item.text, "水洗那个");
      EXPECT_NE(item.text, "水洗哪个");
    }
  }

  // shenji: clean & with 身 learned
  for (const UserStore *st : {static_cast<const UserStore *>(nullptr), static_cast<const UserStore *>(&store)}) {
    auto c = lattice.decode("shenji", st, 15, false);
    ASSERT_GE(c.size(), 8u);
    EXPECT_EQ(c[0].text, "审计");
    EXPECT_EQ(c[1].text, "神级");
    EXPECT_EQ(c[2].text, "神迹");
    for (size_t i = 0; i < 6; ++i) {
      EXPECT_FALSE(c[i].sentence) << "unexpected synthetic combo at rank " << i << ": " << c[i].text;
    }
    auto singleIt = std::ranges::find_if(c, [](const DecodedCandidate &x) { return x.rawEnd < 6u; });
    ASSERT_NE(singleIt, c.end());
    for (auto it = c.begin(); it != singleIt; ++it) {
      EXPECT_EQ(it->rawEnd, 6u) << "shorter prefix cut ahead of full 2-char word: " << it->text;
    }
    for (auto it = singleIt; it != c.end(); ++it) {
      EXPECT_TRUE(it->rawEnd < 6u || it->sentence) << "full 2-char word appeared after prefix: " << it->text;
    }
  }

  // Exact multi-syllable input (ceshi -> "ce shi") must not dump mid-syllable abbreviation splits
  // ("c e" -> 从而/差额, "c e sh" -> 尺蛾属, "c e shi" -> 从而使) into the expanded candidate list,
  // while single-syllable "de" still surfaces "第二" and pure abbreviations like "wm" stay intact.
  {
    auto ceshi = lattice.decode("ceshi", nullptr, 128, false);
    ASSERT_FALSE(ceshi.empty());
    EXPECT_EQ(ceshi[0].text, "测试");
    auto cpCount = [](std::string_view s) {
      size_t count = 0;
      for (unsigned char ch : s) {
        if ((ch & 0xC0u) != 0x80u) ++count;
      }
      return count;
    };
    size_t prevLen = cpCount(ceshi[0].text);
    for (const auto &item : ceshi) {
      EXPECT_NE(item.text, "从而");
      EXPECT_NE(item.text, "差额");
      EXPECT_NE(item.text, "尺蛾属");
      EXPECT_NE(item.text, "从而使");
      EXPECT_NE(item.text, "测是");
      EXPECT_NE(item.text, "敇");
      EXPECT_NE(item.text, "䇲");
      EXPECT_NE(item.text, "㥽");
      EXPECT_NE(item.text, "側");
      const size_t len = cpCount(item.text);
      EXPECT_LE(len, prevLen) << "non-decreasing length at " << item.text;
      prevLen = len;
    }
    auto de = lattice.decode("de", nullptr, 32, false);
    EXPECT_TRUE(std::ranges::any_of(de, [](const DecodedCandidate &x) { return x.text == "第二"; }));
    auto wm = lattice.decode("wm", nullptr, 16, false);
    EXPECT_TRUE(std::ranges::any_of(wm, [](const DecodedCandidate &x) { return x.text == "我们"; }));

    // Exact multi-syllable "dae" ("da e") with fuzzy off must not leak partial-last matches
    // (达尔/大二/大恩/大耳/达恩) into Tier 1 or Tier 4, and all full-span words stay before prefixes.
    auto dae = lattice.decode("dae", nullptr, 64, false);
    ASSERT_FALSE(dae.empty());
    EXPECT_EQ(dae[0].text, "大额");
    bool seenDaePrefix = false;
    for (const auto &item : dae) {
      for (const char *partial : {"达尔", "大二", "大恩", "大耳", "达恩"}) {
        EXPECT_NE(item.text, partial) << "partial-last match leaked into exact 'dae': " << item.text;
      }
      if (item.rawEnd < 3u) seenDaePrefix = true;
      else if (seenDaePrefix) EXPECT_TRUE(item.sentence) << "full word after prefix in 'dae': " << item.text;
    }
  }

  // jintian, shiji, yishi: single chars appear after all full 2-char exact dictionary words
  auto jintian = lattice.decode("jintian", nullptr, 12, false);
  auto jinIt = std::ranges::find_if(jintian, [](const DecodedCandidate &c) { return c.text == "今"; });
  ASSERT_NE(jinIt, jintian.end());
  EXPECT_LE(jinIt - jintian.begin(), 4);

  auto shiji = lattice.decode("shiji", nullptr, 128, false);
  auto shiIt = std::ranges::find_if(shiji, [](const DecodedCandidate &c) { return c.text == "是"; });
  ASSERT_NE(shiIt, shiji.end());
  for (auto it = shiji.begin(); it != shiIt; ++it) {
    EXPECT_EQ(it->rawEnd, 5u) << "shorter prefix cut ahead of full 2-char word: " << it->text;
  }

  auto yishi = lattice.decode("yishi", nullptr, 128, false);
  auto yiIt = std::ranges::find_if(yishi, [](const DecodedCandidate &c) { return c.text == "以" || c.text == "一"; });
  ASSERT_NE(yiIt, yishi.end());
  for (auto it = yishi.begin(); it != yiIt; ++it) {
    EXPECT_EQ(it->rawEnd, 5u) << "shorter prefix cut ahead of full 2-char word: " << it->text;
  }

  // de & ang: common single chars ahead of abbr/partial-last words
  auto de = lattice.decode("de", nullptr, 15, false);
  auto diIt = std::ranges::find_if(de, [](const DecodedCandidate &c) { return c.text == "地"; });
  auto diErIt = std::ranges::find_if(de, [](const DecodedCandidate &c) { return c.text == "第二"; });
  ASSERT_NE(diIt, de.end());
  EXPECT_LE(diIt - de.begin(), 4);
  EXPECT_TRUE(diErIt == de.end() || diIt < diErIt);

  auto ang = lattice.decode("ang", nullptr, 60, false);
  auto angIt = std::ranges::find_if(ang, [](const DecodedCandidate &c) { return c.text == "肮"; });
  auto anGuoIt = std::ranges::find_if(ang, [](const DecodedCandidate &c) { return c.text == "安国"; });
  auto anPrefixIt = std::ranges::find_if(ang, [](const DecodedCandidate &c) { return c.text == "安"; });
  ASSERT_NE(angIt, ang.end());
  EXPECT_LE(angIt - ang.begin(), 4);
  EXPECT_TRUE(anGuoIt == ang.end() || angIt < anGuoIt);
  ASSERT_NE(anPrefixIt, ang.end());
  EXPECT_GT(anPrefixIt, angIt);

  // Explicit syllable separators that look like a single syllable when quotes are stripped (pi'an, xi'ang)
  // must never be misclassified as single syllables or produce empty candidate lists.
  auto pian = lattice.decode("pi'an", nullptr, 30, false);
  ASSERT_GE(pian.size(), 10u);
  EXPECT_EQ(pian[0].preedit, "pi an");

  auto xiang = lattice.decode("xi'ang", nullptr, 30, false);
  ASSERT_GE(xiang.size(), 10u);
  EXPECT_EQ(xiang[0].preedit, "xi ang");

  // Deep paging still preserves deferred multi-syllable composed alternatives (e.g. nihaoma -> 你好嘛).
  auto nihaoma = lattice.decode("nihaoma", nullptr, 40, false);
  EXPECT_TRUE(std::ranges::any_of(nihaoma, [](const DecodedCandidate &c) { return c.text == "你好嘛"; }));

  // Exact multi-syllable words and strong partial-last words on inputs that also parse as a single syllable
  // (xian -> 西安, huan -> 华南, tian -> 提案, yuan -> 预案) must stay near the top in their natural score order.
  auto rankOf = [&](std::string_view in, std::string_view target, int limit) -> int {
    auto list = lattice.decode(in, nullptr, limit, false);
    for (int i = 0; i < static_cast<int>(list.size()); ++i) {
      if (list[i].text == target) return i;
    }
    return -1;
  };
  const int xiAnRank = rankOf("xian", "西安", 20);
  EXPECT_GE(xiAnRank, 0);
  EXPECT_LE(xiAnRank, 10);

  const int huaNanRank = rankOf("huan", "华南", 20);
  EXPECT_GE(huaNanRank, 0);
  EXPECT_LE(huaNanRank, 8);

  const int tiAnRank = rankOf("tian", "提案", 20);
  EXPECT_GE(tiAnRank, 0);
  EXPECT_LE(tiAnRank, 8);

  const int yuAnRank = rankOf("yuan", "预案", 20);
  EXPECT_GE(yuAnRank, 0);
  EXPECT_LE(yuAnRank, 15);

  // Learned single-char/fragment entries ("糊", "啊", "哈", "哦", "啊哈") must NOT fracture "huahaole"
  // into 5 syllables "hu a ha o le" ("糊啊哈哦了").
  UserStore huaStore;
  huaStore.init("", &dict);
  huaStore.learn("hu", "糊", true);
  huaStore.learn("a", "啊", true);
  huaStore.learn("ha", "哈", true);
  huaStore.learn("o", "哦", true);
  huaStore.learn("a ha", "啊哈", true);
  auto huahaole = lattice.decode("huahaole", &huaStore, 12, false);
  ASSERT_GE(huahaole.size(), 5u);
  EXPECT_EQ(huahaole[0].preedit, "hua hao le");
  for (const auto &c : huahaole) {
    EXPECT_NE(c.preedit, "hu a ha o le");
    EXPECT_NE(c.text, "糊啊哈哦了");
  }

  // Genuine OOV 3-syllable word ("weijianwei" -> 卫 + 健 + 委) clean and with learned sub-spans
  // ("危机", "安慰", "微", "吉", "安"): never fractures into "wei ji an wei", never floods page 1 with
  // artificial multi-char combos, surfaces single chars early, and reaches rank-13+ first-syllable chars
  // (e.g. "委"/"味" on "weijianwei", "坚"/"简" on "jianwei") in multi-syllable deep paging.
  UserStore wjwStore;
  wjwStore.init("", &dict);
  for (int i = 0; i < 5; ++i) {
    wjwStore.learn("wei ji", "危机", true);
    wjwStore.learn("an wei", "安慰", true);
    wjwStore.learn("wei", "微", true);
    wjwStore.learn("ji", "吉", true);
    wjwStore.learn("an", "安", true);
  }
  for (const UserStore *st : {static_cast<const UserStore *>(nullptr), static_cast<const UserStore *>(&wjwStore)}) {
    auto wjw = lattice.decode("weijianwei", st, 40, false);
    ASSERT_GE(wjw.size(), 25u);
    EXPECT_EQ(wjw[0].preedit, "wei jian wei");
    for (const auto &c : wjw) {
      EXPECT_NE(c.preedit, "wei ji an wei");
      EXPECT_NE(c.text, "危机安慰");
    }
    // At most 2 artificial composed 3-char combos ahead of prefixes/single characters
    int headSentCount = 0;
    for (size_t i = 0; i < 6; ++i) {
      if (wjw[i].sentence) ++headSentCount;
    }
    EXPECT_LE(headSentCount, 2);

    // "卫" is easily reachable in weijianwei, and rank-13+ first-syllable char "委" is reachable without backspacing
    auto weiGuardIt = std::ranges::find_if(wjw, [](const DecodedCandidate &c) { return c.text == "卫"; });
    auto weiCommIt = std::ranges::find_if(wjw, [](const DecodedCandidate &c) { return c.text == "委"; });
    ASSERT_NE(weiGuardIt, wjw.end());
    EXPECT_LE(weiGuardIt - wjw.begin(), 18);
    EXPECT_EQ(weiGuardIt->rawEnd, 3u);
    ASSERT_NE(weiCommIt, wjw.end());
    EXPECT_EQ(weiCommIt->rawEnd, 3u);
  }

  // Remaining steps of OOV picking: "jianwei" -> "健" (+ rank-13+ char "坚"), then "wei" -> "委".
  auto jianwei = lattice.decode("jianwei", nullptr, 64, false);
  auto jianIt = std::ranges::find_if(jianwei, [](const DecodedCandidate &c) { return c.text == "健"; });
  auto jian13It = std::ranges::find_if(jianwei, [](const DecodedCandidate &c) { return c.text == "坚"; });
  ASSERT_NE(jianIt, jianwei.end());
  EXPECT_LE(jianIt - jianwei.begin(), 30);  // after all full 2-char exact words for "jianwei"
  EXPECT_EQ(jianIt->rawEnd, 4u);
  ASSERT_NE(jian13It, jianwei.end());
  EXPECT_EQ(jian13It->rawEnd, 4u);

  auto weiOnly = lattice.decode("wei", nullptr, 25, false);
  auto weiOnlyComm = std::ranges::find_if(weiOnly, [](const DecodedCandidate &c) { return c.text == "委"; });
  ASSERT_NE(weiOnlyComm, weiOnly.end());
  EXPECT_LE(weiOnlyComm - weiOnly.begin(), 18);

  // #769: Repeated lattice decoding on multi-syllable sentences produces identical deterministic order.
  auto sd = lattice.decode("shoudongfugaianzhuang", nullptr, 30, false);
  ASSERT_GE(sd.size(), 6u);
  EXPECT_EQ(sd[0].text, "手动覆盖安装");
  auto sd2 = lattice.decode("shoudongfugaianzhuang", nullptr, 30, false);
  ASSERT_EQ(sd.size(), sd2.size());
  for (size_t i = 0; i < sd.size(); ++i) EXPECT_EQ(sd[i].text, sd2[i].text);

  // #804: Curated CN-EN hybrids (txu -> T恤, agu -> A股, ...) rank #1 with no raw ASCII passthrough mashups,
  // while auto-imported CC-CEDICT entries (-4.0), common pure-Han collisions, and partial-pinyin sentences
  // (nia -> 你啊, hai'a -> 还啊) stay intact.
  {
    auto txu = lattice.decode("txu", nullptr, 15, false);
    ASSERT_GE(txu.size(), 3u);
    EXPECT_EQ(txu[0].text, "T恤");
    EXPECT_TRUE(std::ranges::any_of(txu, [](const DecodedCandidate &c) { return c.text == "T裇"; }));
    for (const auto &c : txu) {
      EXPECT_FALSE(c.hasPassthrough) << "unexpected passthrough on txu: " << c.text;
      EXPECT_FALSE(c.text.ends_with('u')) << "unexpected ASCII mashup on txu: " << c.text;
    }
    for (const auto &[in, want] : std::vector<std::pair<std::string_view, std::string_view>>{
             {"agu", "A股"},
             {"bchao", "B超"},
             {"kge", "K歌"},
             {"ptu", "P图"},
             {"cpan", "C盘"},
             {"upan", "U盘"},
             {"vxin", "V信"},
             {"xguang", "X光"},
             {"bilibili", "哔哩哔哩"},
             {"ai", "爱"},
             {"bug", "不过"},
             {"cp", "产品"},
             {"aq", "安全"},
         }) {
      auto list = lattice.decode(in, nullptr, 15, false);
      ASSERT_FALSE(list.empty()) << in;
      EXPECT_EQ(list[0].text, want) << "input=" << in;
      for (const auto &c : list) {
        EXPECT_FALSE(c.hasPassthrough) << "unexpected passthrough on " << in << ": " << c.text;
      }
    }
    // Auto-imported CC-CEDICT entries (-4.0) must not hijack pure-Han inputs.
    for (const auto &[in, bad] : std::vector<std::pair<std::string_view, std::string_view>>{
             {"kren", "K人"},
             {"pmin", "P民"},
             {"gdian", "G点"},
             {"kfen", "K粉"},
             {"kshu", "K书"},
             {"ndang", "N挡"},
             {"mjin", "M巾"},
             {"kzai", "K仔"},
         }) {
      auto list = lattice.decode(in, nullptr, 10, false);
      ASSERT_FALSE(list.empty()) << in;
      EXPECT_NE(list[0].text, bad) << "CC-CEDICT entry hijacked #1 on " << in;
    }
    // Ordinary pure-Han partial-pinyin inputs keep competitive 2-arc sentences in the top 4.
    EXPECT_GE(rankOf("nia", "你啊", 4), 0);
    EXPECT_GE(rankOf("hai'a", "还啊", 4), 0);
  }
}

TEST(PinyinLatticeTest, CnEnHybridPromotionAndNoPassthroughMashups) {
  MiniDictBuilder b;
  // Single characters & words for txu, agu, bchao, kge, ptu, cpan, upan, vxin, xguang, CC-CEDICT guards, and partials
  b.addChar("同", {"tong"}, -5.0f);
  b.addChar("学", {"xue"}, -5.0f);
  b.addChar("体", {"ti"}, -5.5f);
  b.addChar("系", {"xi"}, -5.5f);
  b.addChar("现", {"xian"}, -5.5f);
  b.addChar("提", {"ti"}, -5.6f);
  b.addChar("醒", {"xing"}, -6.0f);
  b.addChar("通", {"tong"}, -5.5f);
  b.addChar("讯", {"xun"}, -6.5f);
  b.addChar("天", {"tian"}, -5.0f);
  b.addChar("下", {"xia"}, -5.0f);
  b.addChar("阿", {"a"}, -8.0f);
  b.addChar("啊", {"a"}, -5.5f);
  b.addChar("古", {"gu"}, -8.5f);
  b.addChar("保", {"bao"}, -6.0f);
  b.addChar("持", {"chi"}, -6.5f);
  b.addChar("奥", {"ao"}, -9.5f);
  b.addChar("孔", {"kong"}, -8.0f);
  b.addChar("果", {"guo"}, -8.0f);
  b.addChar("尔", {"er"}, -8.0f);
  b.addChar("平", {"ping"}, -6.0f);
  b.addChar("台", {"tai"}, -6.5f);
  b.addChar("民", {"min"}, -6.5f);
  b.addChar("普", {"pu"}, -7.0f);
  b.addChar("安", {"an"}, -6.0f);
  b.addChar("全", {"quan"}, -6.0f);
  b.addChar("新", {"xin"}, -5.5f);
  b.addChar("心", {"xin"}, -5.8f);
  b.addChar("信", {"xin"}, -5.9f);
  b.addChar("香", {"xiang"}, -7.0f);
  b.addChar("港", {"gang"}, -7.2f);
  b.addChar("昂", {"ang"}, -9.0f);
  b.addChar("哔", {"bi"}, -10.0f);
  b.addChar("哩", {"li"}, -10.0f);
  b.addChar("爱", {"ai"}, -8.0f);
  b.addChar("不", {"bu"}, -5.5f);
  b.addChar("过", {"guo"}, -6.0f);
  b.addChar("产", {"chan"}, -6.5f);
  b.addChar("品", {"pin"}, -6.8f);
  b.addChar("制", {"zhi"}, -6.5f);
  b.addChar("度", {"du"}, -6.5f);
  b.addChar("知", {"zhi"}, -6.0f);
  b.addChar("道", {"dao"}, -6.0f);
  b.addChar("科", {"ke"}, -6.5f);
  b.addChar("恩", {"en"}, -7.5f);
  b.addChar("给", {"gei"}, -6.0f);
  b.addChar("开", {"kai"}, -6.0f);
  b.addChar("发", {"fa"}, -6.2f);
  b.addChar("嗯", {"en"}, -9.0f);
  b.addChar("你", {"ni"}, -4.5f);
  b.addChar("年", {"nian"}, -5.0f);
  b.addChar("念", {"nian"}, -7.5f);
  b.addChar("还", {"hai"}, -5.0f);
  b.addChar("海", {"hai"}, -6.0f);
  b.addChar("岸", {"an"}, -7.5f);

  // Words (also populate ABBR index automatically)
  b.addWord("同学", {"tong", "xue"}, -9.3f);
  b.addWord("体系", {"ti", "xi"}, -9.5f);
  b.addWord("体现", {"ti", "xian"}, -9.8f);
  b.addWord("提醒", {"ti", "xing"}, -9.8f);
  b.addWord("通讯", {"tong", "xun"}, -9.8f);
  b.addWord("天下", {"tian", "xia"}, -10.0f);
  b.addWord("阿古", {"a", "gu"}, -15.2f);  // rare exact Han word beaten by curated A股
  b.addWord("保持", {"bao", "chi"}, -8.1f);
  b.addWord("孔果尔", {"kong", "guo", "er"}, -17.5f);  // rare 3-init abbr beaten by K歌
  b.addWord("平台", {"ping", "tai"}, -8.6f);
  b.addWord("普通", {"pu", "tong"}, -9.4f);
  b.addWord("普安", {"pu", "an"}, -12.0f);
  b.addWord("香港", {"xiang", "gang"}, -7.6f);
  b.addWord("哔哩哔哩", {"bi", "li", "bi", "li"}, -12.9f);  // common exact Han word beats B站 on bilibili
  b.addWord("不过", {"bu", "guo"}, -9.0f);
  b.addWord("产品", {"chan", "pin"}, -9.0f);
  b.addWord("安全", {"an", "quan"}, -9.6f);
  b.addWord("制度", {"zhi", "du"}, -6.7f);
  b.addWord("知道", {"zhi", "dao"}, -6.8f);
  b.addWord("科恩", {"ke", "en"}, -13.0f);
  b.addWord("平民", {"ping", "min"}, -10.5f);
  b.addWord("开发", {"kai", "fa"}, -8.5f);
  b.addWord("海岸", {"hai", "an"}, -9.0f);
  b.addWord("海安", {"hai", "an"}, -11.0f);

  // LATN kind=1 entries matching data/chinese/build.py scores (-2.0 curated, -4.0 CC-CEDICT)
  b.addLatin("txu", "T恤", -2.0f, 1);
  b.addLatin("txu", "T裇", -4.0f, 1);
  b.addLatin("agu", "A股", -2.0f, 1);
  b.addLatin("bchao", "B超", -2.0f, 1);
  b.addLatin("kge", "K歌", -2.0f, 1);
  b.addLatin("ptu", "P图", -2.0f, 1);
  b.addLatin("cpan", "C盘", -2.0f, 1);
  b.addLatin("upan", "U盘", -2.0f, 1);
  b.addLatin("vxin", "V信", -2.0f, 1);
  b.addLatin("xguang", "X光", -2.0f, 1);
  b.addLatin("bilibili", "B站", -2.0f, 1);
  b.addLatin("ai", "AI", -2.0f, 1);
  b.addLatin("bug", "bug", -2.0f, 1);
  b.addLatin("cp", "CP", -2.0f, 1);
  b.addLatin("aq", "阿Q", -4.0f, 1);
  b.addLatin("kren", "K人", -4.0f, 1);
  b.addLatin("pmin", "P民", -4.0f, 1);
  b.addLatin("gdian", "G点", -4.0f, 1);
  b.addLatin("kfen", "K粉", -4.0f, 1);

  PinyinDict dict;
  ASSERT_TRUE(dict.openBuffer(b.build()));
  PinyinLattice lattice;
  lattice.init(&dict, true);

  // 1. txu: T恤 at #1, zero passthrough mashups (同学u, 体系u, ...), prefixes intact, CC-CEDICT T裇 still reachable.
  {
    const auto txu = lattice.decode("txu", nullptr, 15, false);
    ASSERT_GE(txu.size(), 4u);
    EXPECT_EQ(txu[0].text, "T恤");
    EXPECT_EQ(txu[0].rawEnd, 3u);
    EXPECT_TRUE(std::ranges::any_of(txu, [](const DecodedCandidate &c) { return c.text == "T裇" && c.rawEnd == 3u; }));
    for (const auto &c : txu) {
      EXPECT_FALSE(c.hasPassthrough) << "unexpected passthrough candidate: " << c.text;
      EXPECT_FALSE(c.text.ends_with('u')) << "unexpected ASCII mashup: " << c.text;
    }
    EXPECT_TRUE(std::ranges::any_of(txu, [](const DecodedCandidate &c) { return c.text == "同学" && c.rawEnd == 2u; }));
    EXPECT_TRUE(std::ranges::any_of(txu, [](const DecodedCandidate &c) { return c.text == "体系" && c.rawEnd == 2u; }));
  }

  // 2. Other curated CN-EN hybrids rank #1 with no passthrough mashups (and bchao suppresses fragmented 保持奥).
  for (const auto &[in, want] : std::vector<std::pair<std::string_view, std::string_view>>{
           {"agu", "A股"},
           {"bchao", "B超"},
           {"kge", "K歌"},
           {"ptu", "P图"},
           {"cpan", "C盘"},
           {"upan", "U盘"},
           {"vxin", "V信"},
           {"xguang", "X光"},
       }) {
    const auto list = lattice.decode(in, nullptr, 15, false);
    ASSERT_FALSE(list.empty()) << in;
    EXPECT_EQ(list[0].text, want) << "input=" << in;
    EXPECT_EQ(list[0].rawEnd, in.size()) << "input=" << in;
    for (const auto &c : list) {
      EXPECT_FALSE(c.hasPassthrough) << "unexpected passthrough on " << in << ": " << c.text;
    }
  }
  {
    const auto bchao = lattice.decode("bchao", nullptr, 6, false);
    ASSERT_GE(bchao.size(), 2u);
    EXPECT_EQ(bchao[0].text, "B超");
    EXPECT_EQ(bchao[1].text, "保持");
  }

  // 3. Common pure-Han collisions & auto-imported CC-CEDICT (-4.0) entries must not hijack pure-Han #1.
  {
    const auto bili = lattice.decode("bilibili", nullptr, 10, false);
    ASSERT_GE(bili.size(), 2u);
    EXPECT_EQ(bili[0].text, "哔哩哔哩");
    EXPECT_TRUE(std::ranges::any_of(bili, [](const DecodedCandidate &c) { return c.text == "B站"; }));

    EXPECT_EQ(lattice.decode("ai", nullptr, 10, false).at(0).text, "爱");
    EXPECT_EQ(lattice.decode("bug", nullptr, 10, false).at(0).text, "不过");
    EXPECT_EQ(lattice.decode("cp", nullptr, 10, false).at(0).text, "产品");
    EXPECT_EQ(lattice.decode("aq", nullptr, 10, false).at(0).text, "安全");
    EXPECT_NE(lattice.decode("kren", nullptr, 10, false).at(0).text, "K人");
    EXPECT_NE(lattice.decode("pmin", nullptr, 10, false).at(0).text, "P民");
    EXPECT_NE(lattice.decode("gdian", nullptr, 10, false).at(0).text, "G点");
    EXPECT_NE(lattice.decode("kfen", nullptr, 10, false).at(0).text, "K粉");
  }

  // 4. Ordinary pure-Han partial-pinyin inputs (no LATN match) keep competitive 2-arc sentences in the top 4.
  {
    const auto nia = lattice.decode("nia", nullptr, 6, false);
    const auto niAIt = std::ranges::find_if(nia, [](const DecodedCandidate &c) { return c.text == "你啊"; });
    ASSERT_NE(niAIt, nia.end());
    EXPECT_LT(niAIt - nia.begin(), 4);

    const auto haia = lattice.decode("hai'a", nullptr, 6, false);
    const auto haiAIt = std::ranges::find_if(haia, [](const DecodedCandidate &c) { return c.text == "还啊"; });
    ASSERT_NE(haiAIt, haia.end());
    EXPECT_LT(haiAIt - haia.begin(), 4);
  }

  // 5. Trailing unparseable ASCII with no CN-EN match (zdu): no 制度u/知道u mashups; clean prefixes surface instead.
  {
    const auto zdu = lattice.decode("zdu", nullptr, 10, false);
    ASSERT_FALSE(zdu.empty());
    for (const auto &c : zdu) {
      EXPECT_FALSE(c.hasPassthrough) << "unexpected passthrough on zdu: " << c.text;
      EXPECT_FALSE(c.text.ends_with('u')) << "unexpected ASCII mashup on zdu: " << c.text;
    }
    EXPECT_EQ(zdu[0].text, "制度");
    EXPECT_EQ(zdu[0].rawEnd, 2u);
    EXPECT_TRUE(std::ranges::any_of(zdu, [](const DecodedCandidate &c) { return c.text == "知道" && c.rawEnd == 2u; }));
  }

  // 6. Purely unparseable input (vvv) still falls back to raw ASCII (#563) without crashing or returning empty.
  {
    const auto vvv = lattice.decode("vvv", nullptr, 5, false);
    ASSERT_EQ(vvv.size(), 1u);
    EXPECT_EQ(vvv[0].text, "vvv");
    EXPECT_EQ(vvv[0].rawEnd, 3u);
  }
}

// --- 9-key (T9 / 九宫格) Pinyin Engine & Syllable-Prefix Sidebar Tests (#739) ---

TEST(PinyinNineKeyTest, WordsSentencesAbbrPartialSeparatorAndSidebar) {
  MiniDictBuilder b;
  b.addChar("你", {"ni"}, -3.0f);
  b.addChar("尼", {"ni"}, -6.0f);
  b.addChar("米", {"mi"}, -4.2f);
  b.addChar("密", {"mi"}, -4.8f);
  b.addChar("好", {"hao"}, -3.2f);
  b.addChar("号", {"hao"}, -5.5f);
  b.addChar("高", {"gao"}, -4.0f);
  b.addChar("汉", {"han"}, -4.4f);
  b.addChar("干", {"gan"}, -4.3f);
  b.addChar("哈", {"ha"}, -5.0f);
  b.addChar("我", {"wo"}, -2.5f);
  b.addChar("们", {"men"}, -3.4f);
  b.addChar("没", {"mei"}, -3.6f);
  b.addChar("是", {"shi"}, -2.6f);
  b.addChar("中", {"zhong"}, -3.6f);
  b.addChar("国", {"guo"}, -3.7f);
  b.addChar("人", {"ren"}, -3.1f);
  b.addChar("北", {"bei"}, -4.1f);
  b.addChar("京", {"jing"}, -4.3f);
  b.addChar("知", {"zhi"}, -4.0f);
  b.addChar("道", {"dao"}, -4.1f);
  b.addChar("城", {"cheng"}, -4.6f);
  b.addChar("市", {"shi"}, -4.5f);
  b.addChar("然", {"ran"}, -4.5f);
  b.addChar("后", {"hou"}, -4.2f);
  b.addChar("西", {"xi"}, -4.3f);
  b.addChar("安", {"an"}, -4.4f);
  b.addChar("先", {"xian"}, -3.8f);
  b.addChar("今", {"jin"}, -4.2f);
  b.addChar("天", {"tian"}, -3.8f);
  b.addChar("气", {"qi"}, -4.4f);
  b.addChar("真", {"zhen"}, -4.2f);
  b.addChar("健", {"jian"}, -5.0f);
  b.addChar("身", {"shen"}, -4.8f);
  b.addChar("个", {"ge"}, -3.0f);
  b.addChar("去", {"qu"}, -3.3f);

  uint32_t wNihao = b.addWord("你好", {"ni", "hao"}, -3.5f);
  uint32_t wWomen = b.addWord("我们", {"wo", "men"}, -3.4f);
  uint32_t wWoshi = b.addWord("我是", {"wo", "shi"}, -3.6f);
  uint32_t wZhongguo = b.addWord("中国", {"zhong", "guo"}, -3.8f);
  uint32_t wZhongguoren = b.addWord("中国人", {"zhong", "guo", "ren"}, -4.0f);
  uint32_t wBeijing = b.addWord("北京", {"bei", "jing"}, -3.9f);
  b.addWord("知道", {"zhi", "dao"}, -3.7f);
  b.addWord("城市", {"cheng", "shi"}, -4.1f);
  b.addWord("然后", {"ran", "hou"}, -3.9f);
  b.addWord("西安", {"xi", "an"}, -4.2f);
  b.addWord("今天", {"jin", "tian"}, -3.8f);
  b.addWord("天气", {"tian", "qi"}, -4.2f);
  b.addWord("真好", {"zhen", "hao"}, -4.6f);
  b.addWord("健身", {"jian", "shen"}, -4.3f);
  b.addWord("米高", {"mi", "gao"}, -5.2f);
  b.addWord("我没", {"wo", "mei"}, -5.5f);
  b.addBigram(wWoshi, wZhongguoren, -1.2f);
  b.addBigram(wNihao, wZhongguo, -2.0f);
  b.addBigram(wWomen, wBeijing, -2.2f);

  TempDir tmp("ninekey");
  const std::string dictPath = writeDictFile(tmp.path, b.build());
  auto engine = makePinyin({dictPath, 0, 0, tmp.str(), true});
  ASSERT_TRUE(engine->available());
  engine->setKeys(Keys::NineKey, false);

  // 1. Full Pinyin words
  auto cands = engine->tryTyping("64426", 8, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "你好");

  cands = engine->tryTyping("96636", 8, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "我们");

  cands = engine->tryTyping("2345464", 8, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "北京");

  cands = engine->tryTyping("94664486", 8, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "中国");

  // 2. Abbreviations (93 -> 知道, 2474 -> 城市)
  cands = engine->tryTyping("93", 8, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "知道");

  cands = engine->tryTyping("2474", 8, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "城市");

  // 3. Partial last syllable (7264 -> 然后, 966 -> 我们)
  cands = engine->tryTyping("7264", 8, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "然后");

  cands = engine->tryTyping("966", 8, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "我们");

  // 4. Full sentences & 个-split
  cands = engine->tryTyping("9674494664486736", 8, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "我是中国人");

  cands = engine->tryTyping("54684268426749436426", 8, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "今天天气真好");

  cands = engine->tryTyping("5426437436", 8, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "健个身");

  // 5. Syllable separator '1' and '\'' (9426 -> 先 vs 94126 / 94'26 -> 西安)
  cands = engine->tryTyping("9426", 8, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "先");

  typeStr(*engine, "94126");
  EXPECT_EQ(engine->input(), "94'26");
  EXPECT_EQ(engine->preedit().text(), "xi'an");
  cands = engine->candidates(8);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "西安");
  EXPECT_TRUE(std::ranges::none_of(cands, [](const Candidate &c) { return c.text == "先"; }));
  engine->clear();

  cands = engine->tryTyping("94'26", 8, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "西安");

  // Trailing '1' shows separator in preedit; '1' when not composing does not start composition;
  // '0' mid-composition is consumed as a no-op so digits never leak into the field.
  EXPECT_FALSE(engine->key({'1', 0, false}));
  EXPECT_FALSE(engine->composing());
  typeStr(*engine, "941");
  EXPECT_TRUE(engine->preedit().text().ends_with("'"));
  EXPECT_TRUE(engine->key({'0', 0, false}));
  EXPECT_TRUE(engine->composing());
  EXPECT_TRUE(engine->takeCommit().empty());
  engine->clear();

  // Separator '1' immediately after locking a syllable inserts '\'' cleanly and Backspace steps back through it
  typeStr(*engine, "64");
  ASSERT_FALSE(engine->syllablePrefixes().empty());
  EXPECT_TRUE(engine->selectSyllablePrefix(0));  // lock "ni"
  EXPECT_TRUE(engine->key({'1', 0, false}));
  EXPECT_EQ(engine->input(), "64'");
  EXPECT_EQ(engine->preedit().text(), "ni'");
  typeStr(*engine, "426");
  EXPECT_EQ(engine->preedit().text(), "ni'hao");
  cands = engine->candidates(16);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "你好");
  EXPECT_FALSE(cands[0].partial);
  // Prefix candidate "你" is marked partial == true
  auto niPref = std::ranges::find_if(cands, [](const Candidate &c) { return c.text == "你"; });
  ASSERT_NE(niPref, cands.end());
  EXPECT_TRUE(niPref->partial);
  // Backspace deletes '6','2','4', then '\'', then unlocks "ni"
  EXPECT_TRUE(engine->key({kBackSpace, 0, false}));
  EXPECT_TRUE(engine->key({kBackSpace, 0, false}));
  EXPECT_TRUE(engine->key({kBackSpace, 0, false}));
  EXPECT_EQ(engine->input(), "64'");
  EXPECT_TRUE(engine->key({kBackSpace, 0, false}));
  EXPECT_EQ(engine->input(), "64");
  EXPECT_TRUE(engine->syllablePrefixes().empty());  // "ni" still locked
  EXPECT_TRUE(engine->key({kBackSpace, 0, false}));
  EXPECT_FALSE(engine->syllablePrefixes().empty());  // "ni" unlocked
  engine->clear();

  // Enter in 9-key mode commits clean decoded pinyin letters (preserving only explicit user-typed '\'' separators,
  // never lock-inserted apostrophes).
  typeStr(*engine, "64426");
  EXPECT_TRUE(engine->key({kReturn, 0, false}));
  EXPECT_FALSE(engine->composing());
  EXPECT_EQ(engine->takeCommit(), "nihao");

  typeStr(*engine, "64426");
  EXPECT_TRUE(engine->selectSyllablePrefix(0));  // lock "ni" (no explicit '\'' typed)
  EXPECT_EQ(engine->preedit().text(), "ni'hao");
  EXPECT_TRUE(engine->key({kReturn, 0, false}));
  EXPECT_EQ(engine->takeCommit(), "nihao");

  typeStr(*engine, "94126");  // explicit '1' separator
  EXPECT_TRUE(engine->key({kReturn, 0, false}));
  EXPECT_EQ(engine->takeCommit(), "xi'an");

  // 6. Syllable-prefix sidebar: list, lock, advance, restrict lattice, Backspace unlock
  typeStr(*engine, "64426");
  auto prefixes = engine->syllablePrefixes();
  ASSERT_GE(prefixes.size(), 2u);
  EXPECT_EQ(prefixes[0], "ni");
  EXPECT_TRUE(std::ranges::find(prefixes, "mi") != prefixes.end());

  // Lock "ni" (index 0) -> preedit becomes "ni'hao", sidebar advances to "426" (hao, gao, han, gan...)
  EXPECT_TRUE(engine->selectSyllablePrefix(0));
  EXPECT_EQ(engine->preedit().text(), "ni'hao");
  cands = engine->candidates(8);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "你好");

  auto nextPrefixes = engine->syllablePrefixes();
  ASSERT_GE(nextPrefixes.size(), 4u);
  EXPECT_EQ(nextPrefixes[0], "hao");
  EXPECT_TRUE(std::ranges::find(nextPrefixes, "gao") != nextPrefixes.end());
  EXPECT_TRUE(std::ranges::find(nextPrefixes, "han") != nextPrefixes.end());
  EXPECT_TRUE(std::ranges::find(nextPrefixes, "gan") != nextPrefixes.end());

  // Lock "hao" (index 0) -> all digits locked, sidebar becomes empty, preedit stays "ni'hao"
  EXPECT_TRUE(engine->selectSyllablePrefix(0));
  EXPECT_EQ(engine->preedit().text(), "ni'hao");
  EXPECT_TRUE(engine->syllablePrefixes().empty());
  EXPECT_FALSE(engine->selectSyllablePrefix(0));

  // Backspace 1: unlocks "hao", keeping "ni" locked and restoring "426" sidebar
  EXPECT_TRUE(engine->key({kBackSpace, 0, false}));
  EXPECT_EQ(engine->input(), "64426");
  auto afterUnlockHao = engine->syllablePrefixes();
  ASSERT_FALSE(afterUnlockHao.empty());
  EXPECT_EQ(afterUnlockHao[0], "hao");

  // Backspace 2..4: deletes '6', '2', '4', leaving "64" with "ni" still locked
  EXPECT_TRUE(engine->key({kBackSpace, 0, false}));
  EXPECT_TRUE(engine->key({kBackSpace, 0, false}));
  EXPECT_TRUE(engine->key({kBackSpace, 0, false}));
  EXPECT_EQ(engine->input(), "64");
  EXPECT_TRUE(engine->syllablePrefixes().empty());

  // Backspace 5: unlocks "ni", restoring "64" sidebar ("ni", "mi")
  EXPECT_TRUE(engine->key({kBackSpace, 0, false}));
  EXPECT_EQ(engine->input(), "64");
  auto afterUnlockNi = engine->syllablePrefixes();
  ASSERT_GE(afterUnlockNi.size(), 2u);
  EXPECT_EQ(afterUnlockNi[0], "ni");

  // Backspace 6..7: deletes '4', '6', ending composition
  EXPECT_TRUE(engine->key({kBackSpace, 0, false}));
  EXPECT_TRUE(engine->key({kBackSpace, 0, false}));
  EXPECT_FALSE(engine->composing());

  // 7. Locking alternative syllable "mi" restricts lattice away from "你好"
  typeStr(*engine, "64426");
  prefixes = engine->syllablePrefixes();
  const auto miIt = std::ranges::find(prefixes, "mi");
  ASSERT_NE(miIt, prefixes.end());
  EXPECT_TRUE(engine->selectSyllablePrefix(static_cast<int>(miIt - prefixes.begin())));
  cands = engine->candidates(10);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "米高");
  EXPECT_EQ(engine->preedit().text(), "mi'gao");
  EXPECT_TRUE(std::ranges::none_of(cands, [](const Candidate &c) { return c.text == "你好"; }));
  engine->clear();

  // 8. Single-digit & partial-syllable prefix locks: multi-candidate expansion, sidebar inclusion, and continuation
  typeStr(*engine, "4");
  prefixes = engine->syllablePrefixes();
  ASSERT_FALSE(prefixes.empty());
  const auto hIt = std::ranges::find(prefixes, "h");
  ASSERT_NE(hIt, prefixes.end());
  EXPECT_TRUE(std::ranges::find(prefixes, "g") != prefixes.end());
  EXPECT_TRUE(engine->selectSyllablePrefix(static_cast<int>(hIt - prefixes.begin())));
  cands = engine->candidates(10);
  // Locking 'h' must offer multiple h* characters (not just 1 fallback char)
  EXPECT_GE(cands.size(), 3u);
  EXPECT_TRUE(std::ranges::any_of(cands, [](const Candidate &c) { return c.text == "好"; }));
  EXPECT_TRUE(std::ranges::any_of(cands, [](const Candidate &c) { return c.text == "后"; }));
  // Typing "26" after locking 'h' continues completing the syllable to "hao" ("好"), excluding g* words ("高"/"干")
  typeStr(*engine, "26");
  EXPECT_EQ(engine->preedit().text(), "hao");
  cands = engine->candidates(10);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "好");
  EXPECT_TRUE(std::ranges::none_of(cands, [](const Candidate &c) { return c.text == "高" || c.text == "干"; }));
  engine->clear();

  // Sidebar includes partial prefixes ("zho" on 946, "sh" on 74) and single letters ("b"/"c" on 2) alongside exact syllables
  typeStr(*engine, "946");
  prefixes = engine->syllablePrefixes();
  const auto zhoIt = std::ranges::find(prefixes, "zho");
  ASSERT_NE(zhoIt, prefixes.end());
  EXPECT_TRUE(engine->selectSyllablePrefix(static_cast<int>(zhoIt - prefixes.begin())));
  typeStr(*engine, "64486");  // completes 94664486 -> 中国
  cands = engine->candidates(6);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "中国");
  engine->clear();

  typeStr(*engine, "74");
  prefixes = engine->syllablePrefixes();
  const auto shIt = std::ranges::find(prefixes, "sh");
  ASSERT_NE(shIt, prefixes.end());
  EXPECT_TRUE(engine->selectSyllablePrefix(static_cast<int>(shIt - prefixes.begin())));
  typeStr(*engine, "4");  // completes 744 -> shi -> 是
  cands = engine->candidates(6);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "是");
  engine->clear();

  typeStr(*engine, "2");
  prefixes = engine->syllablePrefixes();
  EXPECT_TRUE(std::ranges::find(prefixes, "b") != prefixes.end());
  EXPECT_TRUE(std::ranges::find(prefixes, "c") != prefixes.end());
  const auto bIt = std::ranges::find(prefixes, "b");
  EXPECT_TRUE(engine->selectSyllablePrefix(static_cast<int>(bIt - prefixes.begin())));
  typeStr(*engine, "34");  // completes 234 -> bei -> 北
  cands = engine->candidates(6);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "北");
  engine->clear();

  // 9. Partial Han pick after locked syllable advances sidebar cleanly
  typeStr(*engine, "64426");
  EXPECT_TRUE(engine->selectSyllablePrefix(0));  // lock "ni"
  cands = engine->candidates(16);
  int niCand = -1;
  for (int i = 0; i < static_cast<int>(cands.size()); ++i) {
    if (cands[i].text == "你") {
      niCand = i;
      break;
    }
  }
  ASSERT_GE(niCand, 0);
  engine->selectAt(niCand);
  EXPECT_TRUE(engine->composing());
  prefixes = engine->syllablePrefixes();
  ASSERT_FALSE(prefixes.empty());
  EXPECT_EQ(prefixes[0], "hao");
  engine->selectAt(0);
  EXPECT_FALSE(engine->composing());
  EXPECT_EQ(engine->takeCommit(), "你好");
}

TEST(PinyinNineKeyTest, LearningMyWordsFuzzyAndModeSwitching) {
  TempDir tmp("ninekey_learn");
  const fs::path userDir = tmp.path / "user";
  fs::create_directories(userDir);
  {
    std::ofstream my(userDir / "zh_my_words.tsv");
    my << "sebword\tqqzz\t500\n"
       << "尼号\tni hao\t500\n";
  }
  const std::string dictPath = writeDictFile(tmp.path, makeStandardTestDict());
  auto engine = makePinyin({dictPath, 0, 0, userDir.string(), true});
  ASSERT_TRUE(engine->available());
  engine->setKeys(Keys::NineKey, false);

  // 1. Pinyin My word ("ni hao" -> "尼号") and custom-code My word ("qqzz" -> 7799 -> "sebword")
  auto cands = engine->tryTyping("64426", 6, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "尼号");
  EXPECT_TRUE(cands[0].learned);

  cands = engine->tryTyping("7799", 6, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "sebword");
  EXPECT_TRUE(cands[0].learned);

  // 2. Learning in 9-key mode persists across both 9-key and 26-key
  typeStr(*engine, "96634");  // wo mei
  cands = engine->candidates(8);
  ASSERT_FALSE(cands.empty());
  int womeiIdx = -1;
  for (int i = 0; i < static_cast<int>(cands.size()); ++i) {
    if (cands[i].text == "我没") {
      womeiIdx = i;
      break;
    }
  }
  ASSERT_GE(womeiIdx, 0);
  engine->selectAt(womeiIdx);
  EXPECT_EQ(engine->takeCommit(), "我没");

  cands = engine->tryTyping("96634", 6, Field::Text);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "我没");
  EXPECT_TRUE(cands[0].learned);

  // Switching to 26-key sees the same learned word and disables 9-key sidebar
  engine->setKeys(Keys::Letters, false);
  typeStr(*engine, "womei");
  EXPECT_TRUE(engine->syllablePrefixes().empty());
  EXPECT_FALSE(engine->selectSyllablePrefix(0));
  cands = engine->candidates(6);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "我没");
  EXPECT_TRUE(cands[0].learned);
  engine->clear();

  // 3. Fuzzy Pinyin works in 9-key mode (L_N: 526 "lan" matches "南" nan)
  engine->setKeys(Keys::NineKey, false);
  Settings s;
  s.fuzzyPinyin = fuzzy::L_N;
  engine->applySettings(s, true);
  cands = engine->tryTyping("526", 12, Field::Text);
  EXPECT_TRUE(std::ranges::any_of(cands, [](const Candidate &c) { return c.text == "南"; }));

  // 4. Core forwards syllablePrefixes() and selectSyllablePrefix()
  Core core([&](Lang l) { return l == Lang::Chinese ? makePinyin({dictPath, 0, 0, tmp.str(), true}) : nullptr; });
  core.selectLanguage(Lang::Chinese);
  core.setKeys(Keys::NineKey, false);
  for (char c : std::string_view("64426")) core.key({static_cast<uint32_t>(c), 0, false});
  const auto corePrefixes = core.syllablePrefixes();
  ASSERT_FALSE(corePrefixes.empty());
  EXPECT_EQ(corePrefixes[0], "ni");
  EXPECT_TRUE(core.selectSyllablePrefix(0));
  EXPECT_EQ(core.preedit().text(), "ni'hao");
}

TEST(PinyinNineKeyTest, LearnedAbbrNoJunkCrossReadingOrderAndMyWordSeparator) {
  MiniDictBuilder b;
  b.addChar("我", {"wo"}, -2.5f);
  b.addChar("们", {"men"}, -3.4f);
  b.addChar("哦", {"o"}, -5.0f);
  b.addChar("呢", {"ne"}, -5.0f);
  b.addChar("你", {"ni"}, -3.0f);
  b.addChar("好", {"hao"}, -3.2f);
  b.addChar("米", {"mi"}, -4.5f);
  b.addChar("高", {"gao"}, -4.2f);
  b.addChar("西", {"xi"}, -4.3f);
  b.addChar("安", {"an"}, -4.4f);
  b.addChar("先", {"xian"}, -3.8f);
  b.addWord("我们", {"wo", "men"}, -3.4f);
  b.addWord("你好", {"ni", "hao"}, -3.5f);
  b.addWord("米高", {"mi", "gao"}, -5.2f);
  b.addWord("西安", {"xi", "an"}, -4.2f);

  TempDir tmp("ninekey_regress");
  const fs::path userDir = tmp.path / "user";
  fs::create_directories(userDir);
  {
    std::ofstream my(userDir / "zh_my_words.tsv");
    my << "先\txian\t1000\n";
  }
  const std::string dictPath = writeDictFile(tmp.path, b.build());
  auto engine = makePinyin({dictPath, 0, 0, userDir.string(), true});
  ASSERT_TRUE(engine->available());
  engine->setKeys(Keys::NineKey, false);

  // 1. Learning "我们" once must NOT make 966 rank "我们哦" or 9663 rank "我们呢" first
  engine->learn("wo men", "我们");
  auto c966 = engine->tryTyping("966", 6, Field::Text);
  ASSERT_FALSE(c966.empty());
  EXPECT_EQ(c966[0].text, "我们");

  auto c9663 = engine->tryTyping("9663", 6, Field::Text);
  ASSERT_FALSE(c9663.empty());
  EXPECT_EQ(c9663[0].text, "我们");

  // 2. Cross-reading learned frequency ordering: picking "米高" 4x vs "你好" 1x on 64426 ranks "米高" first
  engine->learn("ni hao", "你好");
  for (int i = 0; i < 4; ++i) engine->learn("mi gao", "米高");
  auto c64426 = engine->tryTyping("64426", 6, Field::Text);
  ASSERT_GE(c64426.size(), 2u);
  EXPECT_EQ(c64426[0].text, "米高");
  EXPECT_EQ(c64426[1].text, "你好");

  // 3. Explicit '1' separator in 94126 respects xi'an and is NOT overridden by My word "先" on "xian"
  auto c9426 = engine->tryTyping("9426", 6, Field::Text);
  ASSERT_FALSE(c9426.empty());
  EXPECT_EQ(c9426[0].text, "先");

  auto c94126 = engine->tryTyping("94126", 6, Field::Text);
  ASSERT_FALSE(c94126.empty());
  EXPECT_EQ(c94126[0].text, "西安");
  EXPECT_TRUE(std::ranges::none_of(c94126, [](const Candidate &c) { return c.text == "先"; }));
}

TEST(PinyinNineKeyTest, SyntheticLongSequenceLatencyAndCoverage) {
  PinyinDict dict;
  ASSERT_TRUE(dict.openBuffer(makeStandardTestDict()));
  PinyinLattice lattice;
  lattice.init(&dict, true);

  // Always-run (CI-safe) 26-digit normal & adversarial latency and full-span coverage checks
  for (std::string_view seq :
       {std::string_view("96744946644867366442696636"), std::string_view("74747474747474747474747474")}) {
    auto warm = lattice.decodeNineKey(seq, {}, nullptr, 16, false);
    ASSERT_FALSE(warm.candidates.empty());
    EXPECT_EQ(warm.candidates[0].rawEnd, seq.size());

    const auto t0 = std::chrono::steady_clock::now();
    constexpr int kIters = 10;
    for (int i = 0; i < kIters; ++i) {
      auto r = lattice.decodeNineKey(seq, {}, nullptr, 16, false);
      ASSERT_FALSE(r.candidates.empty());
    }
    const double avgMs =
        std::chrono::duration<double, std::milli>(std::chrono::steady_clock::now() - t0).count() / kIters;
#if defined(NDEBUG) && !defined(__SANITIZE_ADDRESS__)
    EXPECT_LT(avgMs, 5.0) << "seq=" << seq << " avgMs=" << avgMs;
#else
    EXPECT_LT(avgMs, 50.0) << "seq=" << seq << " avgMs=" << avgMs;
#endif
  }
}

TEST(PinyinNineKeyTest, RealDictSmokeAndLongLatency) {
  const char *dictEnv = std::getenv("SEBTYPE_TEST_ZH_DICT");
#ifdef SEBTYPE_ZH_DICT
  const std::string realDict = (dictEnv && *dictEnv) ? std::string(dictEnv) : std::string(SEBTYPE_ZH_DICT);
#else
  const std::string realDict = (dictEnv && *dictEnv) ? std::string(dictEnv) : std::string{};
#endif
  if (realDict.empty() || !fs::exists(realDict))
    GTEST_SKIP() << "Set SEBTYPE_TEST_ZH_DICT to a zh.dict path to run real-dictionary 9-key smoke tests";

  TempDir tmp("ninekey_real");
  auto engine = makePinyin({realDict, 0, 0, tmp.str(), true});
  ASSERT_TRUE(engine->available());
  engine->setKeys(Keys::NineKey, false);

  auto top1 = [&](std::string_view digits) {
    auto c = engine->tryTyping(std::string(digits), 8, Field::Text);
    return c.empty() ? std::string{} : c[0].text;
  };
  EXPECT_EQ(top1("64426"), "你好");
  EXPECT_EQ(top1("96636"), "我们");
  EXPECT_EQ(top1("2345464"), "北京");
  EXPECT_EQ(top1("94664486"), "中国");
  EXPECT_EQ(top1("966"), "我们");
  EXPECT_EQ(top1("72646"), "然后");
  EXPECT_EQ(top1("94126"), "西安");
  EXPECT_EQ(top1("96636782345464"), "我们去北京");
  EXPECT_EQ(top1("54684268426749436426"), "今天天气真好");
  EXPECT_EQ(top1("966365468426782345464244326"), "我们今天去北京吃饭");

  // 7264 matches exact syllable "rang" (让) first and partial-last "ran h" (然后) right behind it
  auto c7264 = engine->tryTyping("7264", 8, Field::Text);
  EXPECT_TRUE(std::ranges::any_of(c7264, [](const Candidate &c) { return c.text == "然后"; }));

  // Abbreviation 93 includes 知道 among top candidates
  auto abbr93 = engine->tryTyping("93", 12, Field::Text);
  EXPECT_TRUE(std::ranges::any_of(abbr93, [](const Candidate &c) { return c.text == "知道"; }));

  // Sidebar on real zh.dict: 64426 -> ni, mi... -> lock ni -> hao, gao, han, gan...
  typeStr(*engine, "64426");
  auto prefixes = engine->syllablePrefixes();
  ASSERT_GE(prefixes.size(), 2u);
  EXPECT_EQ(prefixes[0], "ni");
  EXPECT_TRUE(std::ranges::find(prefixes, "mi") != prefixes.end());
  EXPECT_TRUE(engine->selectSyllablePrefix(0));
  EXPECT_EQ(engine->preedit().text(), "ni'hao");
  auto nextPrefixes = engine->syllablePrefixes();
  ASSERT_GE(nextPrefixes.size(), 4u);
  EXPECT_EQ(nextPrefixes[0], "hao");
  EXPECT_TRUE(std::ranges::find(nextPrefixes, "gao") != nextPrefixes.end());
  EXPECT_TRUE(std::ranges::find(nextPrefixes, "han") != nextPrefixes.end());
  EXPECT_TRUE(std::ranges::find(nextPrefixes, "gan") != nextPrefixes.end());
  engine->clear();

  // Top-1 sidebar alignment on 42633 (好的 -> sidebar[0] == "hao"), partial prefixes on 946/74/2,
  // and syllable continuation after locking 'h' on 4 -> 26 -> 好.
  typeStr(*engine, "42633");
  auto c42633 = engine->candidates(6);
  ASSERT_FALSE(c42633.empty());
  EXPECT_EQ(c42633[0].text, "好的");
  auto p42633 = engine->syllablePrefixes();
  ASSERT_FALSE(p42633.empty());
  EXPECT_EQ(p42633[0], "hao");
  engine->clear();

  typeStr(*engine, "946");
  auto p946 = engine->syllablePrefixes();
  EXPECT_TRUE(std::ranges::find(p946, "zho") != p946.end());
  engine->clear();

  typeStr(*engine, "74");
  auto p74 = engine->syllablePrefixes();
  EXPECT_TRUE(std::ranges::find(p74, "sh") != p74.end());
  engine->clear();

  typeStr(*engine, "2");
  auto p2 = engine->syllablePrefixes();
  EXPECT_TRUE(std::ranges::find(p2, "a") != p2.end());
  EXPECT_TRUE(std::ranges::find(p2, "b") != p2.end());
  EXPECT_TRUE(std::ranges::find(p2, "c") != p2.end());
  engine->clear();

  typeStr(*engine, "4");
  auto p4 = engine->syllablePrefixes();
  auto hIt = std::ranges::find(p4, "h");
  ASSERT_NE(hIt, p4.end());
  EXPECT_TRUE(engine->selectSyllablePrefix(static_cast<int>(hIt - p4.begin())));
  EXPECT_GE(engine->candidates(10).size(), 5u);
  typeStr(*engine, "26");
  auto c426h = engine->candidates(6);
  ASSERT_FALSE(c426h.empty());
  EXPECT_EQ(c426h[0].text, "好");
  engine->clear();

  // Learned "我们" on real zh.dict must NOT produce "我们哦" on 966 or "我们呢" on 9663
  engine->learn("wo men", "我们");
  EXPECT_EQ(top1("966"), "我们");
  EXPECT_EQ(top1("9663"), "我们");

  // Sub-span learned prefix calibration in 9-key lattice (#759):
  // learning "shen -> 身" still pins "身" at rank 0 for full-span 7436, but must NOT poison 743654 ("shenji")
  // ahead of real full-span words like "审计"/"神级"/"神迹".
  engine->learn("shen", "身");
  auto c7436 = engine->tryTyping("7436", 6, Field::Text);
  ASSERT_FALSE(c7436.empty());
  EXPECT_EQ(c7436[0].text, "身");
  EXPECT_TRUE(c7436[0].learned);

  auto c743654 = engine->tryTyping("743654", 8, Field::Text);
  ASSERT_GE(c743654.size(), 3u);
  EXPECT_EQ(c743654[0].text, "审计");
  for (size_t i = 0; i < 3; ++i) {
    EXPECT_NE(c743654[i].text, "身及");
    EXPECT_NE(c743654[i].text, "身即");
    EXPECT_NE(c743654[i].text, "身级");
  }

  // Latency bound on long 24-digit sentence and 26-digit adversarial input
  PinyinDict dict;
  ASSERT_TRUE(dict.openFile(realDict));
  PinyinLattice lattice;
  lattice.init(&dict, true);

  for (std::string_view seq :
       {std::string_view("966365468426782345464926"), std::string_view("74747474747474747474747474")}) {
    // Warm up
    auto warm = lattice.decodeNineKey(seq, {}, nullptr, 16, false);
    ASSERT_FALSE(warm.candidates.empty());

    const auto t0 = std::chrono::steady_clock::now();
    constexpr int kIters = 10;
    for (int i = 0; i < kIters; ++i) {
      auto r = lattice.decodeNineKey(seq, {}, nullptr, 16, false);
      ASSERT_FALSE(r.candidates.empty());
    }
    const double avgMs =
        std::chrono::duration<double, std::milli>(std::chrono::steady_clock::now() - t0).count() / kIters;
#if defined(NDEBUG) && !defined(__SANITIZE_ADDRESS__)
    EXPECT_LT(avgMs, 5.0) << "seq=" << seq << " avgMs=" << avgMs;
#else
    EXPECT_LT(avgMs, 50.0) << "seq=" << seq << " avgMs=" << avgMs;
#endif
  }
}

// #779: Lattice-level invariants:
// 1. Phonetic slips (z↔zh, c↔ch, s↔sh, n↔ng) are gated on fuzzyMask (not cheaply priced when fuzzy is off),
//    including non-word inputs (zidao -> 知道) and combined initial+final fuzzy (sanban -> 上班).
// 2. Real full-span words beat closely-competing synthetic glue (存款机 vs 存款+及) when fuzzy is off.
// 3. When fuzzy is on, everyday exact full-span words stay reachable in the top 3 for LM reranking.
// 4. 3-syllable pure composed sentences preserve symmetric 1+2 vs 2+1 diversity with a quality floor.
TEST(PinyinLatticeTest, FuzzyMaskGatingExactRetentionAndOneTwoDiversity) {
  MiniDictBuilder b;
  // 1. zouwei vs zhouwei (fuzzy Z_ZH), zidao vs zhidao (no exact word for zidao), sanban vs shangban (S_SH+AN_ANG)
  b.addChar("走", {"zou"}, -6.5f);
  b.addChar("位", {"wei"}, -7.0f);
  b.addChar("周", {"zhou"}, -6.0f);
  b.addChar("围", {"wei"}, -7.5f);
  b.addWord("走位", {"zou", "wei"}, -15.5f);
  b.addWord("周围", {"zhou", "wei"}, -9.6f);

  b.addChar("字", {"zi"}, -6.8f);
  b.addChar("道", {"dao"}, -6.8f);
  b.addChar("知", {"zhi"}, -6.2f);
  b.addWord("知道", {"zhi", "dao"}, -6.8f);

  b.addChar("三", {"san"}, -5.8f);
  b.addChar("上", {"shang"}, -5.2f);
  b.addChar("班", {"ban"}, -7.0f);
  b.addWord("三班", {"san", "ban"}, -12.5f);
  b.addWord("上班", {"shang", "ban"}, -8.2f);

  // 2. cunkuanji: real 3-char word vs synthetic 2+1 glue
  b.addChar("存", {"cun"}, -7.2f);
  b.addChar("款", {"kuan"}, -7.8f);
  b.addChar("机", {"ji"}, -6.9f);
  b.addChar("及", {"ji"}, -5.2f);
  b.addWord("存款", {"cun", "kuan"}, -10.5f);
  b.addWord("存款机", {"cun", "kuan", "ji"}, -17.6f);

  // 3a. daxiaren: 2+1 winner (打下+人) keeping 1+2 diversity (大+吓人, 大+虾仁)
  b.addChar("大", {"da"}, -6.0f);
  b.addChar("打", {"da"}, -6.8f);
  b.addChar("下", {"xia"}, -6.2f);
  b.addChar("吓", {"xia"}, -8.5f);
  b.addChar("虾", {"xia"}, -9.0f);
  b.addChar("人", {"ren"}, -4.5f);
  b.addChar("仁", {"ren"}, -8.2f);
  b.addWord("打下", {"da", "xia"}, -9.8f);
  b.addWord("吓人", {"xia", "ren"}, -11.5f);
  b.addWord("虾仁", {"xia", "ren"}, -13.2f);

  // 3b. daxigua: 1+2 winner (大+西瓜) keeping competitive 2+1 (打戏+瓜) at slot 1
  b.addChar("西", {"xi"}, -6.5f);
  b.addChar("戏", {"xi"}, -7.2f);
  b.addChar("瓜", {"gua"}, -7.0f);
  b.addWord("西瓜", {"xi", "gua"}, -8.5f);
  b.addWord("打戏", {"da", "xi"}, -10.5f);

  // 3c. dajiangguo: 2+1 winner (大将+国) with an overly weak 1+2 (大+姜果) below quality floor -> full[1] kept
  b.addChar("将", {"jiang"}, -6.5f);
  b.addChar("姜", {"jiang"}, -9.5f);
  b.addChar("国", {"guo"}, -5.5f);
  b.addChar("果", {"guo"}, -7.5f);
  b.addWord("大将", {"da", "jiang"}, -9.2f);
  b.addWord("大江", {"da", "jiang"}, -9.8f);
  b.addWord("姜果", {"jiang", "guo"}, -18.0f);

  const auto bytes = b.build();
  PinyinDict dict;
  ASSERT_TRUE(dict.openBuffer(bytes));
  PinyinLattice lattice;
  lattice.init(&dict, false);

  // Fuzzy OFF: zouwei has 走位 first and never emits 周围; zidao (no exact word) does not emit 知道 in decode(),
  // and decodeCorrections("zidao") pays full omission cost (no kPhoneticCost discount) rather than cheap fuzzy.
  lattice.setFuzzyMask(0);
  auto zwOff = lattice.decode("zouwei", nullptr, 6, false);
  ASSERT_FALSE(zwOff.empty());
  EXPECT_EQ(zwOff[0].text, "走位");
  EXPECT_TRUE(std::ranges::none_of(zwOff, [](const DecodedCandidate &c) { return c.text == "周围"; }));

  auto zdOff = lattice.decode("zidao", nullptr, 6, false);
  ASSERT_FALSE(zdOff.empty());
  EXPECT_EQ(zdOff[0].text, "字道");
  EXPECT_TRUE(std::ranges::none_of(zdOff, [](const DecodedCandidate &c) { return c.text == "知道"; }));
  auto zdCorr = lattice.decodeCorrections("zidao", 4);
  for (const auto &c : zdCorr) EXPECT_TRUE(c.hasSlip);

  // Combined initial+final fuzzy (sanban -> 上班): requires BOTH S_SH and AN_ANG enabled, and charges 1x kFuzzyCost.
  lattice.setFuzzyMask(fuzzy::S_SH);
  auto sbHalf = lattice.decode("sanban", nullptr, 6, false);
  EXPECT_TRUE(std::ranges::none_of(sbHalf, [](const DecodedCandidate &c) { return c.text == "上班"; }));

  lattice.setFuzzyMask(fuzzy::S_SH | fuzzy::AN_ANG);
  auto sbBoth = lattice.decode("sanban", nullptr, 6, false);
  ASSERT_GE(sbBoth.size(), 2u);
  EXPECT_EQ(sbBoth[0].text, "上班");
  EXPECT_EQ(sbBoth[1].text, "三班");

  lattice.setFuzzyMask(0);
  // Real 3-char word 存款机 stays slot 0 ahead of closely-competing synthetic 存款+及.
  auto ckj = lattice.decode("cunkuanji", nullptr, 6, false);
  ASSERT_FALSE(ckj.empty());
  EXPECT_EQ(ckj[0].text, "存款机");
  EXPECT_FALSE(ckj[0].sentence);

  // 3a. 2+1 winner (打下人) keeps 1+2 (大吓人 at slot 1, 大虾仁 in Tier 3).
  auto dxr = lattice.decode("daxiaren", nullptr, 14, false);
  ASSERT_GE(dxr.size(), 2u);
  EXPECT_EQ(dxr[0].text, "打下人");
  EXPECT_EQ(dxr[1].text, "大吓人");
  EXPECT_TRUE(std::ranges::any_of(dxr, [](const DecodedCandidate &c) { return c.text == "大虾仁"; }));

  // 3b. Symmetric: 1+2 winner (大西瓜) keeps competitive 2+1 (打戏瓜) at slot 1.
  auto dxg = lattice.decode("daxigua", nullptr, 10, false);
  ASSERT_GE(dxg.size(), 2u);
  EXPECT_EQ(dxg[0].text, "大西瓜");
  EXPECT_EQ(dxg[1].text, "打戏瓜");

  // 3c. Quality floor: weak 1+2 (大姜果) far below full[0] (大将国) does NOT hijack slot 1 from full[1] (大江国).
  auto djg = lattice.decode("dajiangguo", nullptr, 10, false);
  ASSERT_GE(djg.size(), 2u);
  EXPECT_EQ(djg[0].text, "大将国");
  EXPECT_EQ(djg[1].text, "大江国");

  // Fuzzy ON (Z_ZH): both 周围 (fuzzy) and exact 走位 stay within the top 3 for LM reranking; 知道 wins zidao.
  lattice.setFuzzyMask(fuzzy::Z_ZH);
  auto zwOn = lattice.decode("zouwei", nullptr, 6, false);
  ASSERT_GE(zwOn.size(), 2u);
  const auto end3 = zwOn.begin() + std::min<size_t>(3, zwOn.size());
  EXPECT_TRUE(std::any_of(zwOn.begin(), end3, [](const DecodedCandidate &c) { return c.text == "周围"; }));
  EXPECT_TRUE(std::any_of(zwOn.begin(), end3, [](const DecodedCandidate &c) { return c.text == "走位"; }));

  auto zdOn = lattice.decode("zidao", nullptr, 6, false);
  ASSERT_FALSE(zdOn.empty());
  EXPECT_EQ(zdOn[0].text, "知道");
}

// Backed-off single-character chains (e.g. 算+向/想 + 大, 算+相继+吃) must not beat real 2-char
// dictionary compounds covering the same span (蒜香+大, 蒜香+鸡翅) in Viterbi decoding.
TEST(PinyinLatticeTest, SingleCharBackoffDoesNotBeatRealMultiCharCompounds) {
  MiniDictBuilder b;
  b.addChar("蒜", {"suan"}, -12.5f);
  b.addChar("香", {"xiang"}, -9.5f);
  b.addChar("算", {"suan"}, -9.15f);
  uint32_t wXiang1 = b.addWord("想", {"xiang"}, -6.95f);
  uint32_t wXiang2 = b.addWord("向", {"xiang"}, -7.30f);
  uint32_t wDa = b.addWord("大", {"da"}, -7.14f);
  b.addChar("虾", {"xia"}, -12.07f);
  b.addChar("仁", {"ren"}, -10.5f);
  b.addChar("鸡", {"ji"}, -10.0f);
  b.addChar("翅", {"chi"}, -12.5f);
  b.addChar("吃", {"chi"}, -8.22f);
  b.addChar("相", {"xiang"}, -8.98f);
  b.addChar("继", {"ji"}, -9.49f);
  b.addWord("蒜香", {"suan", "xiang"}, -17.68f);
  b.addWord("虾仁", {"xia", "ren"}, -14.27f);
  b.addWord("鸡翅", {"ji", "chi"}, -14.27f);
  b.addWord("相继", {"xiang", "ji"}, -10.45f);
  b.addBigram(wXiang1, wDa, -7.0f);
  b.addBigram(wXiang2, wDa, -7.22f);

  const auto bytes = b.build();
  PinyinDict dict;
  ASSERT_TRUE(dict.openBuffer(bytes));
  PinyinLattice lattice;
  lattice.init(&dict, false);
  lattice.setFuzzyMask(0);

  auto sxjc = lattice.decode("suanxiangjichi", nullptr, 6, false);
  ASSERT_GE(sxjc.size(), 2u);
  // Real 2+2 compound 蒜香+鸡翅 stays in top-2 (ahead of backed-off 算+香+鸡翅).
  EXPECT_TRUE(std::any_of(sxjc.begin(), sxjc.begin() + 2, [](const DecodedCandidate &c) { return c.text == "蒜香鸡翅"; }));

  auto sxdxr = lattice.decode("suanxiangdaxiaren", nullptr, 6, false);
  ASSERT_FALSE(sxdxr.empty());
  EXPECT_EQ(sxdxr[0].text, "蒜香大虾仁");

  if (const char *dictPath = std::getenv("SEBTYPE_TEST_ZH_DICT"); dictPath && *dictPath) {
    PinyinDict realDict;
    ASSERT_TRUE(realDict.openFile(dictPath));
    PinyinLattice realLat;
    realLat.init(&realDict, false);
    realLat.setFuzzyMask(0);

    // Real zh.dict: 蒜香鸡翅 enters the top-4 LM scoring window instead of losing to 算相继吃/算相机吃/算相继持.
    auto jc = realLat.decode("suanxiangjichi", nullptr, 6, false);
    ASSERT_GE(jc.size(), 4u);
    EXPECT_TRUE(std::any_of(jc.begin(), jc.begin() + 4, [](const DecodedCandidate &c) { return c.text == "蒜香鸡翅"; }));

    // Real zh.dict: cold suanxiangdaxiaren (unlearned UserStore) keeps 蒜香* at #1 AND surfaces 蒜香大虾仁
    // inside the top-4 LM scoring window via backed-off tail char / single-prev tail word diversity.
    // With 大虾仁 learned, 蒜香大虾仁 ranks #1 ahead of 算向大虾仁 / 算想大虾仁.
    auto dxr = realLat.decode("suanxiangdaxiaren", nullptr, 6, false);
    ASSERT_GE(dxr.size(), 4u);
    EXPECT_TRUE(dxr[0].text.starts_with("蒜香")) << dxr[0].text;
    EXPECT_TRUE(std::any_of(dxr.begin(), dxr.begin() + 4, [](const DecodedCandidate &c) { return c.text == "蒜香大虾仁"; }));

    UserStore store;
    store.learn("da xia ren", "大虾仁", true);
    auto dxrLearned = realLat.decode("suanxiangdaxiaren", &store, 6, false);
    ASSERT_FALSE(dxrLearned.empty());
    EXPECT_EQ(dxrLearned[0].text, "蒜香大虾仁");

    // Multi-word LM-head diversity on real zh.dict:
    // - changanfuzhi must not fill all 4 head slots with identical 长安* tail clones.
    // - yangzhiganlu keeps real 4-char dictionary word 杨枝甘露 at #1.
    // - backward A* + tail-char diversity surfaces 图书馆新进很多书 inside the top-4 LM window.
    auto cafz = realLat.decode("changanfuzhi", nullptr, 6, false);
    ASSERT_GE(cafz.size(), 4u);
    int changanHead = 0;
    for (size_t i = 0; i < 4; ++i)
      if (cafz[i].text.starts_with("长安")) ++changanHead;
    EXPECT_LT(changanHead, 4);

    auto yzgl = realLat.decode("yangzhiganlu", nullptr, 6, false);
    ASSERT_FALSE(yzgl.empty());
    EXPECT_EQ(yzgl[0].text, "杨枝甘露");

    auto tsg = realLat.decode("tushuguanxinjinhenduoshu", nullptr, 6, false);
    ASSERT_GE(tsg.size(), 4u);
    EXPECT_TRUE(std::any_of(tsg.begin(), tsg.begin() + 4,
                            [](const DecodedCandidate &c) { return c.text == "图书馆新进很多书"; }));

    // Retired from variants:ue benchmark (100% deterministic dict alias): verify lue/nue -> lve/nve on real zh.dict.
    auto zl = realLat.decode("zhanlue", nullptr, 6, false);
    ASSERT_FALSE(zl.empty());
    EXPECT_EQ(zl[0].text, "战略");
    auto nd = realLat.decode("nuedai", nullptr, 6, false);
    ASSERT_FALSE(nd.empty());
    EXPECT_EQ(nd[0].text, "虐待");

    // Multi-segment commit on real zh.dict learns explicitly-selected 2+ char spans (e.g. 诗情画意) standalone.
    TempDir learnTmp("multiseg-real");
    auto realEng = makePinyin({std::string(dictPath), 0, 0, learnTmp.str(), false});
    ASSERT_TRUE(realEng->available());
    Settings rs;
    realEng->applySettings(rs, true);
    typeStr(*realEng, "shiqinghuayidechangjing");
    const auto pre = realEng->candidates(30);
    int sqhyIdx = -1;
    for (int i = 0; i < static_cast<int>(pre.size()); ++i) {
      if (pre[i].text == "诗情画意") {
        sqhyIdx = i;
        break;
      }
    }
    ASSERT_GE(sqhyIdx, 0);
    realEng->selectAt(sqhyIdx);
    EXPECT_TRUE(realEng->composing());
    while (realEng->composing()) realEng->selectAt(0);
    EXPECT_TRUE(realEng->takeCommit().starts_with("诗情画意"));

    const auto recalled = realEng->tryTyping("shiqinghuayi", 6, Field::Text);
    ASSERT_FALSE(recalled.empty());
    EXPECT_EQ(recalled[0].text, "诗情画意");
    EXPECT_TRUE(recalled[0].learned);
  }
}

TEST(PinyinEngineTest, MultiSegmentCommitLearnsMultiCharSpansSkipsSingleChar) {
  TempDir tmp("multiseg");
  MiniDictBuilder db;
  db.addWord("诗情画意", {"shi", "qing", "hua", "yi"}, -14.0f);
  db.addWord("事情", {"shi", "qing"}, -8.0f);
  db.addWord("华裔", {"hua", "yi"}, -9.0f);
  db.addChar("的", {"de"}, -5.0f);
  db.addChar("得", {"de"}, -6.0f);
  db.addWord("场景", {"chang", "jing"}, -10.0f);
  db.addWord("长景", {"chang", "jing"}, -11.0f);
  const std::string dictPath = writeDictFile(tmp.path, db.build());
  auto engine = makePinyin({dictPath, 0, 0, tmp.str(), false});
  ASSERT_TRUE(engine->available());
  Settings s;
  engine->applySettings(s, true);

  typeStr(*engine, "shiqinghuayidechangjing");
  auto findIdx = [&](std::string_view want) {
    const auto list = engine->candidates(20);
    for (int i = 0; i < static_cast<int>(list.size()); ++i) {
      if (list[i].text == want) return i;
    }
    return -1;
  };
  const int p1 = findIdx("诗情画意");
  ASSERT_GE(p1, 0);
  engine->selectAt(p1);
  ASSERT_TRUE(engine->composing());

  // Pick 1-char "得" (not #1) and 2-char "长景" (not #1) to finish.
  const int p2 = findIdx("得");
  ASSERT_GE(p2, 0);
  engine->selectAt(p2);
  ASSERT_TRUE(engine->composing());

  const int p3 = findIdx("长景");
  ASSERT_GE(p3, 0);
  engine->selectAt(p3);
  EXPECT_FALSE(engine->composing());
  EXPECT_EQ(engine->takeCommit(), "诗情画意得长景");

  // Multi-char selected spans (诗情画意, 长景) are learned standalone; 1-char span (得) is NOT.
  const auto sq = engine->tryTyping("shiqinghuayi", 6, Field::Text);
  ASSERT_FALSE(sq.empty());
  EXPECT_EQ(sq[0].text, "诗情画意");
  EXPECT_TRUE(sq[0].learned);

  const auto cj = engine->tryTyping("changjing", 6, Field::Text);
  ASSERT_FALSE(cj.empty());
  EXPECT_EQ(cj[0].text, "长景");
  EXPECT_TRUE(cj[0].learned);

  const auto de = engine->tryTyping("de", 6, Field::Text);
  ASSERT_FALSE(de.empty());
  EXPECT_EQ(de[0].text, "的");
  EXPECT_FALSE(de[0].learned);

  // Pressing Space (index=0) on a lattice-composed sentence remainder ("的场景") must NOT learn that composed
  // glue standalone, while still learning the explicitly-locked prefix ("诗情画意") and full phrase.
  TempDir tmp2("multiseg-rem");
  auto eng2 = makePinyin({dictPath, 0, 0, tmp2.str(), false});
  ASSERT_TRUE(eng2->available());
  eng2->applySettings(s, true);
  typeStr(*eng2, "shiqinghuayidechangjing");
  const auto pre2 = eng2->candidates(20);
  int idx2 = -1;
  for (int i = 0; i < static_cast<int>(pre2.size()); ++i) {
    if (pre2[i].text == "诗情画意") {
      idx2 = i;
      break;
    }
  }
  ASSERT_GE(idx2, 0);
  eng2->selectAt(idx2);
  ASSERT_TRUE(eng2->composing());
  const auto rem2 = eng2->candidates(6);
  ASSERT_FALSE(rem2.empty());
  EXPECT_EQ(rem2[0].text, "的场景");
  EXPECT_TRUE(rem2[0].sentence);
  eng2->selectAt(0);  // Space / top composed remainder
  EXPECT_FALSE(eng2->composing());
  EXPECT_EQ(eng2->takeCommit(), "诗情画意的场景");

  const auto sq2 = eng2->tryTyping("shiqinghuayi", 6, Field::Text);
  ASSERT_FALSE(sq2.empty());
  EXPECT_EQ(sq2[0].text, "诗情画意");
  EXPECT_TRUE(sq2[0].learned);

  const auto dcj = eng2->tryTyping("dechangjing", 6, Field::Text);
  ASSERT_FALSE(dcj.empty());
  EXPECT_EQ(dcj[0].text, "的场景");
  EXPECT_FALSE(dcj[0].learned);
}

TEST(PinyinEngineTest, PrecedingContextActivatesWordBigramsBeforeLm) {
  TempDir tmp("prev-bigram");
  MiniDictBuilder db;
  const uint32_t wJiang = db.addWord("讲", {"jiang"}, -6.0f);
  const uint32_t wLishi = db.addWord("历史", {"li", "shi"}, -6.5f);
  const uint32_t wNoBg = db.addWord("人民", {"ren", "min"}, -6.0f);
  (void)wNoBg;
  const uint32_t wMin = db.addWord("民", {"min"}, -7.0f);
  const uint32_t wGushi = db.addWord("股市", {"gu", "shi"}, -5.5f);   // higher static unigram
  const uint32_t wStory = db.addWord("故事", {"gu", "shi"}, -8.5f);   // lower static unigram
  const uint32_t wShiCommon = db.addWord("事", {"shi"}, -4.5f);
  const uint32_t wShiHistory = db.addWord("史", {"shi"}, -8.0f);
  db.addWord("看", {"kan"}, -5.0f);
  // Preceding-word bigrams: 讲 -> 故事, 历史 -> 史, 民 -> 事 (to verify 人民 without bigrams isn't split to 民)
  db.addBigram(wJiang, wStory, -1.2f);
  db.addBigram(wLishi, wShiHistory, -1.0f);
  db.addBigram(wMin, wShiCommon, -1.0f);
  db.addT2SChar("講", "讲");

  const auto bytes = db.build();
  PinyinDict dict;
  ASSERT_TRUE(dict.openBuffer(bytes));

  // resolveTrailingWordId matches longest trailing 1..4 Han word with bigrams, stops at non-Han,
  // and does not split a known 2-char word without bigrams ("人民") into its trailing single char ("民").
  EXPECT_EQ(dict.resolveTrailingWordId("讲"), wJiang);
  EXPECT_EQ(dict.resolveTrailingWordId("看历史"), wLishi);
  EXPECT_EQ(dict.resolveTrailingWordId("讲，"), UINT32_MAX);
  EXPECT_EQ(dict.resolveTrailingWordId("讲 "), UINT32_MAX);
  EXPECT_EQ(dict.resolveTrailingWordId("讲abc"), UINT32_MAX);
  EXPECT_EQ(dict.resolveTrailingWordId("人民"), UINT32_MAX);

  const std::string dictPath = writeDictFile(tmp.path, bytes);
  auto engine = makePinyin({dictPath, 0, 0, tmp.str(), false});
  ASSERT_TRUE(engine->available());
  Settings s;
  engine->applySettings(s, false);

  // 1. Without context: static unigram order keeps 股市 #1 for "gushi" and 事 #1 for "shi".
  typeStr(*engine, "gushi");
  ASSERT_GE(engine->candidates(4).size(), 2u);
  EXPECT_EQ(engine->candidates(4)[0].text, "股市");
  engine->clear();

  typeStr(*engine, "shi");
  ASSERT_GE(engine->candidates(4).size(), 2u);
  EXPECT_EQ(engine->candidates(4)[0].text, "事");
  engine->clear();

  // 2. With preceding context "讲": zh.dict bigram promotes 故事 to #1 before zh_lm runs.
  engine->setContext("讲", "", false);
  typeStr(*engine, "gushi");
  ASSERT_GE(engine->candidates(4).size(), 2u);
  EXPECT_EQ(engine->candidates(4)[0].text, "故事");
  engine->clear();

  // 3. Traditional context ("講") normalizes to simplified ("讲") and activates the bigram.
  engine->setContext("講", "", false);
  typeStr(*engine, "gushi");
  ASSERT_GE(engine->candidates(4).size(), 2u);
  EXPECT_EQ(engine->candidates(4)[0].text, "故事");
  engine->clear();

  // 4. Multi-char trailing word ("看历史" -> 历史) activates 历史 -> 史 for single-syllable "shi".
  engine->setContext("看历史", "", false);
  typeStr(*engine, "shi");
  ASSERT_GE(engine->candidates(4).size(), 2u);
  EXPECT_EQ(engine->candidates(4)[0].text, "史");
  engine->clear();

  // 5. Punctuation/whitespace/non-Han breaks preceding-word context cleanly -> isolated unigram order.
  for (const char *broken : {"讲，", "讲 ", "讲123", ""}) {
    engine->setContext(broken, "", false);
    typeStr(*engine, "gushi");
    ASSERT_FALSE(engine->candidates(4).empty());
    EXPECT_EQ(engine->candidates(4)[0].text, "股市") << "broken context=" << broken;
    engine->clear();
  }

  // 6. Own commit updates preceding context automatically (committing 讲 promotes 故事 on next word).
  typeStr(*engine, "jiang");
  engine->selectAt(0);
  EXPECT_EQ(engine->takeCommit(), "讲");
  typeStr(*engine, "gushi");
  ASSERT_FALSE(engine->candidates(4).empty());
  EXPECT_EQ(engine->candidates(4)[0].text, "故事");
  engine->clear();

  // 7. Partial pick locked prefix supplies preceding word to active remainder ("jianggushi" -> lock 讲).
  engine->setContext("", "", false);
  typeStr(*engine, "jianggushi");
  int idxJiang = -1;
  const auto partial = engine->candidates(12);
  for (int i = 0; i < static_cast<int>(partial.size()); ++i) {
    if (partial[i].text == "讲") {
      idxJiang = i;
      break;
    }
  }
  ASSERT_GE(idxJiang, 0);
  engine->selectAt(idxJiang);
  ASSERT_TRUE(engine->composing());
  ASSERT_FALSE(engine->candidates(4).empty());
  EXPECT_EQ(engine->candidates(4)[0].text, "故事");
  engine->clear();

  // 8. Field::Password and forget() clear preceding context.
  engine->setContext("讲", "", false);
  engine->setField(Field::Password);
  engine->setField(Field::Text);
  typeStr(*engine, "gushi");
  EXPECT_EQ(engine->candidates(4)[0].text, "股市");
  engine->clear();

  engine->setContext("讲", "", false);
  engine->forget();
  typeStr(*engine, "gushi");
  EXPECT_EQ(engine->candidates(4)[0].text, "股市");
  engine->clear();
}

// #848: Multi-syllable candidates must order monotonically longest-first (3-char -> 2-char -> 1-char)
// across pages for both composed sentences (out[0].sentence == true) and exact real words.
TEST(PinyinLatticeTest, MonotonicDescendingLengthOrderAcrossPages) {
  auto cpCount = [](std::string_view s) {
    size_t count = 0;
    for (unsigned char ch : s) {
      if ((ch & 0xC0u) != 0x80u) ++count;
    }
    return count;
  };
  auto expectDescending = [&](const std::vector<DecodedCandidate> &list, std::string_view label) {
    ASSERT_FALSE(list.empty()) << label;
    size_t prevLen = cpCount(list[0].text);
    for (size_t i = 1; i < list.size(); ++i) {
      const size_t len = cpCount(list[i].text);
      EXPECT_LE(len, prevLen) << label << " length increased at index " << i << ": " << list[i - 1].text << " ("
                              << prevLen << ") -> " << list[i].text << " (" << len << ")";
      prevLen = len;
    }
  };

  // 1. Synthetic fixture: 3-syllable pure sentence with >4 two-char aligned prefixes (would fail old multiCap=4),
  //    unaligned 2-char split prefix, and 1+2 diversity candidates; plus 3-syllable exact real word with competing
  //    synthetic combos.
  MiniDictBuilder b;
  b.addChar("大", {"da"}, -5.0f);
  b.addChar("打", {"da"}, -5.5f);
  b.addChar("达", {"da"}, -6.0f);
  b.addChar("答", {"da"}, -6.5f);
  b.addChar("搭", {"da"}, -7.0f);
  b.addChar("下", {"xia"}, -5.2f);
  b.addChar("侠", {"xia"}, -6.5f);
  b.addChar("夏", {"xia"}, -6.8f);
  b.addChar("虾", {"xia"}, -7.5f);
  b.addChar("瞎", {"xia"}, -8.0f);
  b.addChar("吓", {"xia"}, -8.2f);
  b.addChar("西", {"xi"}, -6.0f);
  b.addChar("人", {"ren"}, -4.8f);
  b.addChar("仁", {"ren"}, -7.2f);
  b.addChar("任", {"ren"}, -7.5f);
  b.addWord("打下", {"da", "xia"}, -9.0f);
  b.addWord("大侠", {"da", "xia"}, -9.5f);
  b.addWord("大夏", {"da", "xia"}, -9.8f);
  b.addWord("大虾", {"da", "xia"}, -10.0f);
  b.addWord("打瞎", {"da", "xia"}, -10.5f);
  b.addWord("大西", {"da", "xi"}, -9.2f);  // unaligned 2-char split for "da xia ren"
  b.addWord("吓人", {"xia", "ren"}, -10.2f);
  b.addWord("虾仁", {"xia", "ren"}, -11.0f);

  b.addChar("中", {"zhong"}, -5.0f);
  b.addChar("种", {"zhong"}, -6.0f);
  b.addChar("重", {"zhong"}, -6.2f);
  b.addChar("国", {"guo"}, -5.2f);
  b.addChar("古", {"gu"}, -6.5f);
  b.addWord("中国", {"zhong", "guo"}, -7.5f);
  b.addWord("钟国", {"zhong", "guo"}, -10.0f);
  b.addWord("中古", {"zhong", "gu"}, -9.0f);  // unaligned 2-char split for "zhong guo ren"
  b.addWord("中国人", {"zhong", "guo", "ren"}, -9.0f);

  PinyinDict dict;
  ASSERT_TRUE(dict.openBuffer(b.build()));
  PinyinLattice lattice;
  lattice.init(&dict, /*touch=*/false);

  const auto dxr = lattice.decode("daxiaren", nullptr, 40, false);
  ASSERT_TRUE(dxr[0].sentence);
  expectDescending(dxr, "synthetic daxiaren");
  // All 5 aligned 2-char prefixes (including 5th "打瞎") must precede all 1-char prefixes ("大").
  const auto daXia5 = std::ranges::find(dxr, "打瞎", &DecodedCandidate::text);
  const auto da1 = std::ranges::find(dxr, "大", &DecodedCandidate::text);
  ASSERT_NE(daXia5, dxr.end());
  ASSERT_NE(da1, dxr.end());
  EXPECT_LT(daXia5, da1);
  // 1+2 diversity candidate "大虾仁" (3-char) stays in the 3-char tier before 2-char prefixes.
  const auto daXiaRen = std::ranges::find(dxr, "大虾仁", &DecodedCandidate::text);
  const auto daXia2 = std::ranges::find(dxr, "打下", &DecodedCandidate::text);
  ASSERT_NE(daXiaRen, dxr.end());
  ASSERT_NE(daXia2, dxr.end());
  EXPECT_LT(daXiaRen, daXia2);

  const auto zgr = lattice.decode("zhongguoren", nullptr, 40, false);
  ASSERT_FALSE(zgr[0].sentence);
  EXPECT_EQ(zgr[0].text, "中国人");
  expectDescending(zgr, "synthetic zhongguoren");

  // 2. Real zh.dict (when available): verify monotonic descending length across 48 candidates on PC.
  const char *dictEnv = std::getenv("SEBTYPE_TEST_ZH_DICT");
#ifdef SEBTYPE_ZH_DICT
  const std::string realDict = (dictEnv && *dictEnv) ? std::string(dictEnv) : std::string(SEBTYPE_ZH_DICT);
#else
  const std::string realDict = (dictEnv && *dictEnv) ? std::string(dictEnv) : std::string{};
#endif
  if (!realDict.empty() && fs::exists(realDict)) {
    PinyinDict rd;
    ASSERT_TRUE(rd.openFile(realDict));
    PinyinLattice rl;
    rl.init(&rd, /*touch=*/false);
    for (const char *in : {"nihaoma", "daxiaren", "weijianwei", "cunkuanji", "ranqifei", "zhongguoren",
                           "shoudongfugaianzhuang", "ranqifeizhangjia", "ceshi", "shenji"}) {
      expectDescending(rl.decode(in, nullptr, 48, false), in);
    }
  }
}

// #877: Exact multi-syllable queries (e.g. jiwuchuzhu) must keep all common first-syllable characters
// (>= kCommonSingleCharFloor) reachable beyond the initial 12+16 wave without leaking rare ext-A chars
// (< -15.0), and PinyinEngine paging/expansion must stay prefix-consistent from 33 -> 128 -> 300.
TEST(PinyinLatticeTest, DeepFirstSyllableCommonCharsReachableOnExactMultiSyllable) {
  // 1. Synthetic fixture: 4-syllable exact parse where first syllable "ji" has 40 common chars (> -15.0)
  //    and 2 rare chars (< -15.0). All 40 common chars must remain reachable while rare chars stay excluded.
  MiniDictBuilder b;
  const char *commonChars[40] = {
      "及", "即", "集", "级", "机", "记", "基", "计", "继", "技", "几", "己", "季", "极",
      "既", "际", "吉", "急", "纪", "击", "积", "济", "籍", "辑", "暨", "激", "鸡", "挤",
      "祭", "寄", "绩", "迹", "剂", "疾", "藉", "姬", "圾", "忌", "脊", "肌",
  };
  for (int i = 0; i < 40; ++i) {
    b.addChar(commonChars[i], {"ji"}, -7.0f - 0.15f * static_cast<float>(i));
  }
  b.addChar("敇", {"ji"}, -16.5f);
  b.addChar("䇲", {"ji"}, -18.0f);
  b.addChar("务", {"wu"}, -8.0f);
  b.addChar("处", {"chu"}, -8.2f);
  b.addChar("主", {"zhu"}, -8.4f);
  b.addWord("机务", {"ji", "wu"}, -11.0f);
  b.addWord("机务处", {"ji", "wu", "chu"}, -13.0f);

  PinyinDict dict;
  ASSERT_TRUE(dict.openBuffer(b.build()));
  PinyinLattice lattice;
  lattice.init(&dict, /*touch=*/false);

  const auto res = lattice.decode("jiwuchuzhu", nullptr, 128, false);
  ASSERT_FALSE(res.empty());
  EXPECT_EQ(res[0].preedit, "ji wu chu zhu");
  for (int i = 0; i < 40; ++i) {
    EXPECT_TRUE(std::ranges::any_of(res, [&](const DecodedCandidate &c) { return c.text == commonChars[i]; }))
        << "missing common first-syllable char #" << i << ": " << commonChars[i];
  }
  EXPECT_TRUE(std::ranges::none_of(res, [](const DecodedCandidate &c) { return c.text == "敇" || c.text == "䇲"; }));

  // 2. Real zh.dict (when available): verify jiwuchuzhu (fuzzy OFF & Z_ZH ON), jiwuchuzu, and PinyinEngine 33->128.
  const char *dictEnv = std::getenv("SEBTYPE_TEST_ZH_DICT");
#ifdef SEBTYPE_ZH_DICT
  const std::string realDict = (dictEnv && *dictEnv) ? std::string(dictEnv) : std::string(SEBTYPE_ZH_DICT);
#else
  const std::string realDict = (dictEnv && *dictEnv) ? std::string(dictEnv) : std::string{};
#endif
  if (!realDict.empty() && fs::exists(realDict)) {
    PinyinDict rd;
    ASSERT_TRUE(rd.openFile(realDict));
    PinyinLattice rl;
    rl.init(&rd, /*touch=*/false);

    const auto off = rl.decode("jiwuchuzhu", nullptr, 200, false);
    ASSERT_GT(off.size(), 100u);
    EXPECT_EQ(off[0].preedit, "ji wu chu zhu");
    for (const char *expected : {"机务处", "机务", "及", "吉", "鸡", "挤", "寄", "绩", "疾"}) {
      EXPECT_TRUE(std::ranges::any_of(off, [&](const DecodedCandidate &c) { return c.text == expected; }))
          << "missing expected candidate in jiwuchuzhu (fuzzy=0): " << expected;
    }

    // Exact spelling jiwuchuzu and fuzzy Z_ZH jiwuchuzhu surface 吉屋出租 at #0 plus 吉 and deep ji chars.
    const auto exactZu = rl.decode("jiwuchuzu", nullptr, 200, false);
    ASSERT_GT(exactZu.size(), 100u);
    EXPECT_EQ(exactZu[0].text, "吉屋出租");
    EXPECT_TRUE(std::ranges::any_of(exactZu, [](const DecodedCandidate &c) { return c.text == "吉"; }));
    EXPECT_TRUE(std::ranges::any_of(exactZu, [](const DecodedCandidate &c) { return c.text == "寄"; }));

    rl.setFuzzyMask(fuzzy::Z_ZH);
    const auto fuzzyOn = rl.decode("jiwuchuzhu", nullptr, 200, false);
    ASSERT_GT(fuzzyOn.size(), 100u);
    EXPECT_EQ(fuzzyOn[0].text, "吉屋出租");
    EXPECT_TRUE(std::ranges::any_of(fuzzyOn, [](const DecodedCandidate &c) { return c.text == "吉"; }));

    // PinyinEngine: candidates(33) -> candidates(128) stays prefix-consistent and expands past 42.
    auto eng = makePinyin({realDict, 0, 0, "", /*touch=*/false});
    ASSERT_TRUE(eng->available());
    for (char c : std::string_view("jiwuchuzhu")) eng->key({static_cast<uint32_t>(c), 0, false});
    const auto c33 = eng->candidates(33);
    const auto c128 = eng->candidates(128);
    ASSERT_EQ(c33.size(), 33u);
    ASSERT_GT(c128.size(), 100u);
    for (size_t i = 0; i < c33.size(); ++i) EXPECT_EQ(c33[i].text, c128[i].text) << "diverged at " << i;
    EXPECT_TRUE(std::ranges::any_of(c128, [](const Candidate &c) { return c.text == "吉"; }));
    EXPECT_TRUE(std::ranges::any_of(c128, [](const Candidate &c) { return c.text == "寄"; }));
  }
}
