// SebType core: comprehensive unit tests for SebType's own 日本語 engine (ja.dict, romaji, lattice, store, makeJapanese). Apache-2.0, SebType.
#include <sebtype/core.h>
#include <sebtype/hosts.h>

#include "ja_dict.h"
#include "ja_lattice.h"
#include "ja_romaji.h"
#include "ja_store.h"

#include <gtest/gtest.h>

#include <algorithm>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <map>
#include <string>
#include <vector>

using namespace sebtype;
using namespace sebtype::ja;
namespace fs = std::filesystem;

namespace {

constexpr uint32_t kSpace = 0x0020;
constexpr uint32_t kBackSpace = 0xff08;
constexpr uint32_t kTab = 0xff09;
constexpr uint32_t kReturn = 0xff0d;
constexpr uint32_t kEscape = 0xff1b;
constexpr uint32_t kHome = 0xff50;
constexpr uint32_t kLeft = 0xff51;
constexpr uint32_t kUp = 0xff52;
constexpr uint32_t kRight = 0xff53;
constexpr uint32_t kDown = 0xff54;
constexpr uint32_t kPageUp = 0xff55;
constexpr uint32_t kPageDown = 0xff56;
constexpr uint32_t kEnd = 0xff57;
constexpr uint32_t kF2 = 0xffbf;
constexpr uint32_t kF6 = 0xffc3;
constexpr uint32_t kF7 = 0xffc4;
constexpr uint32_t kF8 = 0xffc5;
constexpr uint32_t kF9 = 0xffc6;
constexpr uint32_t kF10 = 0xffc7;
constexpr uint32_t kDelete = 0xffff;

void appendU16(std::vector<uint8_t> &b, uint16_t v) {
  b.push_back(static_cast<uint8_t>(v & 0xFF));
  b.push_back(static_cast<uint8_t>((v >> 8) & 0xFF));
}
void appendI16(std::vector<uint8_t> &b, int16_t v) { appendU16(b, static_cast<uint16_t>(v)); }
void appendU32(std::vector<uint8_t> &b, uint32_t v) {
  for (int i = 0; i < 4; ++i) b.push_back(static_cast<uint8_t>((v >> (i * 8)) & 0xFF));
}
void appendU64(std::vector<uint8_t> &b, uint64_t v) {
  for (int i = 0; i < 8; ++i) b.push_back(static_cast<uint8_t>((v >> (i * 8)) & 0xFF));
}

// Helper to build a valid SBJA v1 binary fixture completely in-process (zero network/file dependency).
class MiniJaDictBuilder {
 public:
  // POS IDs used in fixture:
  // 0 = BOS/EOS
  // 1 = 名詞,一般
  // 2 = 助詞,格助詞 (は, が, を) -> does NOT start a new bunsetsu after noun (rid=1, lid=2 => false)
  // 3 = 助動詞 (です, ます) -> does NOT start a new bunsetsu after noun/verb (rid=1, lid=3 => false)
  // 4 = 動詞,自立
  // 5 = 名詞,固有名詞
  static constexpr uint32_t kPosCount = 6;

  MiniJaDictBuilder() {
    conn_.assign(kPosCount * kPosCount, 2048);
    conn_[0] = 0;
    // Good transitions
    setConn(0, 1, 640);   // BOS -> noun
    setConn(0, 4, 704);   // BOS -> verb
    setConn(0, 5, 768);   // BOS -> proper
    setConn(1, 2, 128);   // noun -> particle
    setConn(2, 1, 512);   // particle -> noun
    setConn(2, 4, 448);   // particle -> verb
    setConn(1, 3, 192);   // noun -> aux (学生+です)
    setConn(4, 3, 192);   // verb -> aux
    setConn(1, 0, 512);   // noun -> EOS
    setConn(2, 0, 1280);  // particle -> EOS
    setConn(3, 0, 256);   // aux -> EOS
    setConn(4, 0, 512);   // verb -> EOS
    setConn(5, 0, 512);   // proper -> EOS

    prefixPen_.assign(kPosCount, 0);
    suffixPen_.assign(kPosCount, 0);
    prefixPen_[2] = 3000;  // particle shouldn't start a bunsetsu
    prefixPen_[3] = 2500;  // aux shouldn't start a bunsetsu

    // Bunsetsu boundary matrix: default true, false for (1->2), (5->2), (1->3), (4->3)
    bnd_.assign(kPosCount * kPosCount, true);
    bnd_[1 * kPosCount + 2] = false;
    bnd_[5 * kPosCount + 2] = false;
    bnd_[1 * kPosCount + 3] = false;
    bnd_[4 * kPosCount + 3] = false;

    // Default user POS mappings
    userPos_ = {
        {0, 1, 1, 2500},
        {1, 1, 1, 2500},
        {4, 5, 5, 1500},
        {12, 1, 1, 1000},
        {13, 1, 1, 2500},
        {44, 1, 1, 1000},
    };
  }

  void setConn(uint16_t rid, uint16_t lid, int16_t cost) { conn_[rid * kPosCount + lid] = cost; }

  uint32_t addEntry(std::string reading, std::string surface, uint16_t lid, uint16_t rid, int16_t cost) {
    const uint32_t id = static_cast<uint32_t>(entries_.size());
    entries_.push_back({std::move(reading), std::move(surface), lid, rid, cost});
    return id;
  }

  void addBigram(uint32_t prevId, uint32_t nextId, int16_t delta) { bigrams_[prevId].push_back({nextId, delta}); }

  void addSuffix(std::string reading, std::string surface, uint16_t lid, uint16_t rid, int16_t cost) {
    suffixes_.push_back({std::move(reading), std::move(surface), lid, rid, cost});
  }

  void addReadingCorrection(std::string err, std::string corr, std::string word) {
    rcors_.push_back({std::move(err), std::move(corr), std::move(word)});
  }

  void addSingleKanji(std::string reading, std::string chars) {
    sknjReadings_.push_back({std::move(reading), std::move(chars)});
  }
  void addVariant(std::string target, std::string desc) { sknjVariants_.push_back({std::move(target), std::move(desc)}); }

  void addSymbol(std::string reading, std::string val, std::string desc, uint8_t kind, int8_t cursorOff = 0) {
    symbols_.push_back({std::move(reading), std::move(val), std::move(desc), kind, cursorOff});
  }

  std::vector<uint8_t> build() const {
    // 1. ENTR + STRP + TRIE + POST
    std::string strp;
    std::map<std::string, uint32_t> strOffs;
    auto intern = [&](const std::string &s) -> std::pair<uint32_t, uint16_t> {
      if (s.empty()) return {0, 0};
      auto it = strOffs.find(s);
      if (it != strOffs.end()) return {it->second, static_cast<uint16_t>(s.size())};
      uint32_t off = static_cast<uint32_t>(strp.size());
      strp += s;
      strOffs[s] = off;
      return {off, static_cast<uint16_t>(s.size())};
    };

    std::vector<uint8_t> entrSec;
    appendU32(entrSec, static_cast<uint32_t>(entries_.size()));
    appendU32(entrSec, 0);
    appendU32(entrSec, 0);
    appendU32(entrSec, 0);

    std::map<std::vector<uint8_t>, std::vector<uint32_t>> postByKey;
    for (uint32_t i = 0; i < entries_.size(); ++i) {
      const auto &e = entries_[i];
      uint32_t off = 0;
      uint16_t len = 0;
      if (e.surface == e.reading) {
        off = kSurfEqReading;
        len = 0;
      } else if (e.surface == hiraganaToKatakana(e.reading)) {
        off = kSurfEqKatakana;
        len = 0;
      } else {
        std::tie(off, len) = intern(e.surface);
      }
      appendU32(entrSec, off);
      appendU16(entrSec, len);
      appendU16(entrSec, e.lid);
      appendU16(entrSec, e.rid);
      appendI16(entrSec, e.cost);

      std::vector<uint8_t> key;
      EXPECT_TRUE(encodeReading(e.reading, key));
      postByKey[key].push_back(i);
    }
    for (auto &[k, vec] : postByKey) {
      std::sort(vec.begin(), vec.end(), [&](uint32_t a, uint32_t b) { return entries_[a].cost < entries_[b].cost; });
    }

    // Build trie
    struct TNode {
      std::map<uint8_t, int> ch;
      std::vector<uint32_t> posts;
    };
    std::vector<TNode> tnodes(1);
    for (const auto &[k, posts] : postByKey) {
      int cur = 0;
      for (uint8_t b : k) {
        auto it = tnodes[cur].ch.find(b);
        if (it == tnodes[cur].ch.end()) {
          int nxt = static_cast<int>(tnodes.size());
          tnodes[cur].ch[b] = nxt;
          tnodes.emplace_back();
          cur = nxt;
        } else {
          cur = it->second;
        }
      }
      tnodes[cur].posts = posts;
    }

    std::vector<bool> directLeaf(tnodes.size(), false);
    std::vector<int> remap(tnodes.size(), -1);
    std::vector<int> kept;
    for (size_t i = 0; i < tnodes.size(); ++i) {
      if (i != 0 && tnodes[i].ch.empty() && tnodes[i].posts.size() == 1) {
        directLeaf[i] = true;
      } else {
        remap[i] = static_cast<int>(kept.size());
        kept.push_back(static_cast<int>(i));
      }
    }

    std::vector<uint8_t> trieNodesBuf;
    std::vector<uint32_t> edgeTargets;
    std::vector<uint8_t> edgeKeys;
    std::vector<uint32_t> postsFlat;
    for (int oldIdx : kept) {
      const uint32_t cs = static_cast<uint32_t>(edgeTargets.size());
      for (const auto &[b, childOld] : tnodes[oldIdx].ch) {
        edgeTargets.push_back(directLeaf[childOld] ? (kTrieLeafBit | tnodes[childOld].posts[0])
                                                   : static_cast<uint32_t>(remap[childOld]));
        edgeKeys.push_back(b);
      }
      const uint32_t ps = static_cast<uint32_t>(postsFlat.size());
      for (uint32_t p : tnodes[oldIdx].posts) postsFlat.push_back(p);
      appendU32(trieNodesBuf, cs);
      appendU32(trieNodesBuf, ps);
      appendU16(trieNodesBuf, static_cast<uint16_t>(tnodes[oldIdx].ch.size()));
      appendU16(trieNodesBuf, static_cast<uint16_t>(tnodes[oldIdx].posts.size()));
    }

    std::vector<uint8_t> trieSec;
    appendU32(trieSec, static_cast<uint32_t>(kept.size()));
    appendU32(trieSec, static_cast<uint32_t>(edgeTargets.size()));
    appendU32(trieSec, 0);
    appendU32(trieSec, 0);
    trieSec.insert(trieSec.end(), trieNodesBuf.begin(), trieNodesBuf.end());
    for (uint32_t t : edgeTargets) appendU32(trieSec, t);
    trieSec.insert(trieSec.end(), edgeKeys.begin(), edgeKeys.end());

    std::vector<uint8_t> postSec;
    for (uint32_t p : postsFlat) appendU32(postSec, p);

    std::vector<uint8_t> strpSec(strp.begin(), strp.end());

    // 2. CONN
    const uint32_t wordsPerRow = (kPosCount + 63) / 64;
    const uint32_t blocksPerRow = (wordsPerRow + 3) / 4;
    std::vector<int16_t> rowMode(kPosCount, 2048);
    std::vector<uint32_t> rowValStart(kPosCount, 0);
    std::vector<uint16_t> rowBlockRank;
    std::vector<uint64_t> bitWords;
    std::vector<uint8_t> nonModeVals;
    for (uint32_t r = 0; r < kPosCount; ++r) {
      rowValStart[r] = static_cast<uint32_t>(nonModeVals.size());
      uint16_t cnt = 0;
      rowBlockRank.push_back(0);
      uint64_t w = 0;
      for (uint32_t c = 0; c < kPosCount; ++c) {
        int16_t v = conn_[r * kPosCount + c];
        if (v != rowMode[r]) {
          w |= (1ull << c);
          nonModeVals.push_back(v >= 29000 ? kConnInvalidByte : static_cast<uint8_t>((v + 32) / 64));
          ++cnt;
        }
      }
      bitWords.push_back(w);
    }
    std::vector<uint8_t> connSec;
    appendU32(connSec, kPosCount);
    appendU32(connSec, wordsPerRow);
    appendU32(connSec, blocksPerRow);
    appendU32(connSec, static_cast<uint32_t>(nonModeVals.size()));
    appendU32(connSec, 64);
    appendU32(connSec, 0);
    appendU32(connSec, 0);
    appendU32(connSec, 0);
    for (int16_t m : rowMode) appendI16(connSec, m);
    for (uint32_t s : rowValStart) appendU32(connSec, s);
    for (uint16_t rk : rowBlockRank) appendU16(connSec, rk);
    while (connSec.size() % 8 != 0) connSec.push_back(0);
    for (uint64_t w : bitWords) appendU64(connSec, w);
    connSec.insert(connSec.end(), nonModeVals.begin(), nonModeVals.end());

    // 3. BIGR
    std::vector<uint8_t> bigrSec;
    std::vector<uint8_t> bIdx, bTgt;
    uint32_t totalBigr = 0;
    for (const auto &[pid, vec] : bigrams_) {
      auto sorted = vec;
      std::sort(sorted.begin(), sorted.end());
      appendU32(bIdx, pid);
      appendU32(bIdx, totalBigr);
      appendU16(bIdx, static_cast<uint16_t>(sorted.size()));
      appendU16(bIdx, 0);
      for (const auto &[nid, d] : sorted) {
        appendU32(bTgt, nid);
        appendI16(bTgt, d);
        appendU16(bTgt, 0);
      }
      totalBigr += static_cast<uint32_t>(sorted.size());
    }
    appendU32(bigrSec, static_cast<uint32_t>(bigrams_.size()));
    appendU32(bigrSec, totalBigr);
    appendU32(bigrSec, 0);
    appendU32(bigrSec, 0);
    bigrSec.insert(bigrSec.end(), bIdx.begin(), bIdx.end());
    bigrSec.insert(bigrSec.end(), bTgt.begin(), bTgt.end());

    // 4. BNDS
    const uint32_t bitBytes = (kPosCount * kPosCount + 7) / 8;
    std::vector<uint8_t> bndBits(bitBytes, 0);
    for (uint32_t r = 0; r < kPosCount; ++r) {
      for (uint32_t l = 0; l < kPosCount; ++l) {
        if (bnd_[r * kPosCount + l]) {
          uint32_t idx = r * kPosCount + l;
          bndBits[idx >> 3] |= static_cast<uint8_t>(1u << (idx & 7));
        }
      }
    }
    std::vector<uint8_t> bndsSec;
    appendU32(bndsSec, kPosCount);
    appendU32(bndsSec, kPosCount);
    appendU32(bndsSec, kPosCount);
    appendU32(bndsSec, bitBytes);
    for (uint16_t p : prefixPen_) appendU16(bndsSec, p);
    for (uint16_t s : suffixPen_) appendU16(bndsSec, s);
    for (uint16_t i = 0; i < kPosCount; ++i) appendU16(bndsSec, i);
    for (uint16_t i = 0; i < kPosCount; ++i) appendU16(bndsSec, i);
    bndsSec.insert(bndsSec.end(), bndBits.begin(), bndBits.end());

    // 5. SUFX
    std::string sufxPool;
    std::vector<uint8_t> sufxRecs;
    for (const auto &s : suffixes_) {
      uint32_t ro = static_cast<uint32_t>(sufxPool.size());
      sufxPool += s.reading;
      uint32_t so = static_cast<uint32_t>(sufxPool.size());
      sufxPool += s.surface;
      appendU32(sufxRecs, ro);
      appendU32(sufxRecs, so);
      appendU16(sufxRecs, static_cast<uint16_t>(s.reading.size()));
      appendU16(sufxRecs, static_cast<uint16_t>(s.surface.size()));
      appendU16(sufxRecs, s.lid);
      appendU16(sufxRecs, s.rid);
      appendI16(sufxRecs, s.cost);
      appendU16(sufxRecs, 0);
    }
    std::vector<uint8_t> sufxSec;
    appendU32(sufxSec, static_cast<uint32_t>(suffixes_.size()));
    appendU32(sufxSec, static_cast<uint32_t>(sufxPool.size()));
    appendU32(sufxSec, 0);
    appendU32(sufxSec, 0);
    sufxSec.insert(sufxSec.end(), sufxRecs.begin(), sufxRecs.end());
    sufxSec.insert(sufxSec.end(), sufxPool.begin(), sufxPool.end());

    // 6. RCOR
    auto rcorSorted = rcors_;
    std::sort(rcorSorted.begin(), rcorSorted.end(), [](const auto &a, const auto &b) { return a.err < b.err; });
    std::string rcorPool;
    std::vector<uint8_t> rcorRecs;
    for (const auto &rc : rcorSorted) {
      uint32_t eo = static_cast<uint32_t>(rcorPool.size());
      rcorPool += rc.err;
      uint32_t co = static_cast<uint32_t>(rcorPool.size());
      rcorPool += rc.corr;
      uint32_t wo = static_cast<uint32_t>(rcorPool.size());
      rcorPool += rc.word;
      appendU32(rcorRecs, eo);
      appendU32(rcorRecs, co);
      appendU32(rcorRecs, wo);
      appendU16(rcorRecs, static_cast<uint16_t>(rc.err.size()));
      appendU16(rcorRecs, static_cast<uint16_t>(rc.corr.size()));
      appendU16(rcorRecs, static_cast<uint16_t>(rc.word.size()));
      appendU16(rcorRecs, 0);
    }
    std::vector<uint8_t> rcorSec;
    appendU32(rcorSec, static_cast<uint32_t>(rcorSorted.size()));
    appendU32(rcorSec, static_cast<uint32_t>(rcorPool.size()));
    appendU32(rcorSec, 0);
    appendU32(rcorSec, 0);
    rcorSec.insert(rcorSec.end(), rcorRecs.begin(), rcorRecs.end());
    rcorSec.insert(rcorSec.end(), rcorPool.begin(), rcorPool.end());

    // 7. SKNJ
    auto skR = sknjReadings_;
    std::sort(skR.begin(), skR.end());
    auto skV = sknjVariants_;
    std::sort(skV.begin(), skV.end());
    std::string skPool;
    std::vector<uint8_t> skRecs;
    for (const auto &[r, chs] : skR) {
      uint32_t ro = static_cast<uint32_t>(skPool.size());
      skPool += r;
      uint32_t co = static_cast<uint32_t>(skPool.size());
      skPool += chs;
      appendU32(skRecs, ro);
      appendU32(skRecs, co);
      appendU16(skRecs, static_cast<uint16_t>(r.size()));
      appendU16(skRecs, static_cast<uint16_t>(chs.size()));
    }
    for (const auto &[t, d] : skV) {
      uint32_t to = static_cast<uint32_t>(skPool.size());
      skPool += t;
      uint32_t doff = static_cast<uint32_t>(skPool.size());
      skPool += d;
      appendU32(skRecs, to);
      appendU32(skRecs, doff);
      appendU16(skRecs, static_cast<uint16_t>(t.size()));
      appendU16(skRecs, static_cast<uint16_t>(d.size()));
    }
    std::vector<uint8_t> sknjSec;
    appendU32(sknjSec, static_cast<uint32_t>(skR.size()));
    appendU32(sknjSec, static_cast<uint32_t>(skV.size()));
    appendU32(sknjSec, static_cast<uint32_t>(skPool.size()));
    appendU32(sknjSec, 0);
    sknjSec.insert(sknjSec.end(), skRecs.begin(), skRecs.end());
    sknjSec.insert(sknjSec.end(), skPool.begin(), skPool.end());

    // 8. SYMB
    auto syms = symbols_;
    std::sort(syms.begin(), syms.end(), [](const auto &a, const auto &b) {
      if (a.reading != b.reading) return a.reading < b.reading;
      return a.kind < b.kind;
    });
    std::string symPool;
    std::vector<uint8_t> symRecs;
    for (const auto &s : syms) {
      uint32_t ro = static_cast<uint32_t>(symPool.size());
      symPool += s.reading;
      uint32_t vo = static_cast<uint32_t>(symPool.size());
      symPool += s.val;
      uint32_t doff = static_cast<uint32_t>(symPool.size());
      symPool += s.desc;
      appendU32(symRecs, ro);
      appendU32(symRecs, vo);
      appendU32(symRecs, doff);
      appendU16(symRecs, static_cast<uint16_t>(s.reading.size()));
      appendU16(symRecs, static_cast<uint16_t>(s.val.size()));
      appendU16(symRecs, static_cast<uint16_t>(s.desc.size()));
      symRecs.push_back(s.kind);
      symRecs.push_back(static_cast<uint8_t>(s.cursorOff));
    }
    std::vector<uint8_t> symbSec;
    appendU32(symbSec, static_cast<uint32_t>(syms.size()));
    appendU32(symbSec, static_cast<uint32_t>(symPool.size()));
    appendU32(symbSec, 0);
    appendU32(symbSec, 0);
    symbSec.insert(symbSec.end(), symRecs.begin(), symRecs.end());
    symbSec.insert(symbSec.end(), symPool.begin(), symPool.end());

    // 9. USRP
    std::vector<uint8_t> usrpSec;
    appendU32(usrpSec, static_cast<uint32_t>(userPos_.size()));
    appendU32(usrpSec, 0);
    appendU32(usrpSec, 0);
    appendU32(usrpSec, 0);
    for (const auto &u : userPos_) {
      appendU16(usrpSec, u.posType);
      appendU16(usrpSec, u.lid);
      appendU16(usrpSec, u.rid);
      appendI16(usrpSec, u.cost);
    }

    struct Sec {
      const char *tag;
      std::vector<uint8_t> data;
      uint32_t count;
    };
    std::vector<Sec> secs = {
        {"TRIE", std::move(trieSec), static_cast<uint32_t>(kept.size())},
        {"POST", std::move(postSec), static_cast<uint32_t>(postsFlat.size())},
        {"ENTR", std::move(entrSec), static_cast<uint32_t>(entries_.size())},
        {"STRP", std::move(strpSec), static_cast<uint32_t>(strp.size())},
        {"CONN", std::move(connSec), kPosCount},
        {"BIGR", std::move(bigrSec), totalBigr},
        {"BNDS", std::move(bndsSec), kPosCount},
        {"SUFX", std::move(sufxSec), static_cast<uint32_t>(suffixes_.size())},
        {"RCOR", std::move(rcorSec), static_cast<uint32_t>(rcorSorted.size())},
        {"SKNJ", std::move(sknjSec), static_cast<uint32_t>(skR.size())},
        {"SYMB", std::move(symbSec), static_cast<uint32_t>(syms.size())},
        {"USRP", std::move(usrpSec), static_cast<uint32_t>(userPos_.size())},
    };

    const uint32_t hdrSize = 24;
    const uint32_t tblSize = static_cast<uint32_t>(secs.size() * 16);
    uint32_t cur = hdrSize + tblSize;
    if (cur % 8) cur += 8 - (cur % 8);
    const uint32_t tablePad = cur - (hdrSize + tblSize);

    std::vector<uint8_t> descs;
    std::vector<uint8_t> payload;
    for (const auto &s : secs) {
      while (cur % 8 != 0) {
        payload.push_back(0);
        ++cur;
      }
      descs.insert(descs.end(), s.tag, s.tag + 4);
      appendU32(descs, cur);
      appendU32(descs, static_cast<uint32_t>(s.data.size()));
      appendU32(descs, s.count);
      payload.insert(payload.end(), s.data.begin(), s.data.end());
      cur += static_cast<uint32_t>(s.data.size());
    }

    std::vector<uint8_t> file;
    file.insert(file.end(), {'S', 'B', 'J', 'A'});
    appendU32(file, kJaDictVersion);
    appendU32(file, 0);
    appendU32(file, cur);
    appendU32(file, 0);  // crc placeholder
    appendU32(file, static_cast<uint32_t>(secs.size()));
    file.insert(file.end(), descs.begin(), descs.end());
    file.insert(file.end(), tablePad, 0);
    file.insert(file.end(), payload.begin(), payload.end());
    const uint32_t crc = crc32(file.data(), file.size());
    std::memcpy(file.data() + 16, &crc, 4);
    return file;
  }

 private:
  struct E {
    std::string reading, surface;
    uint16_t lid, rid;
    int16_t cost;
  };
  struct RC {
    std::string err, corr, word;
  };
  struct Sym {
    std::string reading, val, desc;
    uint8_t kind;
    int8_t cursorOff;
  };
  std::vector<E> entries_;
  std::vector<int16_t> conn_;
  std::vector<uint16_t> prefixPen_, suffixPen_;
  std::vector<bool> bnd_;
  std::map<uint32_t, std::vector<std::pair<uint32_t, int16_t>>> bigrams_;
  std::vector<E> suffixes_;
  std::vector<RC> rcors_;
  std::vector<std::pair<std::string, std::string>> sknjReadings_, sknjVariants_;
  std::vector<Sym> symbols_;
  std::vector<UsrpEntry> userPos_;
};

std::vector<uint8_t> buildStandardFixture() {
  MiniJaDictBuilder b;
  b.addEntry("わたし", "私", 1, 1, 3000);
  b.addEntry("わたし", "渡し", 1, 1, 5200);
  b.addEntry("わた", "綿", 1, 1, 4500);
  b.addEntry("し", "市", 1, 1, 4800);
  b.addEntry("しは", "支配", 1, 1, 6000);
  b.addEntry("は", "は", 2, 2, 1200);
  b.addEntry("が", "が", 2, 2, 1200);
  b.addEntry("を", "を", 2, 2, 1200);
  b.addEntry("がくせい", "学生", 1, 1, 2800);
  b.addEntry("です", "です", 3, 3, 1500);
  b.addEntry("にほんご", "日本語", 1, 1, 2600);
  b.addEntry("にほんご", "にほんご", 1, 1, 5500);
  b.addEntry("にほん", "日本", 5, 5, 2400);
  b.addEntry("ご", "語", 1, 1, 4000);
  b.addEntry("ご", "後", 1, 1, 4500);
  b.addEntry("とうきょう", "東京", 5, 5, 2500);
  b.addEntry("ありがと", "ありがと", 1, 1, 4800);
  b.addEntry("ありがとう", "ありがとう", 1, 1, 2200);
  b.addEntry("ありがとうございます", "ありがとうございます", 1, 1, 2400);
  b.addEntry("かめら", "カメラ", 1, 1, 3200);
  b.addEntry("はし", "橋", 1, 1, 3500);
  b.addEntry("はし", "箸", 1, 1, 3600);
  b.addEntry("わたる", "渡る", 4, 4, 3000);
  b.addEntry("たべる", "食べる", 4, 4, 3000);
  b.addEntry("きねん", "記念", 1, 1, 3100);
  b.addEntry("きんえん", "禁煙", 1, 1, 3100);
  b.addEntry("かっこ", "括弧", 1, 1, 4000);

  // Bigram: 橋 (id 20) -> 渡る (id 22)
  b.addBigram(20, 22, -1200);
  b.addSuffix("は", "は", 2, 2, 100);
  b.addSuffix("です", "です", 3, 3, 150);
  b.addSuffix("。", "。", 3, 3, 50);
  b.addReadingCorrection("ふいんき", "ふんいき", "雰囲気");
  b.addSingleKanji("あ", "亜阿愛");
  b.addVariant("阿", "唖の異体字");
  b.addSymbol("かっこ", "「」", "鉤括弧", 0, -1);
  b.addSymbol("にこ", "(^_^)", "顔文字", 1, 0);
  b.addSymbol("えがお", "😊", "絵文字", 2, 0);
  return b.build();
}

void typeAscii(Engine &e, std::string_view s) {
  for (char c : s) {
    Key k;
    k.sym = static_cast<unsigned char>(c);
    if (c >= 'A' && c <= 'Z') k.mods = mod::Shift;
    e.key(k);
  }
}

struct TempDir {
  fs::path path;
  explicit TempDir(const char *tag) {
    path = fs::temp_directory_path() / (std::string("sebtype_ja_test_") + tag + "_" + std::to_string(::rand()));
    fs::remove_all(path);
    fs::create_directories(path);
  }
  ~TempDir() {
    std::error_code ec;
    fs::remove_all(path, ec);
  }
};

// Minimal protobuf encoder helpers for creating synthetic Mozc user_dictionary.db / config1.db fixtures
void pbVarint(std::string &out, uint64_t v) {
  do {
    uint8_t c = static_cast<uint8_t>(v & 0x7Fu);
    v >>= 7;
    if (v) c |= 0x80u;
    out.push_back(static_cast<char>(c));
  } while (v);
}
void pbVarintField(std::string &out, uint32_t num, uint64_t v) {
  pbVarint(out, (static_cast<uint64_t>(num) << 3) | 0);
  pbVarint(out, v);
}
void pbBytesField(std::string &out, uint32_t num, std::string_view v) {
  pbVarint(out, (static_cast<uint64_t>(num) << 3) | 2);
  pbVarint(out, v.size());
  out.append(v);
}

}  // namespace

// --- 1. JaDict Binary Format & Bounds Checks ---

TEST(JaDictTest, LoadsValidFixtureAndVerifiesAllSections) {
  auto bytes = buildStandardFixture();
  JaDict dict;
  ASSERT_TRUE(dict.openBuffer(bytes));
  EXPECT_TRUE(dict.valid());
  EXPECT_TRUE(dict.verifyChecksum());
  EXPECT_EQ(dict.posCount(), 6u);
  EXPECT_EQ(dict.connCost(1, 2), 128);
  EXPECT_EQ(dict.connCost(1, 3), 192);
  EXPECT_EQ(dict.connCost(3, 3), 2048);  // row mode
  EXPECT_EQ(dict.prefixPenalty(2), 3000);
  EXPECT_FALSE(dict.isBunsetsuBoundary(1, 2));
  EXPECT_TRUE(dict.isBunsetsuBoundary(2, 1));
  EXPECT_EQ(dict.bigramDelta(20, 22), -1200);
  EXPECT_EQ(dict.bigramDelta(20, 23), 0);
  EXPECT_EQ(dict.lookupSingleKanji("あ"), "亜阿愛");
  EXPECT_EQ(dict.lookupVariantDesc("阿"), "唖の異体字");
  auto syms = dict.lookupSymbols("かっこ");
  ASSERT_EQ(syms.size(), 1u);
  EXPECT_EQ(syms[0].value, "「」");
  EXPECT_EQ(syms[0].cursorOffset, -1);
  auto rcors = dict.lookupReadingCorrections("ふいんき");
  ASSERT_EQ(rcors.size(), 1u);
  EXPECT_EQ(rcors[0].word, "雰囲気");
  dict.warm();  // no-crash page touch
}

TEST(JaDictTest, RejectsCorruptedAndTruncatedBuffers) {
  auto bytes = buildStandardFixture();
  JaDict dict;

  // Wrong magic
  auto badMagic = bytes;
  badMagic[0] = 'X';
  EXPECT_FALSE(dict.openBuffer(badMagic));

  // Wrong version
  auto badVer = bytes;
  badVer[4] = 99;
  EXPECT_FALSE(dict.openBuffer(badVer));

  // Corrupted payload -> CRC mismatch
  auto badCrc = bytes;
  badCrc.back() ^= 0xFF;
  EXPECT_FALSE(dict.openBuffer(badCrc));

  // Truncated file
  auto trunc = bytes;
  trunc.resize(bytes.size() / 2);
  EXPECT_FALSE(dict.openBuffer(trunc));
}

TEST(JaDictTest, OpensSubrangeWithNonZeroOffset) {
  TempDir tmp("mmap_off");
  auto dictBytes = buildStandardFixture();
  const fs::path apk = tmp.path / "fake.apk";
  {
    std::ofstream f(apk, std::ios::binary);
    std::string prefix(4112, 'Z');  // non-page-aligned offset!
    std::string suffix(128, 'Y');
    f.write(prefix.data(), static_cast<std::streamsize>(prefix.size()));
    f.write(reinterpret_cast<const char *>(dictBytes.data()), static_cast<std::streamsize>(dictBytes.size()));
    f.write(suffix.data(), static_cast<std::streamsize>(suffix.size()));
  }
  JaDict dict;
  ASSERT_TRUE(dict.openFile(apk.string(), 4112, static_cast<int64_t>(dictBytes.size())));
  EXPECT_TRUE(dict.valid());
  EXPECT_EQ(dict.connCost(1, 2), 128);
}

// --- 2. Romaji FSM Edge Cases ---

TEST(JaRomajiTest, HandlesNDisambiguationSokuonAndSmallKana) {
  RomajiTable tbl;
  tbl.loadBuiltin(/*touch=*/false);
  RomajiBuffer buf;
  buf.init(&tbl, false);

  auto run = [&](std::string_view keys) {
    buf.clear();
    for (char c : keys) buf.insertChar(static_cast<unsigned char>(c));
    buf.finalizePending();
    return buf.reading(true);
  };

  // n / nn / n' / xn / n+consonant / n+vowel / trailing n
  EXPECT_EQ(run("kin'en"), "きんえん");
  EXPECT_EQ(run("kinnen"), "きんえん");
  EXPECT_EQ(run("kinen"), "きねん");
  EXPECT_EQ(run("kanji"), "かんじ");
  EXPECT_EQ(run("nihon"), "にほん");
  EXPECT_EQ(run("nyan"), "にゃん");

  // Sokuon & tch & www
  EXPECT_EQ(run("kitte"), "きって");
  EXPECT_EQ(run("matcha"), "まっちゃ");
  EXPECT_EQ(run("www"), "wっw");
  EXPECT_EQ(run("wwww"), "wwっw");

  // Kunrei & Hepburn & small kana & z-shortcuts
  EXPECT_EQ(run("si"), "し");
  EXPECT_EQ(run("shi"), "し");
  EXPECT_EQ(run("ti"), "ち");
  EXPECT_EQ(run("chi"), "ち");
  EXPECT_EQ(run("tu"), "つ");
  EXPECT_EQ(run("tsu"), "つ");
  EXPECT_EQ(run("la"), "ぁ");
  EXPECT_EQ(run("xa"), "ぁ");
  EXPECT_EQ(run("ltsu"), "っ");
  EXPECT_EQ(run("xtu"), "っ");
  EXPECT_EQ(run("xka"), "ヵ");
  EXPECT_EQ(run("lke"), "ヶ");
  EXPECT_EQ(run("va"), "ゔぁ");
  EXPECT_EQ(run("thi"), "てぃ");
  EXPECT_EQ(run("z/"), "・");
  EXPECT_EQ(run("z-"), "〜");
  EXPECT_EQ(run("[a]"), "「あ」");
}

TEST(JaRomajiTest, CharacterLevelBackspaceAndLatinRun) {
  RomajiTable tbl;
  tbl.loadBuiltin(false);
  RomajiBuffer buf;
  buf.init(&tbl, false);

  // Typing "kyash" -> "きゃ" + pending "sh"
  for (char c : std::string_view("kyash")) buf.insertChar(c);
  EXPECT_EQ(buf.pending(), "sh");
  // Backspace removes 'h' from pending -> "s"
  EXPECT_TRUE(buf.backspace());
  EXPECT_EQ(buf.pending(), "s");
  // Backspace removes 's' -> pending empty
  EXPECT_TRUE(buf.backspace());
  EXPECT_TRUE(buf.pending().empty());
  EXPECT_EQ(buf.reading(false), "きゃ");
  // Backspace removes single char 'ゃ' (leaving 'き')!
  EXPECT_TRUE(buf.backspace());
  EXPECT_EQ(buf.reading(false), "き");
  // Backspace removes 'き'
  EXPECT_TRUE(buf.backspace());
  EXPECT_TRUE(buf.empty());

  // Shift+letter Latin run on PC
  buf.clear();
  buf.insertChar('G', /*shiftHeld=*/true);
  for (char c : std::string_view("oogle")) buf.insertChar(c, false);
  EXPECT_TRUE(buf.inLatinRun());
  EXPECT_EQ(buf.displayText(), "Google");
}

TEST(JaRomajiTest, ModeTransformsAndCaseCycle) {
  EXPECT_EQ(RomajiBuffer::toHiragana("カタカナ"), "かたかな");
  EXPECT_EQ(RomajiBuffer::toFullKatakana("にほんご"), "ニホンゴ");
  EXPECT_EQ(RomajiBuffer::toHalfWidth("がぎぐ", "gagigu"), "ｶﾞｷﾞｸﾞ");
  EXPECT_EQ(RomajiBuffer::toFullAlnum("nihongo", 0), "ｎｉｈｏｎｇｏ");
  EXPECT_EQ(RomajiBuffer::toFullAlnum("nihongo", 1), "ＮＩＨＯＮＧＯ");
  EXPECT_EQ(RomajiBuffer::toFullAlnum("nihongo", 2), "Ｎｉｈｏｎｇｏ");
  EXPECT_EQ(RomajiBuffer::toHalfAlnum("nihongo", 0), "nihongo");
  EXPECT_EQ(RomajiBuffer::toHalfAlnum("nihongo", 1), "NIHONGO");
  EXPECT_EQ(RomajiBuffer::toHalfAlnum("nihongo", 2), "Nihongo");
}

// --- 3. JaLattice Conversion, Bunsetsu, Resize, Prediction & Typo Recovery ---

TEST(JaLatticeTest, BunsetsuSegmentationResizeAndPrediction) {
  JaDict dict;
  ASSERT_TRUE(dict.openBuffer(buildStandardFixture()));
  JaLattice lat;
  lat.init(&dict, false);

  // Multi-bunsetsu sentence: わたしはがくせいです -> 私は | 学生です
  auto res = lat.convert("わたしはがくせいです", nullptr, true);
  ASSERT_EQ(res.segments.size(), 2u);
  EXPECT_EQ(res.segments[0].surface, "私は");
  EXPECT_EQ(res.segments[1].surface, "学生です");

  // Segment resize: shrink first segment "わたしは" (4 chars) by -1 -> "わたし" + "はがくせいです"
  ASSERT_TRUE(lat.resizeSegment(res.segments, 0, -1, "わたしはがくせいです", nullptr, true));
  EXPECT_EQ(res.segments[0].reading, "わたし");
  EXPECT_EQ(res.segments[0].surface, "私");

  // Bigram disambiguation: はしをわたる -> 橋を渡る (bigram boosts 橋 -> 渡る)
  auto bres = lat.convert("はしをわたる", nullptr, true);
  std::string joined;
  for (const auto &s : bres.segments) joined += s.surface;
  EXPECT_EQ(joined, "橋を渡る");

  // Reading correction: ふいんき -> 雰囲気
  auto rres = lat.convert("ふいんき", nullptr, true);
  ASSERT_EQ(rres.segments.size(), 1u);
  EXPECT_EQ(rres.segments[0].surface, "雰囲気");

  // Pass 2 typo recovery: transposed にほごん -> 日本語
  auto tres = lat.convert("にほごん", nullptr, true);
  ASSERT_FALSE(tres.segments.empty());
  EXPECT_EQ(tres.segments[0].surface, "日本語");

  // Prefix prediction: ありがと -> includes ありがとう & ありがとうございます
  auto preds = lat.predict("ありがと", "arigato", nullptr, true, 10);
  bool sawArigatou = false, sawGozaimasu = false;
  for (const auto &p : preds) {
    if (p.text == "ありがとう") sawArigatou = true;
    if (p.text == "ありがとうございます") sawGozaimasu = true;
  }
  EXPECT_TRUE(sawArigatou);
  EXPECT_TRUE(sawGozaimasu);
}

// --- 4. JaStore Learning, Incognito, Forget, CRDT Sync, Importer & Mozc Migration ---

TEST(JaStoreTest, LearningIncognitoTombstoneForgetAndSync) {
  TempDir tmp("store");
  int64_t now = 1750000000;
  auto clk = [&]() { return now; };

  JaDict dict;
  ASSERT_TRUE(dict.openBuffer(buildStandardFixture()));

  // Add a My word (must survive forget()) and a synced device file
  {
    std::ofstream f(tmp.path / "ja_my_words.tsv");
    f << "せぶ\tSebType\t固有名詞\tmy app\n";
    f << "はし\t箸\t抑制単語\n";
  }
  fs::create_directories(tmp.path / "ja_learned");
  {
    std::ofstream f(tmp.path / "ja_learned" / "phone.tsv");
    f << JaStore::kHeader << "とうきょう\t東京駅\t2\t" << (now - 100) << "\t0\n";
  }

  JaStore store;
  store.init(tmp.path.string(), "", &dict, clk);

  // Synced pick & My word & suppression active
  EXPECT_TRUE(store.isSuppressed("はし", "箸"));
  auto myMatches = store.lookupExact("せぶ");
  ASSERT_EQ(myMatches.size(), 1u);
  EXPECT_EQ(myMatches[0].surface, "SebType");
  EXPECT_TRUE(myMatches[0].myWord);

  auto syncedMatches = store.lookupExact("とうきょう");
  ASSERT_EQ(syncedMatches.size(), 1u);
  EXPECT_EQ(syncedMatches[0].surface, "東京駅");

  // Incognito learning=false must NOT add anything, while still reading existing history
  store.learn("にほんご", "日本語入力", /*learning=*/false);
  EXPECT_TRUE(store.lookupExact("にほんご").empty());

  // Normal learning=true records & persists across reload
  store.learn("にほんご", "日本語入力", /*learning=*/true);
  store.learnTransition("私", "学生", true);
  store.save();

  JaStore reloaded;
  reloaded.init(tmp.path.string(), "", &dict, clk);
  auto m = reloaded.lookupExact("にほんご");
  ASSERT_EQ(m.size(), 1u);
  EXPECT_EQ(m[0].surface, "日本語入力");
  auto nxt = reloaded.lookupNext("私", 5);
  ASSERT_EQ(nxt.size(), 1u);
  EXPECT_EQ(nxt[0].surface, "学生");

  // Ctrl+Delete tombstone suppresses synced entry
  now += 50;
  EXPECT_TRUE(reloaded.removeLearned("とうきょう", "東京駅"));
  EXPECT_TRUE(reloaded.lookupExact("とうきょう").empty());

  // Forget wipes learned history & writes watermarks so phone.tsv never resurrects, preserving My words!
  now += 50;
  reloaded.forget();
  EXPECT_TRUE(reloaded.forgetError().empty());
  EXPECT_TRUE(reloaded.lookupExact("にほんご").empty());
  EXPECT_TRUE(reloaded.lookupNext("私", 5).empty());

  JaStore afterForget;
  afterForget.init(tmp.path.string(), "", &dict, clk);
  EXPECT_TRUE(afterForget.lookupExact("にほんご").empty());
  EXPECT_TRUE(afterForget.lookupExact("とうきょう").empty());  // phone.tsv suppressed by watermark!
  ASSERT_EQ(afterForget.lookupExact("せぶ").size(), 1u);       // My words preserved!
}

TEST(JaStoreTest, AutoDetectsMozcMsImeAtokAndKotoeriDictionaries) {
  const std::string text =
      "\xEF\xBB\xBF"
      "!Microsoft IME Dictionary Tool\r\n"
      "!!ATOK_TANGO_TEXT_HEADER_1\r\n"
      "# comment\n"
      "せぶたいぷ\tSebType\t固有名詞\tIME\n"
      "カタカナ\t片仮名\t名詞\n"
      "\"ことえり\",\"Kotoeri\",\"普通名詞\"\n"
      "だめ\t駄目\t抑制単語\n";
  auto words = JaStore::parseUserDictText(text);
  ASSERT_EQ(words.size(), 4u);
  EXPECT_EQ(words[0].reading, "せぶたいぷ");
  EXPECT_EQ(words[0].surface, "SebType");
  EXPECT_EQ(words[0].posType, kPosProperNoun);
  EXPECT_EQ(words[1].reading, "かたかな");  // katakana reading normalized to hiragana
  EXPECT_EQ(words[1].surface, "片仮名");
  EXPECT_EQ(words[2].reading, "ことえり");
  EXPECT_EQ(words[2].surface, "Kotoeri");
  EXPECT_EQ(words[3].posType, kPosSuppressionWord);
}

TEST(JaStoreTest, MigratesLegacyMozcDirectoryIdempotently) {
  TempDir tmp("migrate");
  const fs::path mozcDir = tmp.path / "mozc";
  const fs::path userDir = tmp.path / "ja";
  fs::create_directories(mozcDir / "mozc_learned");

  const int64_t now = 1750000000;
  {
    std::ofstream f(mozcDir / "mozc_learned.txt");
    f << "# SebType mozc_learned 1\n"
      << "にほんご\t日本語テスト\t" << (now - 50) << "\n"
      << "ふるい\t古い記憶\t" << (now - 500) << "\n";
  }
  {
    std::ofstream f(mozcDir / "mozc_learned.forgotten");
    f << (now - 200) << "\n";  // suppresses ふるい!
  }
  // Synthetic user_dictionary.db protobuf
  {
    std::string e1;
    pbBytesField(e1, 1, "せぶ");
    pbBytesField(e1, 2, "SebType辞書");
    pbBytesField(e1, 4, "comment");
    pbVarintField(e1, 5, 4);  // PROPER_NOUN
    std::string d1;
    pbBytesField(d1, 3, "SebType");
    pbBytesField(d1, 4, e1);

    std::string e2;
    pbBytesField(e2, 1, "ほか");
    pbBytesField(e2, 2, "他辞書");
    pbVarintField(e2, 5, 1);
    std::string d2;
    pbBytesField(d2, 3, "CustomDict");
    pbBytesField(d2, 4, e2);

    std::string storage;
    pbBytesField(storage, 2, d1);
    pbBytesField(storage, 2, d2);
    std::ofstream f(mozcDir / "user_dictionary.db", std::ios::binary);
    f.write(storage.data(), static_cast<std::streamsize>(storage.size()));
  }
  // Synthetic config1.db with space_character_form = 2 (half-width)
  {
    std::string cfg;
    pbVarintField(cfg, 47, 2);
    std::ofstream f(mozcDir / "config1.db", std::ios::binary);
    f.write(cfg.data(), static_cast<std::streamsize>(cfg.size()));
  }

  JaDict dict;
  ASSERT_TRUE(dict.openBuffer(buildStandardFixture()));
  JaStore store;
  store.init(userDir.string(), mozcDir.string(), &dict, [now]() { return now; });

  EXPECT_TRUE(fs::exists(userDir / "ja_migrated.stamp"));
  ASSERT_TRUE(store.migratedHalfWidthSpace().has_value());
  EXPECT_TRUE(*store.migratedHalfWidthSpace());
  ASSERT_EQ(store.lookupExact("にほんご").size(), 1u);
  EXPECT_EQ(store.lookupExact("にほんご")[0].surface, "日本語テスト");
  EXPECT_TRUE(store.lookupExact("ふるい").empty());  // filtered by forgotten watermark
  ASSERT_EQ(store.lookupExact("せぶ").size(), 1u);
  EXPECT_TRUE(store.lookupExact("せぶ")[0].myWord);
  ASSERT_EQ(store.lookupExact("ほか").size(), 1u);
  EXPECT_FALSE(store.lookupExact("ほか")[0].myWord);
}

// --- 5. Full Engine PC & Touch Tests ---

TEST(JapaneseEngineTest, PcConversionSegmentsResizePartialCommitF6ToF10AndUndo) {
  TempDir tmp("pc_engine");
  const fs::path dictPath = tmp.path / "ja.dict";
  {
    auto bytes = buildStandardFixture();
    std::ofstream f(dictPath, std::ios::binary);
    f.write(reinterpret_cast<const char *>(bytes.data()), static_cast<std::streamsize>(bytes.size()));
  }

  JapanesePaths paths;
  paths.dictFile = dictPath.string();
  paths.userDir = (tmp.path / "user").string();
  paths.touch = false;

  auto eng = makeJapanese(paths);
  ASSERT_TRUE(eng->available());

  // 1. Type sentence -> Space converts to 2 bunsetsu segments
  typeAscii(*eng, "watashihagakuseidesu");
  EXPECT_TRUE(eng->composing());
  EXPECT_EQ(eng->preedit().text(), "わたしはがくせいです");

  eng->key({kSpace});
  auto pre = eng->preedit();
  ASSERT_EQ(pre.segments.size(), 2u);
  EXPECT_EQ(pre.segments[0].text, "私は");
  EXPECT_TRUE(pre.segments[0].highlight);
  EXPECT_EQ(pre.segments[1].text, "学生です");
  EXPECT_FALSE(pre.segments[1].highlight);

  // 2. Partial commit first segment (Ctrl+Down): commits "私は", keeps "学生です"
  eng->key({kDown, mod::Ctrl});
  EXPECT_EQ(eng->takeCommit(), "私は");
  EXPECT_TRUE(eng->composing());
  EXPECT_EQ(eng->preedit().text(), "学生です");

  // 3. Commit remaining segment with Enter, then Ctrl+Backspace undo!
  eng->key({kReturn});
  EXPECT_EQ(eng->takeCommit(), "学生です");
  EXPECT_FALSE(eng->composing());

  // Context mismatch refuses undo
  eng->setContext("別のテキスト", "", false);
  EXPECT_FALSE(eng->key({kBackSpace, mod::Ctrl}));

  // Context matches -> restores preedit & sets deleteBefore = 4 ("学生です")
  eng->setContext("私は学生です", "", false);
  EXPECT_TRUE(eng->key({kBackSpace, mod::Ctrl}));
  EXPECT_EQ(eng->takeEdit().deleteBefore, 4);
  EXPECT_TRUE(eng->composing());
  EXPECT_EQ(eng->preedit().text(), "学生です");

  // One-level deep only: commit again and escape
  eng->key({kEscape});  // cancel conversion -> composition
  EXPECT_EQ(eng->preedit().text(), "がくせいです");
  eng->key({kEscape});  // cancel composition -> empty
  EXPECT_FALSE(eng->composing());

  // 4. F6-F10 transforms
  typeAscii(*eng, "nihongo");
  eng->key({kF7});
  EXPECT_EQ(eng->preedit().text(), "ニホンゴ");
  eng->key({kF8});
  EXPECT_EQ(eng->preedit().text(), "ﾆﾎﾝｺﾞ");
  eng->key({kF9});
  EXPECT_EQ(eng->preedit().text(), "ｎｉｈｏｎｇｏ");
  eng->key({kF9});  // case cycle -> UPPER
  EXPECT_EQ(eng->preedit().text(), "ＮＩＨＯＮＧＯ");
  eng->key({kF10});
  EXPECT_EQ(eng->preedit().text(), "nihongo");
  eng->key({kF6});
  EXPECT_EQ(eng->preedit().text(), "にほんご");
  eng->key({kReturn});
  EXPECT_EQ(eng->takeCommit(), "にほんご");

  // 5. Space settings (full-width default vs halfWidthSpace)
  eng->key({kSpace});
  EXPECT_EQ(eng->takeCommit(), "　");
  eng->key({kSpace, mod::Ctrl});
  EXPECT_EQ(eng->takeCommit(), " ");
  Settings s;
  s.halfWidthSpace = true;
  eng->applySettings(s, true);
  eng->key({kSpace});
  EXPECT_EQ(eng->takeCommit(), " ");
  eng->key({kSpace, mod::Shift});
  EXPECT_EQ(eng->takeCommit(), "　");
}

TEST(JapaneseEngineTest, TouchMixedConversionBracketsZeroQueryAndUndo) {
  TempDir tmp("touch_engine");
  const fs::path dictPath = tmp.path / "ja.dict";
  {
    auto bytes = buildStandardFixture();
    std::ofstream f(dictPath, std::ios::binary);
    f.write(reinterpret_cast<const char *>(bytes.data()), static_cast<std::streamsize>(bytes.size()));
  }

  JapanesePaths paths;
  paths.dictFile = dictPath.string();
  paths.userDir = (tmp.path / "user").string();
  paths.touch = true;

  auto eng = makeJapanese(paths);
  ASSERT_TRUE(eng->available());

  // Type "kakko" -> bracket pair "「」" is offered with cursorOffset = -1
  typeAscii(*eng, "kakko");
  auto cands = eng->candidates(20);
  int bracketIdx = -1;
  for (int i = 0; i < static_cast<int>(cands.size()); ++i) {
    if (cands[i].text == "「」") bracketIdx = i;
  }
  ASSERT_GE(bracketIdx, 0);
  eng->selectAt(bracketIdx);
  EXPECT_EQ(eng->takeCommit(), "「」");
  EXPECT_EQ(eng->takeEdit().cursor, -1);

  // Immediately after commit, zero-query next words are populated from SUFX
  auto nexts = eng->candidates(10);
  EXPECT_FALSE(nexts.empty());

  // Undo restores composition and splits deletion around the bracket caret (1 before, 1 after)
  EXPECT_TRUE(eng->undo());
  const Edit undoEdit = eng->takeEdit();
  EXPECT_EQ(undoEdit.deleteBefore, 1);
  EXPECT_EQ(undoEdit.deleteAfter, 1);
  EXPECT_TRUE(eng->composing());
  EXPECT_EQ(eng->preedit().text(), "かっこ");

  // flushInput commits raw ASCII "kakko"
  eng->flushInput();
  EXPECT_EQ(eng->takeCommit(), "kakko");
  EXPECT_FALSE(eng->composing());

  // Password field types raw ASCII directly
  eng->setField(Field::Password);
  typeAscii(*eng, "a1!");
  EXPECT_EQ(eng->takeCommit(), "a1!");
}

TEST(JapaneseEngineTest, PcSegmentNavigationResizeF2PredictionAndCtrlDelete) {
  TempDir tmp("pc_extra");
  const fs::path dictPath = tmp.path / "ja.dict";
  {
    auto bytes = buildStandardFixture();
    std::ofstream f(dictPath, std::ios::binary);
    f.write(reinterpret_cast<const char *>(bytes.data()), static_cast<std::streamsize>(bytes.size()));
  }

  JapanesePaths paths;
  paths.dictFile = dictPath.string();
  paths.userDir = (tmp.path / "user").string();
  paths.touch = false;

  auto eng = makeJapanese(paths);
  ASSERT_TRUE(eng->available());

  // 1. Segment navigation (Right / Left) and resize (Shift+Left)
  typeAscii(*eng, "watashihagakuseidesu");
  eng->key({kSpace});
  ASSERT_EQ(eng->preedit().segments.size(), 2u);
  EXPECT_TRUE(eng->preedit().segments[0].highlight);
  eng->key({kRight});
  EXPECT_TRUE(eng->preedit().segments[1].highlight);
  eng->key({kLeft});
  EXPECT_TRUE(eng->preedit().segments[0].highlight);
  eng->key({kLeft, mod::Shift});  // shrink "わたしは" -> "わたし"
  EXPECT_EQ(eng->preedit().segments[0].text, "私");
  eng->key({kEscape});
  eng->key({kEscape});

  // 2. First Space opens numbered candidate window at #1; second Space advances to #2 ("渡し"); F2 ignores history
  typeAscii(*eng, "watashi");
  eng->key({kSpace});
  EXPECT_EQ(eng->preedit().text(), "私");
  {
    const Page p1 = eng->page();
    ASSERT_FALSE(p1.empty());
    EXPECT_EQ(p1.cursor, 0);
    ASSERT_FALSE(p1.labels.empty());
    EXPECT_EQ(p1.labels[0], "1. ");
    EXPECT_EQ(p1.items[0].text, "私");
  }
  eng->key({kSpace});  // second Space advances to #2
  EXPECT_FALSE(eng->page().empty());
  EXPECT_EQ(eng->page().cursor, 1);
  EXPECT_EQ(eng->preedit().text(), "渡し");
  eng->key({kReturn});
  EXPECT_EQ(eng->takeCommit(), "渡し");

  // Space now prefers learned "渡し"
  typeAscii(*eng, "watashi");
  eng->key({kSpace});
  EXPECT_EQ(eng->preedit().text(), "渡し");
  eng->key({kEscape});
  // F2 ignores history and returns dictionary 1-best "私"
  eng->key({kF2});
  EXPECT_EQ(eng->preedit().text(), "私");
  eng->key({kEscape});

  // 3. Tab prediction mode + Ctrl+Delete removes learned "渡し"
  eng->key({kTab});
  ASSERT_FALSE(eng->page().empty());
  EXPECT_EQ(eng->page().items[0].text, "渡し");
  EXPECT_TRUE(eng->page().items[0].learned);
  eng->key({kDelete, mod::Ctrl});
  eng->key({kEscape});
  eng->key({kSpace});
  EXPECT_EQ(eng->preedit().text(), "私");
  eng->key({kEscape});
  eng->key({kEscape});

  // 4. Shift+letter Latin run on PC
  eng->key({'G', mod::Shift});
  typeAscii(*eng, "oogle");
  EXPECT_EQ(eng->preedit().text(), "Google");
  eng->key({kReturn});
  EXPECT_EQ(eng->takeCommit(), "Google");
}

TEST(JaDictTest, OpensUnalignedOffsetSubrangeSafely) {
  TempDir tmp("mmap_unaligned");
  auto dictBytes = buildStandardFixture();
  const fs::path apk = tmp.path / "unaligned.apk";
  {
    std::ofstream f(apk, std::ios::binary);
    std::string prefix(4, 'X');  // 4-byte offset (not 8-byte aligned!)
    f.write(prefix.data(), static_cast<std::streamsize>(prefix.size()));
    f.write(reinterpret_cast<const char *>(dictBytes.data()), static_cast<std::streamsize>(dictBytes.size()));
  }
  JaDict dict;
  ASSERT_TRUE(dict.openFile(apk.string(), 4, static_cast<int64_t>(dictBytes.size())));
  EXPECT_TRUE(dict.valid());
  EXPECT_EQ(dict.connCost(1, 2), 128);
  EXPECT_EQ(dict.connCost(3, 3), 2048);
}

TEST(JaStoreTest, DecodesUtf16AndShiftJisUserDictionaries) {
  // UTF-16 LE with BOM: "せぶ\tSebType\t名詞\n"
  const std::u16string u16 = u"!Microsoft IME Dictionary Tool\r\nせぶ\tSebType\t名詞\r\n";
  std::string utf16Le = "\xFF\xFE";
  std::string utf16Be = "\xFE\xFF";
  for (char16_t ch : u16) {
    utf16Le.push_back(static_cast<char>(ch & 0xFF));
    utf16Le.push_back(static_cast<char>((ch >> 8) & 0xFF));
    utf16Be.push_back(static_cast<char>((ch >> 8) & 0xFF));
    utf16Be.push_back(static_cast<char>(ch & 0xFF));
  }
  auto wLe = JaStore::parseUserDictText(utf16Le);
  ASSERT_EQ(wLe.size(), 1u);
  EXPECT_EQ(wLe[0].reading, "せぶ");
  EXPECT_EQ(wLe[0].surface, "SebType");

  auto wBe = JaStore::parseUserDictText(utf16Be);
  ASSERT_EQ(wBe.size(), 1u);
  EXPECT_EQ(wBe[0].reading, "せぶ");
  EXPECT_EQ(wBe[0].surface, "SebType");

  // Shift-JIS / CP932: "!!ATOK_TANGO_TEXT_HEADER_1\r\nあいう\tテスト\t名詞\r\n"
  // Shift-JIS bytes: あ=82A0 い=82A2 う=82A4, テ=8365 ス=8358 ト=8367, 名=96BC 詞=8E8C
  const std::string sjis =
      "!!ATOK_TANGO_TEXT_HEADER_1\r\n"
      "\x82\xA0\x82\xA2\x82\xA4\t\x83\x65\x83\x58\x83\x67\t\x96\xBC\x8E\x8C\r\n";
  auto wSjis = JaStore::parseUserDictText(sjis);
  ASSERT_EQ(wSjis.size(), 1u);
  EXPECT_EQ(wSjis[0].reading, "あいう");
  EXPECT_EQ(wSjis[0].surface, "テスト");
  EXPECT_EQ(wSjis[0].posType, kPosNoun);
}

TEST(JaStoreTest, FailedMigrationRetriesAndHalfWidthSpacePersistsAcrossRestart) {
  TempDir tmp("migrate_retry");
  const fs::path mozcDir = tmp.path / "mozc";
  const fs::path userDir = tmp.path / "ja";
  fs::create_directories(mozcDir);
  fs::create_directories(userDir);

  // Obstruct ja_imported with a regular file so custom dictionary migration fails
  {
    std::ofstream block(userDir / "ja_imported");
    block << "obstruction";
  }
  {
    std::string e;
    pbBytesField(e, 1, "ほか");
    pbBytesField(e, 2, "他辞書");
    pbVarintField(e, 5, 1);
    std::string d;
    pbBytesField(d, 3, "CustomDict");
    pbBytesField(d, 4, e);
    std::string storage;
    pbBytesField(storage, 2, d);
    std::ofstream f(mozcDir / "user_dictionary.db", std::ios::binary);
    f.write(storage.data(), static_cast<std::streamsize>(storage.size()));
  }
  {
    std::string cfg;
    pbVarintField(cfg, 47, 2);  // half-width space
    std::ofstream f(mozcDir / "config1.db", std::ios::binary);
    f.write(cfg.data(), static_cast<std::streamsize>(cfg.size()));
  }

  JaDict dict;
  ASSERT_TRUE(dict.openBuffer(buildStandardFixture()));

  // First attempt fails on ja_imported -> MUST NOT write ja_migrated.stamp!
  JaStore first;
  first.init(userDir.string(), mozcDir.string(), &dict);
  EXPECT_FALSE(fs::exists(userDir / "ja_migrated.stamp"));

  // Remove obstruction -> second attempt succeeds and writes stamp + half_width_space!
  fs::remove(userDir / "ja_imported");
  JaStore second;
  second.init(userDir.string(), mozcDir.string(), &dict);
  EXPECT_TRUE(fs::exists(userDir / "ja_migrated.stamp"));
  ASSERT_EQ(second.lookupExact("ほか").size(), 1u);
  ASSERT_TRUE(second.migratedHalfWidthSpace().has_value());
  EXPECT_TRUE(*second.migratedHalfWidthSpace());

  // Third launch (restart after migration): migrated halfWidthSpace MUST still be loaded!
  JaStore third;
  third.init(userDir.string(), mozcDir.string(), &dict);
  ASSERT_TRUE(third.migratedHalfWidthSpace().has_value());
  EXPECT_TRUE(*third.migratedHalfWidthSpace());
}

TEST(JapaneseEngineTest, IncognitoBlocksCtrlDeleteAndPredictionUndoRestoresSelection) {
  TempDir tmp("incog_undo");
  const fs::path dictPath = tmp.path / "ja.dict";
  {
    auto bytes = buildStandardFixture();
    std::ofstream f(dictPath, std::ios::binary);
    f.write(reinterpret_cast<const char *>(bytes.data()), static_cast<std::streamsize>(bytes.size()));
  }
  const fs::path userDir = tmp.path / "user";

  JapanesePaths paths;
  paths.dictFile = dictPath.string();
  paths.userDir = userDir.string();
  paths.touch = false;

  auto eng = makeJapanese(paths);
  ASSERT_TRUE(eng->available());

  // Learn "渡し" for "watashi" and save (clears WAL)
  typeAscii(*eng, "watashi");
  eng->key({kSpace});
  eng->key({kSpace});
  EXPECT_EQ(eng->preedit().text(), "渡し");
  eng->key({kReturn});
  EXPECT_EQ(eng->takeCommit(), "渡し");
  eng->save();
  EXPECT_FALSE(fs::exists(userDir / "ja_learned.wal"));

  // Switch to incognito (learning = false) and try Ctrl+Delete in Prediction -> must be a no-op!
  eng->applySettings(Settings{}, /*learning=*/false);
  typeAscii(*eng, "watashi");
  eng->key({kTab});
  ASSERT_FALSE(eng->page().empty());
  EXPECT_EQ(eng->page().items[0].text, "渡し");
  eng->key({kDelete, mod::Ctrl});
  EXPECT_FALSE(fs::exists(userDir / "ja_learned.wal"));
  EXPECT_EQ(eng->page().items[0].text, "渡し");

  // Commit prediction with Enter, then undo -> selection restored so Enter commits again!
  eng->key({kReturn});
  EXPECT_EQ(eng->takeCommit(), "渡し");
  eng->setContext("渡し", "", false);
  ASSERT_TRUE(eng->key({kBackSpace, mod::Ctrl}));
  EXPECT_EQ(eng->takeEdit().deleteBefore, 2);
  EXPECT_GE(eng->highlighted(), 0);
  eng->key({kReturn});
  EXPECT_EQ(eng->takeCommit(), "渡し");
  EXPECT_FALSE(eng->composing());
}

TEST(JaLatticeTest, TouchPredictPreservesSymbolsWhenManyCandidatesExist) {
  MiniJaDictBuilder b;
  // Add 35 prefix completions under "かっこ..." so the pool exceeds touch's cap of 30
  b.addEntry("かっこ", "括弧", 1, 1, 3000);
  for (int i = 0; i < 35; ++i) {
    // Distinct suffix kana under "かっこ"
    std::string suffix;
    appendUtf8(static_cast<char32_t>(0x3042 + (i % 35)), suffix);
    b.addEntry("かっこ" + suffix, "括弧" + std::to_string(i), 1, 1, static_cast<int16_t>(3100 + i * 10));
  }
  b.addSymbol("かっこ", "「」", "鉤括弧", 0, -1);

  JaDict dict;
  ASSERT_TRUE(dict.openBuffer(b.build()));
  JaLattice lat;
  lat.init(&dict, /*touch=*/true);

  auto preds = lat.predict("かっこ", "kakko", nullptr, true, 30);
  bool foundBracket = false;
  for (const auto &p : preds) {
    if (p.text == "「」" && p.cursorOffset == -1) foundBracket = true;
  }
  EXPECT_TRUE(foundBracket);
}

TEST(JaStoreTest, MigrationPreservesRemoteDeviceFilesWithoutInflatingLocalLearned) {
  TempDir tmp("migrate_remote");
  const fs::path mozcDir = tmp.path / "mozc";
  const fs::path userDir = tmp.path / "ja";
  fs::create_directories(mozcDir / "mozc_learned");

  const int64_t now = 1750000000;
  // Local device forgot at (now - 100); remote device "phone" was forgotten at (now - 500)
  // and has a valid pick at (now - 200) — older than local cutoff, newer than phone cutoff!
  {
    std::ofstream f(mozcDir / "mozc_learned.forgotten");
    f << (now - 100) << "\nphone\t" << (now - 500) << "\n";
  }
  {
    std::ofstream f(mozcDir / "mozc_learned.txt");
    f << "# SebType mozc_learned 1\n"
      << "にほんご\tローカル新\t" << (now - 50) << "\n";
  }
  {
    std::ofstream f(mozcDir / "mozc_learned" / "phone.txt");
    f << "# SebType mozc_learned 1\n"
      << "とうきょう\tリモート有効\t" << (now - 200) << "\n"
      << "ふるい\tリモート古\t" << (now - 600) << "\n";
  }

  JaDict dict;
  ASSERT_TRUE(dict.openBuffer(buildStandardFixture()));
  JaStore store;
  store.init(userDir.string(), mozcDir.string(), &dict, [now]() { return now; });

  // Remote file preserved separately under userDir/mozc_learned/phone.txt, NOT merged into ja_learned.tsv
  EXPECT_TRUE(fs::exists(userDir / "mozc_learned" / "phone.txt"));
  {
    std::ifstream lf(userDir / "ja_learned.tsv");
    std::string localContent((std::istreambuf_iterator<char>(lf)), std::istreambuf_iterator<char>());
    EXPECT_EQ(localContent.find("リモート有効"), std::string::npos);
    EXPECT_NE(localContent.find("ローカル新"), std::string::npos);
  }

  // Reloading applies phone's own cutoff (now - 500), NOT local cutoff (now - 100)!
  JaStore reloaded;
  reloaded.init(userDir.string(), "", &dict, [now]() { return now; });
  ASSERT_EQ(reloaded.lookupExact("とうきょう").size(), 1u);
  EXPECT_EQ(reloaded.lookupExact("とうきょう")[0].surface, "リモート有効");
  EXPECT_TRUE(reloaded.lookupExact("ふるい").empty());
  ASSERT_EQ(reloaded.lookupExact("にほんご").size(), 1u);
  EXPECT_EQ(reloaded.lookupExact("にほんご")[0].surface, "ローカル新");
}

TEST(JaStoreTest, SameSecondLearnAfterForgetIsNotHidden) {
  TempDir tmp("same_sec_forget");
  const int64_t frozen = 1750000000;
  JaDict dict;
  ASSERT_TRUE(dict.openBuffer(buildStandardFixture()));

  JaStore store;
  store.init(tmp.path.string(), "", &dict, [frozen]() { return frozen; });
  store.learn("にほんご", "日本語A", true);
  store.forget();
  EXPECT_TRUE(store.lookupExact("にほんご").empty());

  // Learning again within the EXACT same second as forget() must still be visible and survive reload!
  store.learn("にほんご", "日本語B", true);
  ASSERT_EQ(store.lookupExact("にほんご").size(), 1u);
  EXPECT_EQ(store.lookupExact("にほんご")[0].surface, "日本語B");
  store.save();

  JaStore reloaded;
  reloaded.init(tmp.path.string(), "", &dict, [frozen]() { return frozen; });
  ASSERT_EQ(reloaded.lookupExact("にほんご").size(), 1u);
  EXPECT_EQ(reloaded.lookupExact("にほんご")[0].surface, "日本語B");
}

TEST(JapaneseEngineTest, TouchSpaceEditableConversionResizeAndCancel) {
  TempDir tmp("touch_space_conv");
  const fs::path dictPath = tmp.path / "ja.dict";
  {
    auto bytes = buildStandardFixture();
    std::ofstream f(dictPath, std::ios::binary);
    f.write(reinterpret_cast<const char *>(bytes.data()), static_cast<std::streamsize>(bytes.size()));
  }

  JapanesePaths paths;
  paths.dictFile = dictPath.string();
  paths.userDir = (tmp.path / "user").string();
  paths.touch = true;

  auto eng = makeJapanese(paths);
  ASSERT_TRUE(eng->available());

  // Type multi-bunsetsu sentence -> Space enters editable Conversion state (not immediate commit!)
  typeAscii(*eng, "watashihagakuseidesu");
  eng->key({kSpace});
  EXPECT_TRUE(eng->takeCommit().empty());
  EXPECT_TRUE(eng->composing());
  auto pre = eng->preedit();
  ASSERT_EQ(pre.segments.size(), 2u);
  EXPECT_EQ(pre.segments[0].text, "私は");
  EXPECT_TRUE(pre.segments[0].highlight);
  EXPECT_EQ(eng->highlighted(), 0);

  // VirtualLeft shrinks first segment "わたしは" -> "わたし" ("私")
  eng->key({kLeft});
  EXPECT_EQ(eng->preedit().segments[0].text, "私");

  // Space cycles candidates on focused segment ("私" -> "渡し")
  eng->key({kSpace});
  EXPECT_EQ(eng->preedit().segments[0].text, "渡し");
  EXPECT_EQ(eng->highlighted(), 1);

  // Backspace cancels Conversion back to Composition
  eng->key({kBackSpace});
  EXPECT_EQ(eng->preedit().text(), "わたしはがくせいです");
  EXPECT_EQ(eng->highlighted(), -1);

  // Space + Enter commits full conversion cleanly
  eng->key({kSpace});
  eng->key({kReturn});
  EXPECT_EQ(eng->takeCommit(), "私は学生です");
  EXPECT_FALSE(eng->composing());
}

TEST(JapaneseEngineTest, ConversionCtrlDeleteUndoRollbackPredictionF10AndPartialUndo) {
  TempDir tmp("conv_ctrl_del_undo");
  const fs::path dictPath = tmp.path / "ja.dict";
  {
    auto bytes = buildStandardFixture();
    std::ofstream f(dictPath, std::ios::binary);
    f.write(reinterpret_cast<const char *>(bytes.data()), static_cast<std::streamsize>(bytes.size()));
  }

  JapanesePaths paths;
  paths.dictFile = dictPath.string();
  paths.userDir = (tmp.path / "user").string();
  paths.touch = false;

  auto eng = makeJapanese(paths);
  ASSERT_TRUE(eng->available());

  // 1. Undo rolls back newly learned pick so it doesn't stay promoted at #1
  typeAscii(*eng, "watashi");
  eng->key({kSpace});
  eng->key({kSpace});  // selects "渡し"
  EXPECT_EQ(eng->preedit().text(), "渡し");
  eng->key({kReturn});
  EXPECT_EQ(eng->takeCommit(), "渡し");
  eng->setContext("渡し", "", false);
  ASSERT_TRUE(eng->key({kBackSpace, mod::Ctrl}));
  EXPECT_EQ(eng->takeEdit().deleteBefore, 2);
  eng->key({kEscape});
  eng->key({kEscape});

  // Next conversion of "watashi" must still default to "私", NOT undone "渡し"!
  typeAscii(*eng, "watashi");
  eng->key({kSpace});
  EXPECT_EQ(eng->preedit().text(), "私");
  eng->key({kSpace});  // actually commit "渡し" (without undo)
  eng->key({kReturn});
  EXPECT_EQ(eng->takeCommit(), "渡し");

  // 2. Ctrl+Delete in Conversion clears old seg.surface so Enter commits "私" (not deleted "渡し")
  typeAscii(*eng, "watashi");
  eng->key({kSpace});
  EXPECT_EQ(eng->preedit().text(), "渡し");
  eng->key({kDelete, mod::Ctrl});
  EXPECT_EQ(eng->preedit().text(), "私");
  eng->key({kReturn});
  EXPECT_EQ(eng->takeCommit(), "私");

  // 3. PC Prediction state supports F10 / mode transforms directly (nihongo -> Tab -> F10 -> "nihongo")
  typeAscii(*eng, "nihongo");
  eng->key({kTab});
  eng->key({kF10});
  EXPECT_EQ(eng->preedit().text(), "nihongo");
  eng->key({kReturn});
  EXPECT_EQ(eng->takeCommit(), "nihongo");

  // 4. Partial first-segment commit (Ctrl+Down) preserves pre-commit undo snapshot!
  typeAscii(*eng, "watashihagakuseidesu");
  eng->key({kSpace});
  ASSERT_EQ(eng->preedit().segments.size(), 2u);
  eng->key({kDown, mod::Ctrl});
  EXPECT_EQ(eng->takeCommit(), "私は");
  EXPECT_EQ(eng->preedit().text(), "学生です");
  ASSERT_TRUE(eng->undo());
  EXPECT_EQ(eng->takeEdit().deleteBefore, 2);
  ASSERT_EQ(eng->preedit().segments.size(), 2u);
  EXPECT_EQ(eng->preedit().text(), "私は学生です");
}

// P2.7: Very long (440-char) input + Space must still enter Conversion via guaranteed Viterbi 1-best fallback.
TEST(JapaneseEngineTest, Long440CharInputStillEntersConversion) {
  TempDir tmp("long440");
  const fs::path dictPath = tmp.path / "ja.dict";
  {
    auto bytes = buildStandardFixture();
    std::ofstream f(dictPath, std::ios::binary);
    f.write(reinterpret_cast<const char *>(bytes.data()), static_cast<std::streamsize>(bytes.size()));
  }

  JapanesePaths paths;
  paths.dictFile = dictPath.string();
  paths.userDir = (tmp.path / "user").string();
  paths.touch = false;

  auto eng = makeJapanese(paths);
  ASSERT_TRUE(eng->available());

  for (int i = 0; i < 440; ++i) typeAscii(*eng, "ka");
  eng->key({kSpace});
  EXPECT_TRUE(eng->composing());
  const Preedit pre = eng->preedit();
  EXPECT_FALSE(pre.segments.empty());
  EXPECT_FALSE(pre.text().empty());
  // Entering Conversion highlights the focused segment (Composition never highlights).
  EXPECT_TRUE(pre.segments[0].highlight);
}

TEST(JaStoreTest, StripsUtf8BomFromLearnedAndForgottenLoaders) {
  const std::string bom = "\xEF\xBB\xBF";
  const auto mozcEntries = JaStore::parseMozcLearnedTxt(bom + "# SebType mozc_learned 1\nにほんご\t日本語\t1700000100\n");
  ASSERT_EQ(mozcEntries.size(), 1u);
  EXPECT_EQ(mozcEntries[0].reading, "にほんご");
  EXPECT_EQ(mozcEntries[0].surface, "日本語");
  EXPECT_EQ(mozcEntries[0].lastTime, 1700000100);

  const auto tsvEntries = JaStore::parseLearnedTsv(bom + "# SebType ja_learned 1\nとうきょう\t東京\t3\t1700000200\t0\n");
  ASSERT_EQ(tsvEntries.size(), 1u);
  EXPECT_EQ(tsvEntries[0].reading, "とうきょう");
  EXPECT_EQ(tsvEntries[0].surface, "東京");
  EXPECT_EQ(tsvEntries[0].commits, 3);

  const auto forgotten = JaStore::parseForgotten(bom + "1700000300\nphone\t1700000250\n");
  EXPECT_EQ(forgotten.here, 1700000300);
  ASSERT_EQ(forgotten.devices.count("phone"), 1u);
  EXPECT_EQ(forgotten.devices.at("phone"), 1700000250);

  // Also verify BOM-prefixed ja_bigrams.tsv, ja_migrated.stamp, and non-ASCII directory paths round-trip cleanly.
  TempDir tmp("bom_utf8");
  const fs::path udir = tmp.path / fs::path(u8"日本語ユーザー");
  fs::create_directories(udir);
  {
    std::ofstream bf(udir / "ja_bigrams.tsv", std::ios::binary);
    bf << bom << "# SebType ja_bigrams 1\n私\t学生\t2\t1700000400\n";
  }
  {
    std::ofstream sf(udir / "ja_migrated.stamp", std::ios::binary);
    sf << bom << "migrated=1\nhalf_width_space=1\n";
  }
  const auto u8dir = udir.u8string();
  const std::string dirStr(reinterpret_cast<const char *>(u8dir.data()), u8dir.size());
  JaStore store;
  store.init(dirStr, "", nullptr, [] { return int64_t{1700000500}; });
  ASSERT_TRUE(store.migratedHalfWidthSpace().has_value());
  EXPECT_TRUE(*store.migratedHalfWidthSpace());
  const auto next = store.lookupNext("私", 5);
  ASSERT_EQ(next.size(), 1u);
  EXPECT_EQ(next[0].surface, "学生");
  EXPECT_EQ(next[0].commits, 2);
}

TEST(JaStoreTest, ReloadPreservesDirtyInMemoryBigrams) {
  TempDir tmp("dirty_bigrams");
  JaStore store;
  store.init(tmp.path.string(), "", nullptr, [] { return int64_t{1700000600}; });
  // Learn a transition without calling save() first.
  store.learnTransition("東京", "駅", true);
  ASSERT_EQ(store.lookupNext("東京", 5).size(), 1u);
  EXPECT_FALSE(fs::exists(tmp.path / "ja_bigrams.tsv"));

  // Calling reload() (e.g. after editing ja_my_words.tsv or sync pull) must flush and preserve the bigram!
  store.reload();
  const auto afterReload = store.lookupNext("東京", 5);
  ASSERT_EQ(afterReload.size(), 1u);
  EXPECT_EQ(afterReload[0].surface, "駅");
  EXPECT_TRUE(fs::exists(tmp.path / "ja_bigrams.tsv"));
}

TEST(JaStoreTest, LegacyMigrationFailsClosedOnUnreadableMozcLearnedTxt) {
  TempDir tmp("fail_closed_mig");
  const fs::path udir = tmp.path / "user";
  const fs::path mdir = tmp.path / "mozc";
  fs::create_directories(mdir);
  // Make mozc_learned.txt unreadable (directory with same name fails readFileToString on every OS/privilege level).
  fs::create_directories(mdir / "mozc_learned.txt");

  JaStore first;
  first.init(udir.string(), mdir.string(), nullptr, [] { return int64_t{1700000700}; });
  EXPECT_FALSE(fs::exists(udir / "ja_migrated.stamp")) << "must NOT write stamp when legacy mozc_learned.txt is unreadable";

  // Once replaced by a readable mozc_learned.txt, retry migrates it and writes the stamp.
  fs::remove_all(mdir / "mozc_learned.txt");
  {
    std::ofstream f(mdir / "mozc_learned.txt", std::ios::binary);
    f << "\xEF\xBB\xBF# SebType mozc_learned 1\nにほんご\t日本語\t1700000650\n";
  }
  JaStore second;
  second.init(udir.string(), mdir.string(), nullptr, [] { return int64_t{1700000700}; });
  EXPECT_TRUE(fs::exists(udir / "ja_migrated.stamp"));
  const auto exact = second.lookupExact("にほんご");
  ASSERT_EQ(exact.size(), 1u);
  EXPECT_EQ(exact[0].surface, "日本語");
}

TEST(JapaneseEngineTest, ClampsPageSizeToOneThroughTen) {
  TempDir tmp("page_clamp");
  const fs::path dictPath = tmp.path / "ja.dict";
  {
    auto bytes = buildStandardFixture();
    std::ofstream f(dictPath, std::ios::binary);
    f.write(reinterpret_cast<const char *>(bytes.data()), static_cast<std::streamsize>(bytes.size()));
  }
  JapanesePaths paths;
  paths.dictFile = dictPath.string();
  paths.userDir = (tmp.path / "user").string();
  paths.touch = false;
  auto eng = makeJapanese(paths);
  ASSERT_TRUE(eng->available());
  EXPECT_EQ(eng->pageSize(), 6);

  Settings s;
  s.pageSize = 25;
  eng->applySettings(s, false);
  EXPECT_EQ(eng->pageSize(), 10);

  s.pageSize = 0;
  eng->applySettings(s, false);
  EXPECT_EQ(eng->pageSize(), 1);

  s.pageSize = 8;
  eng->applySettings(s, false);
  EXPECT_EQ(eng->pageSize(), 8);
}

TEST(JapaneseEngineTest, FailedMigrationShutdownDoesNotCreateEmptyLearnedTsv) {
  TempDir tmp("failed_mig_shutdown");
  const fs::path udir = tmp.path / "user";
  const fs::path mdir = tmp.path / "mozc";
  fs::create_directories(mdir);
  // Obstruct mozc_learned.txt so legacy migration fails closed.
  fs::create_directories(mdir / "mozc_learned.txt");

  {
    auto eng = makeJapanese({"", 0, 0, udir.string(), mdir.string(), false});
    // Destructor calls store_.save(); it must NOT create an empty ja_learned.tsv.
  }
  EXPECT_FALSE(fs::exists(udir / "ja_migrated.stamp"));
  EXPECT_FALSE(fs::exists(udir / "ja_learned.tsv"))
      << "shutdown after failed migration must not create an empty ja_learned.tsv that blocks retry";

  // Once mozc_learned.txt is readable again, the next makeJapanese() migrates it cleanly.
  fs::remove_all(mdir / "mozc_learned.txt");
  {
    std::ofstream f(mdir / "mozc_learned.txt", std::ios::binary);
    f << "# SebType mozc_learned 1\nにほんご\t日本語\t1700000650\n";
  }
  {
    auto eng = makeJapanese({"", 0, 0, udir.string(), mdir.string(), false});
  }
  EXPECT_TRUE(fs::exists(udir / "ja_migrated.stamp"));
  EXPECT_TRUE(fs::exists(udir / "ja_learned.tsv"));

  JaStore verify;
  verify.init(udir.string(), "", nullptr, [] { return int64_t{1700000700}; });
  const auto exact = verify.lookupExact("にほんご");
  ASSERT_EQ(exact.size(), 1u);
  EXPECT_EQ(exact[0].surface, "日本語");
}

TEST(JaStoreTest, ForgetMergesDiskWatermarksAndFailsClosedBeforeDeletingLocalFiles) {
  TempDir tmp("forget_wm_order");
  JaStore store;
  store.init(tmp.path.string(), "", nullptr, [] { return int64_t{1700000900}; });
  store.learn("きしゃ", "汽車", true);
  store.save();
  ASSERT_TRUE(fs::exists(tmp.path / "ja_learned.tsv"));

  // 1. Obstruct ja_learned.forgotten with a directory: forget() must fail closed BEFORE deleting ja_learned.tsv.
  fs::create_directories(tmp.path / "ja_learned.forgotten");
  store.forget();
  EXPECT_FALSE(store.forgetError().empty());
  EXPECT_TRUE(fs::exists(tmp.path / "ja_learned.tsv"))
      << "local learned file must NOT be deleted when ja_learned.forgotten cannot be read/written";
  ASSERT_EQ(store.lookupExact("きしゃ").size(), 1u);

  // 2. Pre-existing disk watermarks (e.g. written by Configurator before /forget:ja) must be merged, not clobbered.
  fs::remove_all(tmp.path / "ja_learned.forgotten");
  {
    std::ofstream f(tmp.path / "ja_learned.forgotten", std::ios::binary);
    f << "0\nphone\t1700000800\ntablet\t1700000750\n";
  }
  store.forget();
  EXPECT_TRUE(store.forgetError().empty());
  EXPECT_FALSE(fs::exists(tmp.path / "ja_learned.tsv"));
  std::ifstream fg(tmp.path / "ja_learned.forgotten", std::ios::binary);
  const std::string content((std::istreambuf_iterator<char>(fg)), std::istreambuf_iterator<char>());
  const auto parsed = JaStore::parseForgotten(content);
  EXPECT_GE(parsed.here, 1700000900);
  ASSERT_TRUE(parsed.devices.count("phone"));
  EXPECT_EQ(parsed.devices.at("phone"), 1700000800);
  ASSERT_TRUE(parsed.devices.count("tablet"));
  EXPECT_EQ(parsed.devices.at("tablet"), 1700000750);
}

TEST(JaStoreTest, ReloadPreservesBigramUndoWhenSaveFails) {
  TempDir tmp("bigram_undo_reload");
  JaStore store;
  store.init(tmp.path.string(), "", nullptr, [] { return int64_t{1700000600}; });
  JaStore::TransitionUndoRecord undo;
  store.learnTransition("東京", "駅", true, &undo);
  store.save();
  ASSERT_TRUE(fs::exists(tmp.path / "ja_bigrams.tsv"));
  ASSERT_EQ(store.lookupNext("東京", 5).size(), 1u);

  // Obstruct ja_bigrams.tsv.tmp with a directory while leaving the stale ja_bigrams.tsv file readable on disk:
  // saveBigrams() fails on rollback and reload, while loadBigrams() would read the stale disk entry if called.
  fs::create_directories(tmp.path / "ja_bigrams.tsv.tmp");
  store.rollbackLearn({}, {undo});
  EXPECT_TRUE(store.lookupNext("東京", 5).empty());

  store.reload();
  EXPECT_TRUE(store.lookupNext("東京", 5).empty())
      << "undone bigram must NOT be resurrected from stale ja_bigrams.tsv when saveBigrams() fails";
}

TEST(JaLatticeTest, KatakanaModePredictPrioritizesExactAndKatakanaCompletions) {
  TempDir tmp("kata_predict");
  MiniJaDictBuilder b;
  b.addEntry("にほんご", "日本語", 1, 1, 2600);
  b.addEntry("わたし", "私", 1, 1, 3000);
  b.addEntry("わたし", "渡し", 1, 1, 5200);
  b.addEntry("かめ", "亀", 1, 1, 3000);
  b.addEntry("かめら", "カメラ", 1, 1, 3000);
  b.addEntry("かめらまん", "カメラマン", 1, 1, 3400);
  b.addEntry("こんぴゅーた", "コンピュータ", 1, 1, 3200);
  b.addEntry("にほん", "日本", 5, 5, 2400);
  b.addEntry("にほん", "ニホン", 1, 1, 4800);
  b.addEntry("にほんざる", "ニホンザル", 1, 1, 6200);

  JaDict dict;
  ASSERT_TRUE(dict.openBuffer(b.build()));
  JaLattice lat;
  lat.init(&dict, /*touch=*/true);

  {
    std::ofstream mw(tmp.path / "ja_my_words.tsv");
    mw << "せぶ\tセブタイプ\t固有名詞\n";
  }
  JaStore store;
  store.init(tmp.path.string(), "", &dict);
  // Learn non-katakana "私" so we verify it does not hijack katakana mode while staying #1 in hiragana mode.
  store.learn("わたし", "私", /*learning=*/true);

  // 1. Regular native word in katakana mode -> exact katakana #1, kanji fallback still present after.
  auto nihongoKata = lat.predict("にほんご", "nihongo", &store, true, 12, /*katakanaMode=*/true);
  ASSERT_FALSE(nihongoKata.empty());
  EXPECT_EQ(nihongoKata[0].text, "ニホンゴ");
  EXPECT_TRUE(std::ranges::any_of(nihongoKata, [](const JaCandidate &c) { return c.text == "日本語"; }));

  // Normal hiragana mode unchanged: kanji #1.
  auto nihongoHira = lat.predict("にほんご", "nihongo", &store, true, 12, /*katakanaMode=*/false);
  ASSERT_FALSE(nihongoHira.empty());
  EXPECT_EQ(nihongoHira[0].text, "日本語");

  // 2. Non-katakana learned word "私" must NOT outrank "ワタシ" in katakana mode, but stays #1 in hiragana mode.
  auto watashiKata = lat.predict("わたし", "watashi", &store, true, 12, /*katakanaMode=*/true);
  ASSERT_FALSE(watashiKata.empty());
  EXPECT_EQ(watashiKata[0].text, "ワタシ");
  auto watashiHira = lat.predict("わたし", "watashi", &store, true, 12, /*katakanaMode=*/false);
  ASSERT_FALSE(watashiHira.empty());
  EXPECT_EQ(watashiHira[0].text, "私");

  // 3. Exact katakana word ("カメラ") ranks #1 ahead of its longer katakana completion ("カメラマン").
  auto kameraKata = lat.predict("かめら", "kamera", &store, true, 12, /*katakanaMode=*/true);
  ASSERT_GE(kameraKata.size(), 2u);
  EXPECT_EQ(kameraKata[0].text, "カメラ");
  EXPECT_EQ(kameraKata[1].text, "カメラマン");

  // 4. Fragment ("コンピュ") allows strong predicted katakana completion ("コンピュータ") to rank #1 ahead of it.
  auto konpyuKata = lat.predict("こんぴゅ", "konpyu", &store, true, 12, /*katakanaMode=*/true);
  ASSERT_GE(konpyuKata.size(), 2u);
  EXPECT_EQ(konpyuKata[0].text, "コンピュータ");
  EXPECT_EQ(konpyuKata[1].text, "コンピュ");

  // 5. Exact katakana ("ニホン") beats rare katakana completion ("ニホンザル").
  auto nihonKata = lat.predict("にほん", "nihon", &store, true, 12, /*katakanaMode=*/true);
  ASSERT_FALSE(nihonKata.empty());
  EXPECT_EQ(nihonKata[0].text, "ニホン");

  // 6. Katakana My-word ("セブタイプ") stays pinned at #1 in katakana mode.
  auto sebuKata = lat.predict("せぶ", "sebu", &store, true, 12, /*katakanaMode=*/true);
  ASSERT_FALSE(sebuKata.empty());
  EXPECT_EQ(sebuKata[0].text, "セブタイプ");
  EXPECT_TRUE(sebuKata[0].myWord);

  // 7. Many non-katakana My Words (>30) matching prefix "かめ" must not crowd out a katakana My Word ("カメラマン").
  {
    TempDir tmpCrowd("kata_crowd_nonkata");
    {
      std::ofstream mw(tmpCrowd.path / "ja_my_words.tsv");
      for (int i = 0; i < 35; ++i) {
        std::string sfx;
        appendUtf8(static_cast<char32_t>(0x3042 + i), sfx);
        mw << "かめ" << sfx << "\t亀" << i << "\t名詞\n";
      }
      mw << "かめらまん\tカメラマン\t名詞\n";
    }
    JaStore crowdStore;
    crowdStore.init(tmpCrowd.path.string(), "", &dict);
    for (int limit : {18, 30}) {
      auto preds = lat.predict("かめ", "kame", &crowdStore, true, limit, /*katakanaMode=*/true);
      ASSERT_FALSE(preds.empty());
      EXPECT_EQ(preds[0].text, "カメラマン") << "limit=" << limit;
      EXPECT_TRUE(std::ranges::any_of(preds, [](const JaCandidate &c) { return c.text == "カメ"; }))
          << "limit=" << limit;
    }
  }

  // 8. Many katakana My Words (>30) matching prefix "かめ" must still reserve a slot for exact "カメ".
  {
    TempDir tmpFull("kata_crowd_exact");
    {
      std::ofstream mw(tmpFull.path / "ja_my_words.tsv");
      for (int i = 0; i < 35; ++i) {
        std::string sfxHira, sfxKata;
        appendUtf8(static_cast<char32_t>(0x3042 + i), sfxHira);
        appendUtf8(static_cast<char32_t>(0x30A2 + i), sfxKata);
        mw << "かめ" << sfxHira << "\tカメ" << sfxKata << "\t名詞\n";
      }
    }
    JaStore fullStore;
    fullStore.init(tmpFull.path.string(), "", &dict);
    for (int limit : {18, 30}) {
      auto preds = lat.predict("かめ", "kame", &fullStore, true, limit, /*katakanaMode=*/true);
      EXPECT_EQ(static_cast<int>(preds.size()), limit);
      EXPECT_TRUE(std::ranges::any_of(preds, [](const JaCandidate &c) { return c.text == "カメ"; }))
          << "exact katakana missing at limit=" << limit;
    }
  }

  // 9. Same-reading katakana variant (e.g. ヰタ for いた) must stay below exact katakana (イタ),
  // even when the variant has a lower dictionary cost than イタ.
  {
    MiniJaDictBuilder vb;
    vb.addEntry("いた", "板", 1, 1, 2800);
    vb.addEntry("いた", "ヰタ", 1, 1, 3200);
    vb.addEntry("いた", "イタ", 1, 1, 6500);
    JaDict vdict;
    ASSERT_TRUE(vdict.openBuffer(vb.build()));
    JaLattice vlat;
    vlat.init(&vdict, /*touch=*/true);

    auto preds = vlat.predict("いた", "ita", nullptr, true, 12, /*katakanaMode=*/true);
    ASSERT_GE(preds.size(), 2u);
    EXPECT_EQ(preds[0].text, "イタ");
    EXPECT_EQ(preds[1].text, "ヰタ");

    auto convs = vlat.convertNBest("いた", nullptr, true, 5, /*katakanaMode=*/true);
    ASSERT_GE(convs.size(), 2u);
    EXPECT_EQ(convs[0].segments[0].surface, "イタ");
    EXPECT_EQ(convs[1].segments[0].surface, "ヰタ");
  }
}

TEST(JapaneseEngineTest, KatakanaModePcRankingConversionAndMidCompositionToggle) {
  TempDir tmp("kata_pc");
  const fs::path dictPath = tmp.path / "ja.dict";
  {
    auto bytes = buildStandardFixture();
    std::ofstream f(dictPath, std::ios::binary);
    f.write(reinterpret_cast<const char *>(bytes.data()), static_cast<std::streamsize>(bytes.size()));
  }

  JapanesePaths paths;
  paths.dictFile = dictPath.string();
  paths.userDir = (tmp.path / "user").string();
  paths.touch = false;

  auto eng = makeJapanese(paths);
  ASSERT_TRUE(eng->available());
  eng->applySettings(Settings{}, /*learning=*/false);

  // 1. Katakana mode: typing "nihongo" ranks "ニホンゴ" #1 in suggestions and Space conversion.
  eng->setAlternate(true);
  ASSERT_TRUE(eng->alternate());
  typeAscii(*eng, "nihongo");
  EXPECT_EQ(eng->preedit().text(), "ニホンゴ");
  auto cands = eng->candidates(10);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "ニホンゴ");

  eng->key({kSpace});
  EXPECT_EQ(eng->preedit().text(), "ニホンゴ");
  auto pg = eng->page();
  ASSERT_GE(pg.items.size(), 2u);
  EXPECT_EQ(pg.items[0].text, "ニホンゴ");
  EXPECT_EQ(pg.cursor, 0);
  // Toggling mode in Conversion preserves window visibility and updates page immediately.
  eng->setAlternate(false);
  EXPECT_EQ(eng->preedit().text(), "日本語");
  pg = eng->page();
  ASSERT_GE(pg.items.size(), 2u);
  EXPECT_EQ(pg.items[0].text, "日本語");
  EXPECT_EQ(pg.cursor, 0);
  eng->setAlternate(true);
  EXPECT_EQ(eng->preedit().text(), "ニホンゴ");
  pg = eng->page();
  ASSERT_GE(pg.items.size(), 2u);
  EXPECT_EQ(pg.items[0].text, "ニホンゴ");
  EXPECT_EQ(pg.cursor, 0);

  // Second Space advances to alternative #2 ("日本語"), keeping "ニホンゴ" at #1.
  eng->key({kSpace});
  pg = eng->page();
  ASSERT_GE(pg.items.size(), 2u);
  EXPECT_EQ(pg.items[0].text, "ニホンゴ");
  EXPECT_EQ(pg.items[1].text, "日本語");
  EXPECT_EQ(pg.cursor, 1);
  EXPECT_EQ(eng->preedit().text(), "日本語");

  // Mid-conversion toggle while candidate window is open preserves window visibility and updates page/aux immediately.
  eng->setAlternate(false);
  EXPECT_EQ(eng->preedit().text(), "日本語");
  EXPECT_FALSE(eng->aux().empty());
  pg = eng->page();
  ASSERT_GE(pg.items.size(), 2u);
  EXPECT_EQ(pg.items[0].text, "日本語");
  EXPECT_EQ(pg.cursor, 0);

  eng->setAlternate(true);
  EXPECT_EQ(eng->preedit().text(), "ニホンゴ");
  EXPECT_FALSE(eng->aux().empty());
  pg = eng->page();
  ASSERT_GE(pg.items.size(), 2u);
  EXPECT_EQ(pg.items[0].text, "ニホンゴ");
  EXPECT_EQ(pg.cursor, 0);
  eng->key({kEscape});
  eng->key({kEscape});

  // 2. Mid-composition toggle via Katakana (0xff26) / Hiragana (0xff25) keys immediately refreshes suggestions.
  eng->setAlternate(false);
  typeAscii(*eng, "watashi");
  ASSERT_FALSE(eng->candidates(10).empty());
  EXPECT_EQ(eng->candidates(10)[0].text, "私");

  constexpr uint32_t kHiraganaKey = 0xff25;
  constexpr uint32_t kKatakanaKey = 0xff26;
  EXPECT_TRUE(eng->key({kKatakanaKey}));
  EXPECT_TRUE(eng->alternate());
  EXPECT_EQ(eng->preedit().text(), "ワタシ");
  ASSERT_FALSE(eng->candidates(10).empty());
  EXPECT_EQ(eng->candidates(10)[0].text, "ワタシ");

  EXPECT_TRUE(eng->key({kHiraganaKey}));
  EXPECT_FALSE(eng->alternate());
  EXPECT_EQ(eng->preedit().text(), "わたし");
  ASSERT_FALSE(eng->candidates(10).empty());
  EXPECT_EQ(eng->candidates(10)[0].text, "私");
  eng->key({kEscape});

  // 3. Mid-prediction toggle (Tab -> Prediction state) immediately updates page & preedit.
  typeAscii(*eng, "nihongo");
  eng->key({kTab});
  ASSERT_FALSE(eng->page().items.empty());
  EXPECT_EQ(eng->page().items[0].text, "日本語");
  EXPECT_EQ(eng->preedit().text(), "日本語");

  eng->setAlternate(true);
  ASSERT_FALSE(eng->page().items.empty());
  EXPECT_EQ(eng->page().items[0].text, "ニホンゴ");
  EXPECT_EQ(eng->preedit().text(), "ニホンゴ");

  eng->setAlternate(false);
  ASSERT_FALSE(eng->page().items.empty());
  EXPECT_EQ(eng->page().items[0].text, "日本語");
  EXPECT_EQ(eng->preedit().text(), "日本語");
  eng->key({kEscape});
  eng->key({kEscape});

  // 4. Multi-word Space conversion and resize in katakana mode keeps katakana surface.
  eng->setAlternate(true);
  typeAscii(*eng, "watashihagakuseidesu");
  eng->key({kSpace});
  EXPECT_EQ(eng->preedit().text(), "ワタシハガクセイデス");
  eng->key({kLeft, mod::Shift});
  EXPECT_EQ(eng->preedit().text(), "ワタシハガクセイデス");
  ASSERT_EQ(eng->preedit().segments.size(), 2u);
  EXPECT_EQ(eng->preedit().segments[0].text, "ワタシハガクセイデ");
  EXPECT_EQ(eng->preedit().segments[1].text, "ス");
}

TEST(JapaneseEngineTest, KatakanaModeTouchRankingConversionAndMidCompositionToggle) {
  TempDir tmp("kata_touch");
  const fs::path dictPath = tmp.path / "ja.dict";
  {
    auto bytes = buildStandardFixture();
    std::ofstream f(dictPath, std::ios::binary);
    f.write(reinterpret_cast<const char *>(bytes.data()), static_cast<std::streamsize>(bytes.size()));
  }

  JapanesePaths paths;
  paths.dictFile = dictPath.string();
  paths.userDir = (tmp.path / "user").string();
  paths.touch = true;

  auto eng = makeJapanese(paths);
  ASSERT_TRUE(eng->available());
  eng->applySettings(Settings{}, /*learning=*/false);

  // 1. Mid-composition toggle on Touch immediately refreshes touchList_ and preedit.
  typeAscii(*eng, "nihongo");
  EXPECT_EQ(eng->preedit().text(), "にほんご");
  ASSERT_FALSE(eng->candidates(10).empty());
  EXPECT_EQ(eng->candidates(10)[0].text, "日本語");

  eng->setAlternate(true);
  EXPECT_TRUE(eng->alternate());
  EXPECT_EQ(eng->preedit().text(), "ニホンゴ");
  ASSERT_FALSE(eng->candidates(10).empty());
  EXPECT_EQ(eng->candidates(10)[0].text, "ニホンゴ");

  eng->setAlternate(false);
  EXPECT_FALSE(eng->alternate());
  EXPECT_EQ(eng->preedit().text(), "にほんご");
  ASSERT_FALSE(eng->candidates(10).empty());
  EXPECT_EQ(eng->candidates(10)[0].text, "日本語");
  eng->clear();

  // 2. Touch Space conversion in katakana mode and mid-conversion toggle.
  eng->setAlternate(true);
  typeAscii(*eng, "watashihagakuseidesu");
  eng->key({kSpace});
  EXPECT_EQ(eng->preedit().text(), "ワタシハガクセイデス");
  ASSERT_FALSE(eng->candidates(10).empty());
  EXPECT_EQ(eng->candidates(10)[0].text, "ワタシハガクセイデス");

  eng->setAlternate(false);
  EXPECT_EQ(eng->preedit().text(), "私は学生です");
  ASSERT_FALSE(eng->candidates(10).empty());
  EXPECT_EQ(eng->candidates(10)[0].text, "私は");

  eng->setAlternate(true);
  EXPECT_EQ(eng->preedit().text(), "ワタシハガクセイデス");
  eng->key({kReturn});
  EXPECT_EQ(eng->takeCommit(), "ワタシハガクセイデス");

  // 3. Touch undo after switching mode rebuilds the restored conversion in the active mode.
  eng->setAlternate(false);
  typeAscii(*eng, "nihongo");
  eng->key({kSpace});
  EXPECT_EQ(eng->preedit().text(), "日本語");
  eng->key({kReturn});
  EXPECT_EQ(eng->takeCommit(), "日本語");

  eng->setAlternate(true);
  ASSERT_TRUE(eng->alternate());
  ASSERT_TRUE(eng->undo());
  EXPECT_TRUE(eng->alternate());
  EXPECT_EQ(eng->preedit().text(), "ニホンゴ");
  ASSERT_FALSE(eng->candidates(10).empty());
  EXPECT_EQ(eng->candidates(10)[0].text, "ニホンゴ");

  // Reverse direction: commit conversion in ア, switch to あ, then undo -> restores in あ.
  eng->key({kReturn});
  EXPECT_EQ(eng->takeCommit(), "ニホンゴ");
  eng->setAlternate(false);
  ASSERT_FALSE(eng->alternate());
  ASSERT_TRUE(eng->undo());
  EXPECT_FALSE(eng->alternate());
  EXPECT_EQ(eng->preedit().text(), "日本語");
  ASSERT_FALSE(eng->candidates(10).empty());
  EXPECT_EQ(eng->candidates(10)[0].text, "日本語");
}

TEST(JapaneseEngineTest, PcAuxDisplaysRawRomajiAcrossStatesAndTouchStaysEmpty) {
  TempDir tmp("aux_romaji");
  const fs::path dictPath = tmp.path / "ja.dict";
  {
    auto bytes = buildStandardFixture();
    std::ofstream f(dictPath, std::ios::binary);
    f.write(reinterpret_cast<const char *>(bytes.data()), static_cast<std::streamsize>(bytes.size()));
  }

  JapanesePaths pcPaths;
  pcPaths.dictFile = dictPath.string();
  pcPaths.userDir = (tmp.path / "pc_user").string();
  pcPaths.touch = false;

  auto eng = makeJapanese(pcPaths);
  ASSERT_TRUE(eng->available());
  eng->applySettings(Settings{}, /*learning=*/false);

  // Precomposition: aux is empty.
  EXPECT_TRUE(eng->aux().empty());

  // Composition with suggestions: aux shows raw typed romaji while preedit stays inline kana.
  typeAscii(*eng, "nihongo");
  EXPECT_EQ(eng->preedit().text(), "にほんご");
  ASSERT_FALSE(eng->page().empty());
  EXPECT_EQ(eng->aux(), "nihongo");

  // Pending trailing consonant: aux reflects raw typed ASCII including pending consonant.
  eng->key({kBackSpace});  // deletes 'ご' -> "にほん" (raw "nihon")
  typeAscii(*eng, "g");
  EXPECT_EQ(eng->preedit().text(), "にほんg");
  ASSERT_FALSE(eng->page().empty());
  EXPECT_EQ(eng->aux(), "nihong");

  // Finish word again and check Katakana mode still shows raw romaji in aux.
  typeAscii(*eng, "o");
  EXPECT_EQ(eng->preedit().text(), "にほんご");
  EXPECT_EQ(eng->aux(), "nihongo");
  eng->setAlternate(true);
  EXPECT_EQ(eng->preedit().text(), "ニホンゴ");
  EXPECT_EQ(eng->aux(), "nihongo");
  eng->setAlternate(false);
  EXPECT_EQ(eng->preedit().text(), "にほんご");
  EXPECT_EQ(eng->aux(), "nihongo");

  // Prediction state (Tab): aux shows "<raw>  <idx>/<total>" and advances with Down/Tab.
  const size_t totalPred = eng->candidates(100).size();
  ASSERT_GE(totalPred, 2u);
  eng->key({kTab});
  EXPECT_EQ(eng->aux(), "nihongo  1/" + std::to_string(totalPred));
  eng->key({kDown});
  EXPECT_EQ(eng->aux(), "nihongo  2/" + std::to_string(totalPred));
  // Escape back to Composition drops the counter and keeps raw romaji.
  eng->key({kEscape});
  EXPECT_EQ(eng->aux(), "nihongo");

  // Conversion: first Space opens numbered candidate window immediately (1/N); calling aux() before page() works.
  eng->key({kSpace});
  const std::string auxAfterFirstSpace = eng->aux();
  const Page pgFirst = eng->page();
  ASSERT_GE(pgFirst.items.size(), 2u);
  EXPECT_EQ(pgFirst.cursor, 0);
  const size_t totalConv = eng->candidates(100).size();
  EXPECT_EQ(auxAfterFirstSpace, "nihongo  1/" + std::to_string(totalConv));
  EXPECT_EQ(eng->aux(), auxAfterFirstSpace);

  // Second Space advances to candidate #2 (2/N).
  eng->key({kSpace});
  const std::string auxBeforePage = eng->aux();
  const Page pg = eng->page();
  ASSERT_GE(pg.items.size(), 2u);
  EXPECT_EQ(pg.cursor, 1);
  EXPECT_EQ(auxBeforePage, "nihongo  2/" + std::to_string(totalConv));
  EXPECT_EQ(eng->aux(), auxBeforePage);

  // Cancel back to Composition, then Escape to Precomposition -> aux empty.
  eng->key({kEscape});
  EXPECT_EQ(eng->aux(), "nihongo");
  eng->key({kEscape});
  EXPECT_TRUE(eng->aux().empty());
  EXPECT_TRUE(eng->page().empty());

  // Lone consonant in Composition: on this fixture predict("k", "k") yields fallback candidate "k",
  // so both page() and aux() are non-empty and agree; backspacing to empty clears both.
  typeAscii(*eng, "k");
  const Page kPage = eng->page();
  EXPECT_EQ(kPage.empty(), eng->aux().empty());
  ASSERT_EQ(kPage.items.size(), 1u);
  EXPECT_EQ(kPage.items[0].text, "k");
  EXPECT_EQ(eng->aux(), "k");
  eng->key({kBackSpace});
  EXPECT_TRUE(eng->aux().empty());
  EXPECT_TRUE(eng->page().empty());

  // Multi-segment Conversion: focused segment switches, resize, mode transform, and partial commit.
  typeAscii(*eng, "watashihagakuseidesu");
  EXPECT_EQ(eng->aux(), "watashihagakuseidesu");
  eng->key({kSpace});  // 1st Space: seg 0 ("わたしは" / "watashiha") visible immediately at 1/N
  ASSERT_EQ(eng->preedit().segments.size(), 2u);
  EXPECT_EQ(eng->aux().rfind("watashiha  1/", 0), 0u) << "got: " << eng->aux();
  EXPECT_FALSE(eng->page().empty());

  eng->key({kSpace});  // 2nd Space: seg 0 advances to 2/N
  const std::string seg0Aux = eng->aux();
  EXPECT_EQ(seg0Aux.rfind("watashiha  2/", 0), 0u) << "got: " << seg0Aux;
  EXPECT_FALSE(eng->page().empty());

  // Move focus right to seg 1 ("がくせいです" / "gakuseidesu"): keeps window visible for seg 1 at 1/N.
  eng->key({kRight});
  EXPECT_EQ(eng->aux().rfind("gakuseidesu  1/", 0), 0u) << "got: " << eng->aux();
  EXPECT_FALSE(eng->page().empty());

  // Space on seg 1 advances to 2/N.
  eng->key({kSpace});
  const std::string seg1Aux = eng->aux();
  EXPECT_EQ(seg1Aux.rfind("gakuseidesu  2/", 0), 0u) << "got: " << seg1Aux;
  EXPECT_FALSE(eng->page().empty());

  // Resize seg 1 shorter (Shift+Left): keeps window visible with resized segment's raw slice at 1/N; Space advances to 2/N.
  eng->key({kLeft, mod::Shift});
  EXPECT_EQ(eng->aux().rfind("gakuseide  1/", 0), 0u) << "got: " << eng->aux();
  eng->key({kSpace});
  const std::string resizedAux = eng->aux();
  EXPECT_EQ(resizedAux.rfind("gakuseide  2/", 0), 0u) << "got: " << resizedAux;

  // F7 mode transform hides window; Space reopens with segment raw slice.
  eng->key({kF7});
  EXPECT_TRUE(eng->aux().empty());
  eng->key({kSpace});
  const std::string f7Aux = eng->aux();
  EXPECT_EQ(f7Aux.rfind("gakuseide  2/", 0), 0u) << "got: " << f7Aux;

  // Move back to seg 0 and commit first segment only (Ctrl+Down): keeps window visible on remaining seg
  // with its prior selectedIndex (1 -> "2/N"), and Space advances to index 2 ("3/N").
  eng->key({kHome});
  eng->key({kDown, mod::Ctrl});
  EXPECT_EQ(eng->aux(), "gakuseide  2/" + std::to_string(eng->candidates(100).size()));
  eng->key({kSpace});
  const std::string afterPartialAux = eng->aux();
  EXPECT_EQ(afterPartialAux, "gakuseide  3/" + std::to_string(eng->candidates(100).size()));
  eng->clear();

  // Touch mode: aux() must always stay empty so Android is completely unaffected.
  JapanesePaths touchPaths;
  touchPaths.dictFile = dictPath.string();
  touchPaths.userDir = (tmp.path / "touch_user").string();
  touchPaths.touch = true;

  auto touchEng = makeJapanese(touchPaths);
  ASSERT_TRUE(touchEng->available());
  touchEng->applySettings(Settings{}, /*learning=*/false);
  EXPECT_TRUE(touchEng->aux().empty());
  typeAscii(*touchEng, "nihongo");
  ASSERT_FALSE(touchEng->candidates(10).empty());
  EXPECT_TRUE(touchEng->aux().empty());
  touchEng->key({kSpace});
  EXPECT_TRUE(touchEng->aux().empty());
  touchEng->key({kSpace});
  EXPECT_TRUE(touchEng->aux().empty());
}

#ifdef JA_DICT
TEST(JapaneseEngineTest, FullDictKatakanaModeExactItaBeatsSameReadingVariant) {
  if (!fs::exists(JA_DICT)) GTEST_SKIP() << "Full ja.dict not present at " << JA_DICT;
  TempDir tmp("kata_full_dict");

  for (bool touch : {false, true}) {
    JapanesePaths paths;
    paths.dictFile = JA_DICT;
    paths.userDir = (tmp.path / (touch ? "u_touch" : "u_pc")).string();
    paths.touch = touch;

    auto eng = makeJapanese(paths);
    ASSERT_TRUE(eng->available());
    eng->applySettings(Settings{}, /*learning=*/false);
    eng->setAlternate(true);

    // "ita" must rank exact "イタ" strictly ahead of same-reading variant "ヰタ" in prediction (only genuine
    // longer katakana completions like "イタリア" may precede "イタ") and select "イタ" #1 on Space conversion.
    typeAscii(*eng, "ita");
    EXPECT_EQ(eng->preedit().text(), "イタ");
    auto cands = eng->candidates(15);
    ASSERT_FALSE(cands.empty());
    int itaIdx = -1, wiIdx = -1;
    for (int i = 0; i < static_cast<int>(cands.size()); ++i) {
      if (cands[static_cast<size_t>(i)].text == "イタ" && itaIdx < 0) itaIdx = i;
      if (cands[static_cast<size_t>(i)].text == "ヰタ" && wiIdx < 0) wiIdx = i;
    }
    ASSERT_GE(itaIdx, 0) << "exact katakana イタ missing, touch=" << touch;
    ASSERT_GE(wiIdx, 0) << "same-reading variant ヰタ should remain available below イタ, touch=" << touch;
    EXPECT_LT(itaIdx, wiIdx) << "exact katakana イタ must outrank same-reading variant ヰタ, touch=" << touch;
    for (int i = 0; i < itaIdx; ++i) {
      EXPECT_TRUE(isKatakanaText(cands[static_cast<size_t>(i)].text));
      EXPECT_GT(utf8CharCount(cands[static_cast<size_t>(i)].text), utf8CharCount("イタ"))
          << "only genuine longer katakana completions may rank ahead of exact イタ, got: "
          << cands[static_cast<size_t>(i)].text;
    }

    eng->key({kSpace});
    EXPECT_EQ(eng->preedit().text(), "イタ") << "touch=" << touch;
    auto convCands = eng->candidates(15);
    ASSERT_FALSE(convCands.empty());
    EXPECT_EQ(convCands[0].text, "イタ") << "touch=" << touch;

    // Genuine longer katakana completion ("コンピュータ") still ranks ahead of non-word fragment ("コンピュ").
    eng->clear();
    typeAscii(*eng, "konpyu");
    auto konpyuCands = eng->candidates(10);
    ASSERT_GE(konpyuCands.size(), 2u);
    EXPECT_EQ(konpyuCands[0].text, "コンピュータ") << "touch=" << touch;
  }
}
#endif

TEST(JapaneseEngineTest, PrecedingContextActivatesPosBigramAndStoreTransitions) {
  MiniJaDictBuilder b;
  const uint32_t eTokyo = b.addEntry("とうきょう", "東京", 5, 5, 2200);
  b.addEntry("わたし", "私", 1, 1, 2000);
  b.addEntry("は", "は", 2, 2, 1500);
  // Homophones for えきまえ: 役前 has lower static cost than 駅前, but 東京 -> 駅前 has a strong bigram.
  const uint32_t eYakumae = b.addEntry("えきまえ", "役前", 1, 1, 2600);
  const uint32_t eEkimae = b.addEntry("えきまえ", "駅前", 1, 1, 3400);
  const uint32_t eEkimai = b.addEntry("えきまえ", "液前", 1, 1, 3500);
  (void)eYakumae;
  (void)eEkimai;
  b.addBigram(eTokyo, eEkimae, -2200);
  // Homophones for いく: at BOS, noun 域 (lid=1, cost 2500 + conn(0,1)=640 = 3140) beats verb 行く (lid=4, cost 3000 +
  // conn(0,4)=704 = 3704). After particle は (rid=2), setConn(2,4)=128 vs setConn(2,1)=1600 favors verb 行く!
  b.setConn(2, 1, 1600);
  b.setConn(2, 4, 128);
  b.addEntry("いく", "域", 1, 1, 2500);
  b.addEntry("いく", "行く", 4, 4, 3000);

  const auto bytes = b.build();
  JaDict dict;
  ASSERT_TRUE(dict.openBuffer(bytes));
  JaLattice lattice;
  lattice.init(&dict, /*touch=*/false);

  TempDir tmp("ja_prev_ctx");
  JaStore store;
  store.init((tmp.path / "store").string(), "", &dict);

  // 1. Direct JaLattice::convert / convertNBest / predict with BOS vs PrevContext:
  {
    const auto bosConv = lattice.convert("えきまえ", &store, true);
    ASSERT_FALSE(bosConv.segments.empty());
    EXPECT_EQ(bosConv.segments[0].surface, "役前");

    const PrevContext tokyoCtx{5, eTokyo, "東京"};
    const auto ctxConv = lattice.convert("えきまえ", &store, true, tokyoCtx);
    ASSERT_FALSE(ctxConv.segments.empty());
    EXPECT_EQ(ctxConv.segments[0].surface, "駅前");

    const auto ctxNBest = lattice.convertNBest("えきまえ", &store, true, 4, false, tokyoCtx);
    ASSERT_FALSE(ctxNBest.empty());
    EXPECT_EQ(ctxNBest[0].segments[0].surface, "駅前");

    const auto ctxPred = lattice.predict("えきまえ", "ekimae", &store, true, 8, false, tokyoCtx);
    ASSERT_FALSE(ctxPred.empty());
    EXPECT_EQ(ctxPred[0].text, "駅前");

    // POS connection cost: BOS favors noun 域, whereas particle rid=2 favors verb 行く.
    EXPECT_EQ(lattice.convert("いく", &store, true).segments[0].surface, "域");
    const PrevContext haCtx{2, UINT32_MAX, "は"};
    EXPECT_EQ(lattice.convert("いく", &store, true, haCtx).segments[0].surface, "行く");
    const auto haPred = lattice.predict("いく", "iku", &store, true, 8, false, haCtx);
    ASSERT_FALSE(haPred.empty());
    EXPECT_EQ(haPred[0].text, "行く");

    // JaStore next-word transition bonus promotes learned follower 液前 over static winner 役前.
    store.learnTransition("独自", "液前", true);
    store.learnTransition("独自", "液前", true);
    const PrevContext storeCtx{1, UINT32_MAX, "独自"};
    EXPECT_EQ(lattice.convert("えきまえ", &store, true, storeCtx).segments[0].surface, "液前");
    const auto storePred = lattice.predict("えきまえ", "ekimae", &store, true, 8, false, storeCtx);
    ASSERT_FALSE(storePred.empty());
    EXPECT_EQ(storePred[0].text, "液前");
  }

  // 2. End-to-end JapaneseEngine: commit 東京 -> bigram activates; punctuation/clear/Password/unrelated reset to BOS;
  //    external setContext("私は") resolves trailing kana は via ja.dict trie and activates POS transition!
  const fs::path dictPath = tmp.path / "ctx.dict";
  {
    std::ofstream out(dictPath, std::ios::binary);
    out.write(reinterpret_cast<const char *>(bytes.data()), static_cast<std::streamsize>(bytes.size()));
  }
  JapanesePaths jp;
  jp.dictFile = dictPath.string();
  jp.userDir = (tmp.path / "eng_user").string();
  jp.touch = false;
  auto eng = makeJapanese(jp);
  ASSERT_TRUE(eng->available());
  eng->applySettings(Settings{}, /*learning=*/false);

  // Without prior context: ekimae -> 役前
  typeAscii(*eng, "ekimae");
  ASSERT_FALSE(eng->candidates(6).empty());
  EXPECT_EQ(eng->candidates(6)[0].text, "役前");
  eng->key({kSpace});
  EXPECT_EQ(eng->preedit().text(), "役前");
  eng->clear();

  // Commit 東京 -> lastCommitted* holds rid=5, entryId=eTokyo -> ekimae promotes 駅前 in predict & convert!
  typeAscii(*eng, "toukyou");
  eng->key({kSpace});
  EXPECT_EQ(eng->preedit().text(), "東京");
  eng->key({kReturn});
  EXPECT_EQ(eng->takeCommit(), "東京");

  typeAscii(*eng, "ekimae");
  ASSERT_FALSE(eng->candidates(6).empty());
  EXPECT_EQ(eng->candidates(6)[0].text, "駅前");
  eng->key({kSpace});
  EXPECT_EQ(eng->preedit().text(), "駅前");
  eng->key({kEscape});

  // Sentence-ending punctuation, empty context, unrelated context, clear(), and Field::Password reset cleanly to BOS.
  for (const char *resetCtx : {"東京。", "東京！", "東京？", "東京!", "東京?", "東京.", "東京,", "東京\n", "", "別の文"}) {
    // Re-seed 東京 first so each case proves reset happens!
    eng->clear();
    typeAscii(*eng, "toukyou");
    eng->key({kSpace});
    eng->key({kReturn});
    (void)eng->takeCommit();

    eng->setContext(resetCtx, "", false);
    typeAscii(*eng, "ekimae");
    eng->key({kSpace});
    EXPECT_EQ(eng->preedit().text(), "役前") << "resetCtx=" << resetCtx;
    eng->key({kEscape});
  }

  // clear() resets to BOS.
  typeAscii(*eng, "toukyou");
  eng->key({kSpace});
  eng->key({kReturn});
  (void)eng->takeCommit();
  eng->clear();
  typeAscii(*eng, "ekimae");
  eng->key({kSpace});
  EXPECT_EQ(eng->preedit().text(), "役前");
  eng->key({kEscape});

  // External setContext("私は") resolves trailing particle は from ja.dict trie -> promotes verb 行く over noun 域!
  eng->clear();
  eng->setContext("私は", "", false);
  typeAscii(*eng, "iku");
  ASSERT_FALSE(eng->candidates(6).empty());
  EXPECT_EQ(eng->candidates(6)[0].text, "行く");
  eng->key({kSpace});
  EXPECT_EQ(eng->preedit().text(), "行く");
  eng->clear();

  // 3. Regression: numbered shortcut select(indexOnPage) MUST update seg.entryId (not leave the rejected #0
  //    candidate's entryId), so the next conversion uses the selected homophone's ja.dict bigrams.
  {
    MiniJaDictBuilder b2;
    const uint32_t eAlpha = b2.addEntry("かい", "貝", 1, 1, 2000);   // #0 (lower cost)
    const uint32_t eBeta = b2.addEntry("かい", "会", 1, 1, 2400);    // #1 (alternate homophone)
    const uint32_t eDefault = b2.addEntry("ちょう", "超", 1, 1, 2200);
    const uint32_t eAlphaNext = b2.addEntry("ちょう", "鳥", 1, 1, 3200);
    const uint32_t eBetaNext = b2.addEntry("ちょう", "長", 1, 1, 3200);
    (void)eDefault;
    b2.addBigram(eAlpha, eAlphaNext, -2200);  // 貝 -> 鳥
    b2.addBigram(eBeta, eBetaNext, -2200);    // 会 -> 長

    const fs::path d2Path = tmp.path / "shortcut_eid.dict";
    const auto d2Bytes = b2.build();
    {
      std::ofstream out(d2Path, std::ios::binary);
      out.write(reinterpret_cast<const char *>(d2Bytes.data()), static_cast<std::streamsize>(d2Bytes.size()));
    }
    JapanesePaths jp2;
    jp2.dictFile = d2Path.string();
    jp2.userDir = (tmp.path / "eng_shortcut").string();
    jp2.touch = false;
    auto e2 = makeJapanese(jp2);
    ASSERT_TRUE(e2->available());
    e2->applySettings(Settings{}, /*learning=*/false);

    // Convert "kai" -> #0 is 貝, #1 is 会. Verify selectAt() updates without committing, then pick #1 via
    // numbered shortcut select(1) (which applies and commits immediately on single-segment Conversion).
    typeAscii(*e2, "kai");
    e2->key({kSpace});
    ASSERT_EQ(e2->preedit().text(), "貝");
    e2->selectAt(1);
    EXPECT_TRUE(e2->composing());
    EXPECT_EQ(e2->preedit().text(), "会");
    e2->selectAt(0);
    EXPECT_EQ(e2->preedit().text(), "貝");
    e2->select(1);
    EXPECT_FALSE(e2->composing());
    EXPECT_EQ(e2->takeCommit(), "会");

    // Next conversion "chou" MUST activate 会 -> 長 (NOT stale 貝 -> 鳥)!
    typeAscii(*e2, "chou");
    e2->key({kSpace});
    EXPECT_EQ(e2->preedit().text(), "長");
  }

  // 4. Regression: setContext() refreshes live PC suggestions & touch next-word / composing candidates immediately
  //    when surrounding context changes (e.g. cursor moved away from 東京 or onto 私は).
  {
    // PC mid-composition: typing "iku" at BOS shows 域 #1; moving cursor to "私は" refreshes suggestions to 行く #1.
    eng->clear();
    eng->setContext("", "", false);
    typeAscii(*eng, "iku");
    ASSERT_FALSE(eng->candidates(6).empty());
    EXPECT_EQ(eng->candidates(6)[0].text, "域");
    eng->setContext("私は", "", false);
    ASSERT_FALSE(eng->candidates(6).empty());
    EXPECT_EQ(eng->candidates(6)[0].text, "行く");
    eng->clear();

    // PC mid-prediction: enter Prediction via Tab, then move context to "私は"; predCursor_ stays valid (0) so
    // pressing Return commits the refreshed top candidate ("行く") instead of falling through to a no-op flush!
    eng->clear();
    eng->setContext("", "", false);
    typeAscii(*eng, "iku");
    eng->key({kTab});
    ASSERT_EQ(eng->preedit().text(), "域");
    eng->setContext("私は", "", false);
    EXPECT_EQ(eng->preedit().text(), "行く");
    eng->key({kReturn});
    EXPECT_EQ(eng->takeCommit(), "行く");
    EXPECT_FALSE(eng->composing());
    eng->clear();

    // Touch mode: after committing 東京, touchList_ holds next-word suggestions (駅前 from BIGR); moving cursor
    // to empty or unrelated text MUST immediately clear those stale next-word suggestions!
    JapanesePaths touchJp = jp;
    touchJp.userDir = (tmp.path / "eng_touch_ctx").string();
    touchJp.touch = true;
    auto tEng = makeJapanese(touchJp);
    ASSERT_TRUE(tEng->available());
    tEng->applySettings(Settings{}, /*learning=*/false);

    typeAscii(*tEng, "toukyou");
    const auto tkCands = tEng->candidates(6);
    int tkIdx = -1;
    for (int i = 0; i < static_cast<int>(tkCands.size()); ++i) {
      if (tkCands[static_cast<size_t>(i)].text == "東京") {
        tkIdx = i;
        break;
      }
    }
    ASSERT_GE(tkIdx, 0);
    tEng->selectAt(tkIdx);
    EXPECT_EQ(tEng->takeCommit(), "東京");
    ASSERT_FALSE(tEng->candidates(6).empty()) << "Expected BIGR next-word after committing 東京";
    EXPECT_EQ(tEng->candidates(6)[0].text, "駅前");

    // Cursor moves to unrelated text -> stale next-word list from 東京 must vanish immediately!
    tEng->setContext("別の文", "", false);
    EXPECT_TRUE(tEng->candidates(6).empty());

    // Touch mid-composition: typing "iku" with BOS shows 域 #1; setContext("私は") refreshes immediately to 行く #1.
    typeAscii(*tEng, "iku");
    ASSERT_FALSE(tEng->candidates(6).empty());
    EXPECT_EQ(tEng->candidates(6)[0].text, "域");
    tEng->setContext("私は", "", false);
    ASSERT_FALSE(tEng->candidates(6).empty());
    EXPECT_EQ(tEng->candidates(6)[0].text, "行く");
  }

  // 5. Regression: ambiguous cost=0 trailing particles (e.g. の sentence-final vs 連体化) pick the continuation POS
  //    (lowest cost + conn(rid, noun)) without shattering nouns, while preserving the particle's BIGR entryId,
  //    Touch Conversion refreshes touchList_ on setContext(), Kanji + okurigana (setContext("き") -> "好き") never
  //    slices trailing okurigana き, and the +800 boundary POS cap applies only to prior-text boundaries (not
  //    intra-conversion segment transitions).
  {
    MiniJaDictBuilder b3;
    // Sentence-final の (rid=3) has huge conn(3, noun=1)=12000, but owns the surface's BIGR entries (like ja.dict).
    const uint32_t eNoFinal = b3.addEntry("の", "の", 3, 3, 0);
    // Modifier の (rid=5) has low conn(5, noun=1)=400.
    b3.addEntry("の", "の", 5, 5, 0);
    b3.setConn(3, 1, 12000);
    b3.setConn(5, 1, 400);
    b3.setConn(3, 4, 400);
    // Single-noun target vs 2-piece fragment whose first piece has lid=4 (would beat noun if rid=3 were picked).
    b3.addEntry("せんす", "センス", 1, 1, 2200);
    b3.addEntry("せん", "宣", 4, 4, 2400);
    b3.addEntry("す", "す", 1, 1, 2400);
    // 3-way homophone for なか with bigram attached to eNoFinal: の -> 中 beats 奈加 and 仲.
    b3.addEntry("なか", "仲", 1, 1, 2200);
    b3.addEntry("なか", "奈加", 1, 1, 2600);
    const uint32_t eNaka = b3.addEntry("なか", "中", 1, 1, 3000);
    b3.addBigram(eNoFinal, eNaka, -2000);
    // Okurigana trap: き has a strong bigram to 鳥, but 好き must NOT slice き off Kanji 好.
    const uint32_t eKi = b3.addEntry("き", "き", 1, 1, 0);
    b3.addEntry("ちょう", "超", 1, 1, 2200);
    const uint32_t eTori = b3.addEntry("ちょう", "鳥", 1, 1, 3000);
    b3.addBigram(eKi, eTori, -2200);
    // Boundary-cap test entries for rid=3 (conn(3,1)=12000, conn(3,4)=400, BOS->1=640, BOS->4=640):
    //   capped (prior-context): 田 = 2000 + min(12000, 640+800) = 3440 < 多 = 4000 + 400 = 4400 -> 田 wins.
    //   uncapped (intra-conversion): 田 = 2000 + 12000 = 14000 > 多 = 4000 + 400 = 4400 -> 多 wins.
    b3.setConn(0, 1, 640);
    b3.setConn(0, 4, 640);
    b3.addEntry("た", "田", 1, 1, 2000);
    b3.addEntry("た", "多", 4, 4, 4000);
    b3.addEntry("あ", "亜", 3, 3, 1800);

    const fs::path d3Path = tmp.path / "particle_disambig.dict";
    const auto d3Bytes = b3.build();
    {
      std::ofstream out(d3Path, std::ios::binary);
      out.write(reinterpret_cast<const char *>(d3Bytes.data()), static_cast<std::streamsize>(d3Bytes.size()));
    }
    JapanesePaths jp3;
    jp3.dictFile = d3Path.string();
    jp3.userDir = (tmp.path / "eng_particle").string();
    jp3.touch = false;
    auto e3 = makeJapanese(jp3);
    ASSERT_TRUE(e3->available());
    e3->applySettings(Settings{}, /*learning=*/false);

    e3->setContext("ユーモアの", "", false);
    typeAscii(*e3, "sensu");
    e3->key({kSpace});
    EXPECT_EQ(e3->preedit().text(), "センス");
    e3->clear();

    // Bigram from eNoFinal still activates after ユーモアの.
    e3->setContext("ユーモアの", "", false);
    typeAscii(*e3, "naka");
    e3->key({kSpace});
    EXPECT_EQ(e3->preedit().text(), "中");
    e3->clear();

    // Sequence setContext("き") -> setContext("好き") without clear() must NOT keep stale "き" via suffix shortcut!
    e3->setContext("き", "", false);
    typeAscii(*e3, "chou");
    e3->key({kSpace});
    EXPECT_EQ(e3->preedit().text(), "鳥");
    e3->key({kEscape});
    e3->key({kEscape});
    e3->setContext("好き", "", false);
    typeAscii(*e3, "chou");
    e3->key({kSpace});
    EXPECT_EQ(e3->preedit().text(), "超");
    e3->clear();

    // Own commit of "き" followed by cursor landing on "好き" must also reject the Kanji+okurigana suffix!
    typeAscii(*e3, "ki");
    e3->key({kSpace});
    e3->key({kReturn});
    EXPECT_EQ(e3->takeCommit(), "き");
    e3->setContext("好き", "", false);
    typeAscii(*e3, "chou");
    e3->key({kSpace});
    EXPECT_EQ(e3->preedit().text(), "超");
    e3->clear();

    // Touch Conversion: setContext() refreshes touchList_ so displayed candidates() and selectAt() agree!
    JapanesePaths touchJp3 = jp3;
    touchJp3.userDir = (tmp.path / "eng_touch_conv").string();
    touchJp3.touch = true;
    auto t3 = makeJapanese(touchJp3);
    ASSERT_TRUE(t3->available());
    t3->applySettings(Settings{}, /*learning=*/false);

    t3->setContext("", "", false);
    typeAscii(*t3, "naka");
    t3->key({kSpace});  // enter Touch Conversion: [0]=仲, [1]=奈加, [2]=中
    auto beforeList = t3->candidates(6);
    ASSERT_GE(beforeList.size(), 3u);
    EXPECT_EQ(beforeList[0].text, "仲");
    EXPECT_EQ(beforeList[1].text, "奈加");

    t3->setContext("ユーモアの", "", false);  // refreshes touchList_: [0]=仲, [1]=中, [2]=奈加
    auto afterList = t3->candidates(6);
    ASSERT_GE(afterList.size(), 3u);
    EXPECT_EQ(afterList[0].text, "仲");
    EXPECT_EQ(afterList[1].text, "中");
    t3->selectAt(1);
    EXPECT_EQ(t3->takeCommit(), afterList[1].text);

    // Also verify selectAt(0) agrees with afterList[0] after setContext() during Touch Conversion.
    t3->clear();
    t3->setContext("", "", false);
    typeAscii(*t3, "naka");
    t3->key({kSpace});
    t3->setContext("ユーモアの", "", false);
    auto afterList2 = t3->candidates(6);
    ASSERT_FALSE(afterList2.empty());
    t3->selectAt(0);
    EXPECT_EQ(t3->takeCommit(), afterList2[0].text);

    // Scoped +800 boundary POS cap: prior-context boundary (capBoundary=true) caps conn(3,1)=12000 so 田 wins,
    // while intra-conversion transitions (capBoundary=false in segmentCandidates & resizeSegment) keep raw connCost
    // so 多 wins cleanly.
    JaDict d3;
    ASSERT_TRUE(d3.openBuffer(d3Bytes));
    JaLattice lat3;
    lat3.init(&d3, /*touch=*/false);

    const PrevContext prev3{3, UINT32_MAX, ""};
    EXPECT_EQ(lat3.convert("た", nullptr, false, prev3).segments[0].surface, "田");
    const auto cappedCands = lat3.segmentCandidates("た", "ta", 3, 0, nullptr, false, 10, false, UINT32_MAX, {},
                                                    /*capBoundary=*/true);
    ASSERT_FALSE(cappedCands.empty());
    EXPECT_EQ(cappedCands[0].text, "田");

    const auto uncappedCands = lat3.segmentCandidates("た", "ta", 3, 0, nullptr, false, 10, false, UINT32_MAX, {},
                                                      /*capBoundary=*/false);
    ASSERT_FALSE(uncappedCands.empty());
    EXPECT_EQ(uncappedCands[0].text, "多");

    std::vector<BunsetsuSegment> segs(1);
    segs[0].startChar = 0;
    segs[0].endChar = 2;
    segs[0].reading = "あた";
    segs[0].surface = "あた";
    segs[0].lid = 3;
    segs[0].rid = 3;
    ASSERT_TRUE(lat3.resizeSegment(segs, 0, -1, "あた", nullptr, false));
    ASSERT_EQ(segs.size(), 2u);
    EXPECT_EQ(segs[0].surface, "亜");
    EXPECT_EQ(segs[1].surface, "多");
  }
}

TEST(JapaneseEngineTest, PcChineseAlignedNumberingDigitsPagingArrowsAndConversionPopup) {
  constexpr uint32_t kKp0 = 0xffb0;
  constexpr uint32_t kKp1 = 0xffb1;
  constexpr uint32_t kKp2 = 0xffb2;
  constexpr uint32_t kKp6 = 0xffb6;
  constexpr uint32_t kKpPageUp = 0xff9a;
  constexpr uint32_t kKpPageDown = 0xff9b;
  constexpr uint32_t kEisuToggle = 0xff30;

  // Build a fixture with 12 exact homophones plus prefix completions under "かん" (so predict() yields >= 12 items),
  // plus multi-segment words and prolonged-sound words.
  MiniJaDictBuilder b;
  const char *kanWords[12] = {"感", "観", "間", "館", "官", "管", "巻", "缶", "漢", "幹", "刊", "環"};
  for (int i = 0; i < 12; ++i) {
    b.addEntry("かん", kanWords[i], 1, 1, static_cast<int16_t>(2200 + i * 50));
    std::string sfx;
    appendUtf8(static_cast<char32_t>(0x3042 + i), sfx);
    b.addEntry("かん" + sfx, std::string("感") + std::to_string(i), 1, 1, static_cast<int16_t>(2600 + i * 40));
  }
  b.addEntry("らーめん", "ラーメン", 1, 1, 2200);
  b.addEntry("こーひー", "コーヒー", 1, 1, 2200);
  b.addEntry("わたし", "私", 1, 1, 2400);
  b.addEntry("わたし", "渡し", 1, 1, 2800);
  b.addEntry("は", "は", 2, 2, 1200);
  b.addEntry("がくせい", "学生", 1, 1, 2400);
  b.addEntry("がくせい", "学制", 1, 1, 2800);
  b.addEntry("です", "です", 3, 3, 1500);
  b.addEntry("かっこ", "括弧", 1, 1, 3000);
  b.addSymbol("かっこ", "「」", "鉤括弧", 0, -1);

  TempDir tmp("pc_zh_align");
  const fs::path dictPath = tmp.path / "ja.dict";
  {
    const auto bytes = b.build();
    std::ofstream f(dictPath, std::ios::binary);
    f.write(reinterpret_cast<const char *>(bytes.data()), static_cast<std::streamsize>(bytes.size()));
  }
  JapanesePaths paths{dictPath.string(), 0, 0, (tmp.path / "user").string(), "", /*touch=*/false};
  auto eng = makeJapanese(paths);
  ASSERT_TRUE(eng->available());
  eng->applySettings(Settings{}, /*learning=*/false);

  // 1. Precomposition digit pass-through: typing "2026" and keypad digits commits directly without entering Composition.
  typeAscii(*eng, "2026");
  EXPECT_FALSE(eng->composing());
  EXPECT_EQ(eng->takeCommit(), "2026");
  eng->key({kKp2});
  eng->key({kKp0});
  eng->key({kKp2});
  eng->key({kKp6});
  EXPECT_FALSE(eng->composing());
  EXPECT_EQ(eng->takeCommit(), "2026");

  // 2. Composition shows numbered labels 1..6 and cursor=0 immediately while preedit stays hiragana.
  typeAscii(*eng, "kann");
  EXPECT_TRUE(eng->composing());
  EXPECT_EQ(eng->preedit().text(), "かん");
  EXPECT_EQ(eng->highlighted(), 0);
  const auto allKan = eng->candidates(100);
  ASSERT_GE(allKan.size(), 12u);
  {
    const Page p = eng->page();
    ASSERT_EQ(p.items.size(), 6u);
    ASSERT_EQ(p.labels.size(), 6u);
    EXPECT_EQ(p.cursor, 0);
    EXPECT_FALSE(p.hasPrev);
    EXPECT_TRUE(p.hasNext);
    EXPECT_EQ(p.labels[0], "1. ");
    EXPECT_EQ(p.labels[5], "6. ");
    EXPECT_EQ(p.items[0].text, allKan[0].text);
    EXPECT_EQ(p.items[1].text, allKan[1].text);
    EXPECT_EQ(p.items[5].text, allKan[5].text);
  }

  // Out-of-range digit ('8' when pageSize==6) is swallowed cleanly without modifying romaji preedit.
  EXPECT_TRUE(eng->key({'8'}));
  EXPECT_TRUE(eng->composing());
  EXPECT_EQ(eng->preedit().text(), "かん");
  EXPECT_TRUE(eng->takeCommit().empty());

  // Pressing '2' commits candidate #2 immediately.
  EXPECT_TRUE(eng->key({'2'}));
  EXPECT_FALSE(eng->composing());
  EXPECT_EQ(eng->takeCommit(), allKan[1].text);

  // Keypad digit KP_1 in Composition commits candidate #1.
  typeAscii(*eng, "kann");
  EXPECT_TRUE(eng->key({kKp1}));
  EXPECT_FALSE(eng->composing());
  EXPECT_EQ(eng->takeCommit(), allKan[0].text);

  // 3. pageSize == 10 labels 10th slot as "0. " and pressing '0' / KP_0 commits candidate #10.
  {
    Settings s10;
    s10.pageSize = 10;
    eng->applySettings(s10, /*learning=*/false);
    typeAscii(*eng, "kann");
    const Page p10 = eng->page();
    ASSERT_EQ(p10.items.size(), 10u);
    ASSERT_EQ(p10.labels.size(), 10u);
    EXPECT_EQ(p10.labels[8], "9. ");
    EXPECT_EQ(p10.labels[9], "0. ");
    EXPECT_EQ(p10.items[9].text, allKan[9].text);
    EXPECT_TRUE(eng->key({'0'}));
    EXPECT_FALSE(eng->composing());
    EXPECT_EQ(eng->takeCommit(), allKan[9].text);

    typeAscii(*eng, "kann");
    EXPECT_TRUE(eng->key({kKp0}));
    EXPECT_FALSE(eng->composing());
    EXPECT_EQ(eng->takeCommit(), allKan[9].text);

    Settings s6;
    s6.pageSize = 6;
    eng->applySettings(s6, /*learning=*/false);
  }

  // 4. Page_Down / Page_Up / changePage() work directly in Composition and shift what 1-6 selects.
  typeAscii(*eng, "kann");
  eng->key({kPageDown});
  EXPECT_EQ(eng->preedit().text(), "かん");  // preedit stays hiragana while paging in Composition
  {
    const Page p2 = eng->page();
    ASSERT_EQ(p2.items.size(), 6u);
    EXPECT_TRUE(p2.hasPrev);
    EXPECT_EQ(p2.cursor, 0);
    EXPECT_EQ(p2.items[0].text, allKan[6].text);
    EXPECT_EQ(p2.labels[0], "1. ");
  }
  // Pressing '1' on page 2 commits item 6.
  EXPECT_TRUE(eng->key({'1'}));
  EXPECT_FALSE(eng->composing());
  EXPECT_EQ(eng->takeCommit(), allKan[6].text);

  // Also test KP_Page_Down / KP_Page_Up and changePage(), plus reset to page 0 on typing/backspacing.
  typeAscii(*eng, "kann");
  eng->key({kKpPageDown});
  EXPECT_EQ(eng->page().items[0].text, allKan[6].text);
  eng->key({kKpPageUp});
  EXPECT_EQ(eng->page().items[0].text, allKan[0].text);
  eng->changePage(true);
  EXPECT_EQ(eng->page().items[0].text, allKan[6].text);
  // Typing a key resets page cursor back to 0.
  typeAscii(*eng, "a");
  EXPECT_FALSE(eng->page().hasPrev);
  EXPECT_EQ(eng->page().cursor, 0);
  eng->clear();

  // 5. '-' is NEVER hijacked in Composition: ra-men -> ラーメン, ko-hi- -> コーヒー.
  typeAscii(*eng, "ra-men");
  EXPECT_EQ(eng->preedit().text(), "らーめn");
  ASSERT_FALSE(eng->page().empty());
  EXPECT_EQ(eng->page().items[0].text, "ラーメン");
  EXPECT_TRUE(eng->key({'1'}));
  EXPECT_EQ(eng->takeCommit(), "ラーメン");

  typeAscii(*eng, "ko-hi-");
  EXPECT_EQ(eng->preedit().text(), "こーひー");
  EXPECT_TRUE(eng->key({'1'}));
  EXPECT_EQ(eng->takeCommit(), "コーヒー");

  // 6. Down from Composition advances highlight from 0 -> 1 (not stuck on 0); Up wraps cleanly; Tab stays on 0.
  typeAscii(*eng, "kann");
  eng->key({kDown});
  EXPECT_EQ(eng->page().cursor, 1);
  EXPECT_EQ(eng->preedit().text(), "観");
  eng->key({kReturn});
  EXPECT_EQ(eng->takeCommit(), "観");

  typeAscii(*eng, "kann");
  const size_t totalKan = eng->candidates(100).size();
  ASSERT_GE(totalKan, 12u);
  eng->key({kUp});
  EXPECT_EQ(eng->highlighted(), static_cast<int>(totalKan - 1));
  eng->key({kEscape});  // back to Composition -> cursor resets to 0
  EXPECT_EQ(eng->page().cursor, 0);
  EXPECT_EQ(eng->preedit().text(), "かん");
  eng->key({kTab});  // Tab enters Prediction at current index 0 ("感")
  EXPECT_EQ(eng->page().cursor, 0);
  EXPECT_EQ(eng->preedit().text(), "感");
  // Out-of-range digit in Prediction is swallowed cleanly without committing or inserting.
  EXPECT_TRUE(eng->key({'9'}));
  EXPECT_TRUE(eng->composing());
  EXPECT_EQ(eng->preedit().text(), "感");
  EXPECT_TRUE(eng->takeCommit().empty());
  eng->key({'2'});
  EXPECT_FALSE(eng->composing());
  EXPECT_EQ(eng->takeCommit(), "観");

  // 7. Conversion: 1st Space shows numbered page at 0, 2nd Space advances to 1, single-segment digit commits immediately
  //    (with cursorOffset preserved for bracket symbols), multi-segment digit applies without committing whole sentence.
  typeAscii(*eng, "kann");
  eng->key({kSpace});
  EXPECT_EQ(eng->preedit().text(), "感");
  ASSERT_FALSE(eng->page().empty());
  EXPECT_EQ(eng->page().cursor, 0);
  EXPECT_EQ(eng->page().labels[0], "1. ");
  eng->key({kSpace});
  EXPECT_EQ(eng->preedit().text(), "観");
  EXPECT_EQ(eng->page().cursor, 1);
  // Out-of-range digit '9' in Conversion is swallowed cleanly.
  EXPECT_TRUE(eng->key({'9'}));
  EXPECT_TRUE(eng->composing());
  EXPECT_EQ(eng->preedit().text(), "観");
  // Pressing '3' commits "間" immediately on single-segment Conversion.
  EXPECT_TRUE(eng->key({'3'}));
  EXPECT_FALSE(eng->composing());
  EXPECT_EQ(eng->takeCommit(), "間");

  // Multi-segment Conversion: Left/Right/Home/End keep numbered page visible, and digit edits focused segment only.
  typeAscii(*eng, "watashihagakuseidesu");
  eng->key({kSpace});
  ASSERT_EQ(eng->preedit().segments.size(), 2u);
  EXPECT_FALSE(eng->page().empty());
  EXPECT_EQ(eng->page().cursor, 0);
  eng->key({kRight});
  EXPECT_TRUE(eng->preedit().segments[1].highlight);
  const Page seg1Page = eng->page();
  ASSERT_GE(seg1Page.items.size(), 2u);
  EXPECT_EQ(seg1Page.cursor, 0);
  EXPECT_EQ(seg1Page.labels[0], "1. ");
  // Select candidate #2 for segment 1 via digit '2': applies to seg 1 without prematurely committing the sentence!
  const std::string seg1Alt = seg1Page.items[1].text;
  EXPECT_TRUE(eng->key({'2'}));
  EXPECT_TRUE(eng->composing());
  EXPECT_EQ(eng->preedit().segments[1].text, seg1Alt);
  eng->key({kReturn});
  EXPECT_EQ(eng->takeCommit(), "私は" + seg1Alt);

  // 8. HalfAlnum mode lets digits pass into composition literally without numeric shortcut labels.
  eng->key({kEisuToggle});  // switch to HalfAlnum
  typeAscii(*eng, "abc123");
  EXPECT_TRUE(eng->composing());
  EXPECT_EQ(eng->preedit().text(), "abc123");
  EXPECT_TRUE(eng->page().labels.empty());
  eng->key({kReturn});
  EXPECT_EQ(eng->takeCommit(), "abc123");
  eng->key({kEisuToggle});  // back to Hiragana

  // 9. Shift-capitalized Latin runs preserve digits (Windows11, Abc1, MP3) and hide numeric labels.
  eng->key({'W', mod::Shift});
  typeAscii(*eng, "indows");
  EXPECT_EQ(eng->preedit().text(), "Windows");
  EXPECT_TRUE(eng->page().labels.empty());
  eng->key({'1'});
  EXPECT_TRUE(eng->composing());
  EXPECT_EQ(eng->preedit().text(), "Windows1");
  eng->key({'1'});
  EXPECT_EQ(eng->preedit().text(), "Windows11");
  eng->key({kReturn});
  EXPECT_EQ(eng->takeCommit(), "Windows11");

  eng->key({'A', mod::Shift});
  typeAscii(*eng, "bc1");
  EXPECT_TRUE(eng->composing());
  EXPECT_EQ(eng->preedit().text(), "Abc1");
  eng->key({kReturn});
  EXPECT_EQ(eng->takeCommit(), "Abc1");

  eng->key({'M', mod::Shift});
  eng->key({'P', mod::Shift});
  eng->key({'3'});
  EXPECT_TRUE(eng->composing());
  EXPECT_EQ(eng->preedit().text(), "MP3");
  eng->key({kReturn});
  EXPECT_EQ(eng->takeCommit(), "MP3");

  // 10. PC bracket-pair ("「」") commit via Composition digit and single-segment Conversion digit keeps
  //     cursorOffset=0 so Ctrl+Backspace undo deletes the entire 2-char pair (deleteBefore=2, deleteAfter=0).
  {
    typeAscii(*eng, "kakko");
    const Page cp = eng->page();
    int brIdx = -1;
    for (int i = 0; i < static_cast<int>(cp.items.size()); ++i) {
      if (cp.items[static_cast<size_t>(i)].text == "「」") {
        brIdx = i;
        break;
      }
    }
    ASSERT_GE(brIdx, 0);
    EXPECT_TRUE(eng->key({static_cast<uint32_t>('1' + brIdx)}));
    EXPECT_EQ(eng->takeCommit(), "「」");
    EXPECT_EQ(eng->takeEdit().cursor, 0);
    eng->setContext("「」", "", false);
    ASSERT_TRUE(eng->key({kBackSpace, mod::Ctrl}));
    const Edit ed1 = eng->takeEdit();
    EXPECT_EQ(ed1.deleteBefore, 2);
    EXPECT_EQ(ed1.deleteAfter, 0);
    eng->clear();

    // Same via single-segment Conversion numbered selection (flipping pages if symbol sits on page 2):
    typeAscii(*eng, "kakko");
    eng->key({kSpace});
    brIdx = -1;
    for (int pgTry = 0; pgTry < 3 && brIdx < 0; ++pgTry) {
      const Page cvp = eng->page();
      for (int i = 0; i < static_cast<int>(cvp.items.size()); ++i) {
        if (cvp.items[static_cast<size_t>(i)].text == "「」") {
          brIdx = i;
          break;
        }
      }
      if (brIdx < 0 && cvp.hasNext) eng->changePage(true);
    }
    ASSERT_GE(brIdx, 0);
    EXPECT_TRUE(eng->key({static_cast<uint32_t>('1' + brIdx)}));
    EXPECT_FALSE(eng->composing());
    EXPECT_EQ(eng->takeCommit(), "「」");
    EXPECT_EQ(eng->takeEdit().cursor, 0);
    eng->setContext("「」", "", false);
    ASSERT_TRUE(eng->key({kBackSpace, mod::Ctrl}));
    const Edit ed2 = eng->takeEdit();
    EXPECT_EQ(ed2.deleteBefore, 2);
    EXPECT_EQ(ed2.deleteAfter, 0);
    eng->clear();
  }

  // 11. Conversion hidden-window digit fallback (e.g. after F10) resets undoSnapshot_ so undo() cannot corrupt text.
  typeAscii(*eng, "kann");
  eng->key({kF10});
  EXPECT_EQ(eng->preedit().text(), "kann");
  EXPECT_TRUE(eng->page().empty());
  EXPECT_TRUE(eng->key({'2'}));
  EXPECT_FALSE(eng->composing());
  EXPECT_EQ(eng->takeCommit(), "kann2");
  EXPECT_FALSE(eng->undo());
}

// #848: PC Japanese predict() preserves exact 1-best conversions when they beat completions and orders
// remaining non-fallback candidates longest-first (descending character length) across pages, while
// Touch keeps cost-based ordering for mobile LM scoring and PC segmentCandidates() keeps single-word
// kanji grouped ahead of multi-piece splits and kana echoes.
TEST(JaLatticeTest, PcCandidateLengthOrderingAcrossPagesAndExactPreservation) {
  MiniJaDictBuilder b;
  // "かん" where completions outscore 1-char exact ("管理" cost 2200 + 240 + 950 = 3390 < "干" 4600):
  // 3-char completion ("関する") has slightly higher cost than 2-char ("管理"), yet PC orders 3 -> 2 -> 1.
  b.addEntry("かん", "干", 1, 1, 4600);
  b.addEntry("かん", "甘", 1, 1, 4700);
  b.addEntry("かんり", "管理", 1, 1, 2200);
  b.addEntry("かんけい", "関係", 1, 1, 2300);
  b.addEntry("かんする", "関する", 1, 1, 2600);
  b.addEntry("かんじる", "感じる", 1, 1, 2700);

  // "とうきょう" where exact 2-char "東京" beats all completions (stays #0), while completions + weaker
  // exacts descend 4-char -> 3-char -> 2-char, and ultra-weak 9-char completions are filtered out.
  b.addEntry("とうきょう", "東京", 5, 5, 2200);
  b.addEntry("とうきょう", "東境", 1, 1, 6200);
  b.addEntry("とうきょうと", "東京都", 5, 5, 2800);
  b.addEntry("とうきょうえき", "東京駅", 5, 5, 3100);
  b.addEntry("とうきょうだいがく", "東京大学", 5, 5, 3300);
  b.addEntry("とうきょうおぶすきゅあ", "東京オブスキュア長", 1, 1, 6750);  // > best + 5500 after depth penalty

  // "きょう" for PC segmentCandidates(): single-word kanji ahead of multi-piece splits & kana echoes.
  b.addEntry("きょう", "今日", 1, 1, 2200);
  b.addEntry("きょう", "きょう", 1, 1, 2500);
  b.addEntry("きょう", "教", 1, 1, 3000);
  b.addEntry("きょう", "強", 1, 1, 3100);
  b.addEntry("きょ", "虚", 1, 1, 2100);
  b.addEntry("う", "う", 1, 1, 2100);

  JaDict dict;
  ASSERT_TRUE(dict.openBuffer(b.build()));

  JaLattice pcLat;
  pcLat.init(&dict, /*touch=*/false);
  JaLattice touchLat;
  touchLat.init(&dict, /*touch=*/true);

  auto checkPoolDescending = [](const std::vector<JaCandidate> &cands, size_t startIdx, std::string_view reading,
                                std::string_view raw) {
    const std::string kata = hiraganaToKatakana(reading);
    size_t prevLen = SIZE_MAX;
    bool inFallback = false;
    for (size_t i = startIdx; i < cands.size(); ++i) {
      const std::string &t = cands[i].text;
      if (t == reading || t == kata || (!raw.empty() && t == raw)) {
        inFallback = true;
        continue;
      }
      if (inFallback) continue;
      const size_t len = utf8CharCount(t);
      EXPECT_LE(len, prevLen) << "length increased at index " << i << ": " << cands[i - 1].text << " (" << prevLen
                              << ") -> " << t << " (" << len << ")";
      prevLen = len;
    }
  };

  // 1. "かん": PC orders 3-char -> 2-char -> 1-char monotonically; Touch keeps cost-first ("管理" #0).
  const auto pcKan = pcLat.predict("かん", "kann", nullptr, true, 18, false);
  ASSERT_GE(pcKan.size(), 6u);
  EXPECT_EQ(pcKan[0].text, "関する");
  EXPECT_EQ(pcKan[1].text, "感じる");
  EXPECT_EQ(pcKan[2].text, "管理");
  EXPECT_EQ(pcKan[3].text, "関係");
  EXPECT_EQ(pcKan[4].text, "干");
  EXPECT_EQ(pcKan[5].text, "甘");
  checkPoolDescending(pcKan, 0, "かん", "kann");

  const auto touchKan = touchLat.predict("かん", "kann", nullptr, true, 18, false);
  ASSERT_FALSE(touchKan.empty());
  EXPECT_EQ(touchKan[0].text, "管理");

  // 2. "とうきょう": exact "東京" stays #0, then 4-char ("東京大学") -> 3-char ("東京都", "東京駅") -> 2-char ("東境"),
  //    and ultra-weak 9-char completion is filtered out.
  const auto pcTokyo = pcLat.predict("とうきょう", "toukyou", nullptr, true, 18, false);
  ASSERT_GE(pcTokyo.size(), 5u);
  EXPECT_EQ(pcTokyo[0].text, "東京");
  EXPECT_EQ(pcTokyo[1].text, "東京大学");
  EXPECT_EQ(pcTokyo[2].text, "東京都");
  EXPECT_EQ(pcTokyo[3].text, "東京駅");
  EXPECT_EQ(pcTokyo[4].text, "東境");
  EXPECT_TRUE(std::ranges::none_of(pcTokyo, [](const JaCandidate &c) { return c.text == "東京オブスキュア長"; }));
  checkPoolDescending(pcTokyo, 1, "とうきょう", "toukyou");

  // 3. PC segmentCandidates("きょう"): single-word kanji ("今日", "教", "強") grouped ahead of kana echo "きょう"
  //    and multi-piece split "虚う".
  const auto segKyou = pcLat.segmentCandidates("きょう", "kyou", 0, 0, nullptr, true, 20, false);
  ASSERT_GE(segKyou.size(), 4u);
  EXPECT_EQ(segKyou[0].text, "今日");
  EXPECT_EQ(segKyou[1].text, "教");
  EXPECT_EQ(segKyou[2].text, "強");

#ifdef JA_DICT
  if (fs::exists(JA_DICT)) {
    JaDict realDict;
    ASSERT_TRUE(realDict.openFile(JA_DICT));
    JaLattice realPc;
    realPc.init(&realDict, /*touch=*/false);

    // Completions beat exact: entire non-fallback pool descends monotonically (3-char -> 2-char -> 1-char).
    checkPoolDescending(realPc.predict("かん", "kann", nullptr, true, 18, false), 0, "かん", "kann");

    // Exact 1-best beats completions: exact #0 stays #0, and remaining non-fallback pool descends monotonically.
    for (const auto &[read, raw, wantTop] : std::vector<std::tuple<const char *, const char *, const char *>>{
             {"きょう", "kyou", "今日"},
             {"にほん", "nihon", "日本"},
             {"にほんご", "nihongo", "日本語"},
             {"とうきょう", "toukyou", "東京"},
             {"がくせい", "gakusei", "学生"},
             {"わたし", "watashi", "私"},
         }) {
      const auto preds = realPc.predict(read, raw, nullptr, true, 18, false);
      ASSERT_FALSE(preds.empty()) << read;
      EXPECT_EQ(preds[0].text, wantTop) << read;
      checkPoolDescending(preds, 1, read, raw);
    }
  }
#endif
}
