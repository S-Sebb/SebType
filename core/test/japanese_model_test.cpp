// SebType core: unit tests for withJapaneseModel (core/src/japanese_model.cpp, #565). Apache-2.0, SebType.
#include <sebtype/hosts.h>
#include <sebtype/recent_context.h>

#include "ja_dict.h"
#include "ja_internal.h"
#include "ja_store.h"

#include <gtest/gtest.h>

#include <algorithm>
#include <atomic>
#include <chrono>
#include <condition_variable>
#include <filesystem>
#include <fstream>
#include <map>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

using namespace sebtype;
using namespace sebtype::ja;
namespace fs = std::filesystem;

namespace {

constexpr uint32_t kSpace = 0x0020;
constexpr uint32_t kBackSpace = 0xff08;
constexpr uint32_t kReturn = 0xff0d;
constexpr uint32_t kLeft = 0xff51;
constexpr uint32_t kRight = 0xff53;
constexpr uint32_t kF6 = 0xffc3;
constexpr uint32_t kF7 = 0xffc4;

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

// Compact in-memory SBJA v1 fixture builder for testing withJapaneseModel over real KanaKanjiEngine.
class MiniJaDict {
 public:
  static constexpr uint32_t kPosCount = 6;
  MiniJaDict() {
    conn_.assign(kPosCount * kPosCount, 2048);
    conn_[0] = 0;
    setConn(0, 1, 640);
    setConn(0, 4, 704);
    setConn(1, 2, 128);
    setConn(2, 1, 512);
    setConn(2, 4, 448);
    setConn(1, 3, 192);
    setConn(4, 3, 192);
    setConn(1, 0, 512);
    setConn(2, 0, 1024);
    setConn(3, 0, 256);
    setConn(4, 0, 512);
    bnd_.assign(kPosCount * kPosCount, true);
    bnd_[1 * kPosCount + 2] = false;
    bnd_[1 * kPosCount + 3] = false;
    bnd_[4 * kPosCount + 3] = false;
  }
  void setConn(uint16_t rid, uint16_t lid, int16_t cost) { conn_[rid * kPosCount + lid] = cost; }
  void addEntry(std::string reading, std::string surface, uint16_t lid, uint16_t rid, int16_t cost) {
    entries_.push_back({std::move(reading), std::move(surface), lid, rid, cost});
  }

  std::vector<uint8_t> build() const {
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
      if (e.surface == e.reading) off = kSurfEqReading;
      else if (e.surface == hiraganaToKatakana(e.reading)) off = kSurfEqKatakana;
      else std::tie(off, len) = intern(e.surface);
      appendU32(entrSec, off);
      appendU16(entrSec, len);
      appendU16(entrSec, e.lid);
      appendU16(entrSec, e.rid);
      appendI16(entrSec, e.cost);
      std::vector<uint8_t> key;
      EXPECT_TRUE(encodeReading(e.reading, key));
      postByKey[key].push_back(i);
    }
    for (auto &[k, vec] : postByKey)
      std::sort(vec.begin(), vec.end(), [&](uint32_t a, uint32_t b) { return entries_[a].cost < entries_[b].cost; });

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

    std::vector<uint8_t> trieNodesBuf;
    std::vector<uint32_t> edgeTargets;
    std::vector<uint8_t> edgeKeys;
    std::vector<uint32_t> postsFlat;
    for (size_t i = 0; i < tnodes.size(); ++i) {
      const uint32_t cs = static_cast<uint32_t>(edgeTargets.size());
      for (const auto &[b, child] : tnodes[i].ch) {
        edgeTargets.push_back(static_cast<uint32_t>(child));
        edgeKeys.push_back(b);
      }
      const uint32_t ps = static_cast<uint32_t>(postsFlat.size());
      for (uint32_t p : tnodes[i].posts) postsFlat.push_back(p);
      appendU32(trieNodesBuf, cs);
      appendU32(trieNodesBuf, ps);
      appendU16(trieNodesBuf, static_cast<uint16_t>(tnodes[i].ch.size()));
      appendU16(trieNodesBuf, static_cast<uint16_t>(tnodes[i].posts.size()));
    }
    std::vector<uint8_t> trieSec;
    appendU32(trieSec, static_cast<uint32_t>(tnodes.size()));
    appendU32(trieSec, static_cast<uint32_t>(edgeTargets.size()));
    appendU32(trieSec, 0);
    appendU32(trieSec, 0);
    trieSec.insert(trieSec.end(), trieNodesBuf.begin(), trieNodesBuf.end());
    for (uint32_t t : edgeTargets) appendU32(trieSec, t);
    trieSec.insert(trieSec.end(), edgeKeys.begin(), edgeKeys.end());

    std::vector<uint8_t> postSec;
    for (uint32_t p : postsFlat) appendU32(postSec, p);
    std::vector<uint8_t> strpSec(strp.begin(), strp.end());

    // CONN
    std::vector<int16_t> rowMode(kPosCount, 2048);
    std::vector<uint32_t> rowValStart(kPosCount, 0);
    std::vector<uint16_t> rowBlockRank;
    std::vector<uint64_t> bitWords;
    std::vector<uint8_t> nonModeVals;
    for (uint32_t r = 0; r < kPosCount; ++r) {
      rowValStart[r] = static_cast<uint32_t>(nonModeVals.size());
      rowBlockRank.push_back(0);
      uint64_t w = 0;
      for (uint32_t c = 0; c < kPosCount; ++c) {
        int16_t v = conn_[r * kPosCount + c];
        if (v != rowMode[r]) {
          w |= (1ull << c);
          nonModeVals.push_back(static_cast<uint8_t>((v + 32) / 64));
        }
      }
      bitWords.push_back(w);
    }
    std::vector<uint8_t> connSec;
    appendU32(connSec, kPosCount);
    appendU32(connSec, 1);
    appendU32(connSec, 1);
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

    // BNDS
    std::vector<uint8_t> bndsSec;
    const uint32_t bitBytes = (kPosCount * kPosCount + 7) / 8;
    appendU32(bndsSec, kPosCount);
    appendU32(bndsSec, kPosCount);
    appendU32(bndsSec, kPosCount);
    appendU32(bndsSec, bitBytes);
    for (uint32_t i = 0; i < kPosCount; ++i) appendU16(bndsSec, 0);
    for (uint32_t i = 0; i < kPosCount; ++i) appendU16(bndsSec, 0);
    for (uint32_t i = 0; i < kPosCount; ++i) appendU16(bndsSec, static_cast<uint16_t>(i));
    for (uint32_t i = 0; i < kPosCount; ++i) appendU16(bndsSec, static_cast<uint16_t>(i));
    std::vector<uint8_t> bits(bitBytes, 0);
    for (uint32_t r = 0; r < kPosCount; ++r)
      for (uint32_t c = 0; c < kPosCount; ++c)
        if (bnd_[r * kPosCount + c]) {
          uint32_t idx = r * kPosCount + c;
          bits[idx >> 3] |= static_cast<uint8_t>(1u << (idx & 7));
        }
    bndsSec.insert(bndsSec.end(), bits.begin(), bits.end());

    // USRP
    std::vector<uint8_t> usrpSec;
    appendU32(usrpSec, 2);
    appendU32(usrpSec, 0);
    appendU32(usrpSec, 0);
    appendU32(usrpSec, 0);
    for (uint16_t pt : {uint16_t(0), uint16_t(1)}) {
      appendU16(usrpSec, pt);
      appendU16(usrpSec, 1);
      appendU16(usrpSec, 1);
      appendI16(usrpSec, 2500);
    }

    struct Sec {
      const char *tag;
      std::vector<uint8_t> data;
      uint32_t count;
    };
    std::vector<Sec> secs = {
        {"TRIE", trieSec, static_cast<uint32_t>(tnodes.size())},
        {"POST", postSec, static_cast<uint32_t>(postsFlat.size())},
        {"ENTR", entrSec, static_cast<uint32_t>(entries_.size())},
        {"STRP", strpSec, static_cast<uint32_t>(strpSec.size())},
        {"CONN", connSec, kPosCount},
        {"BNDS", bndsSec, kPosCount},
        {"USRP", usrpSec, 2},
    };
    const uint32_t headerSize = 24;
    const uint32_t tableSize = static_cast<uint32_t>(secs.size() * 16);
    uint32_t cur = headerSize + tableSize;
    while (cur % 8 != 0) ++cur;
    std::vector<uint8_t> descs, payload;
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
    std::vector<uint8_t> out;
    out.insert(out.end(), {'S', 'B', 'J', 'A'});
    appendU32(out, kJaDictVersion);
    appendU32(out, 0);
    appendU32(out, cur);
    appendU32(out, 0);
    appendU32(out, static_cast<uint32_t>(secs.size()));
    out.insert(out.end(), descs.begin(), descs.end());
    while (out.size() % 8 != 0) out.push_back(0);
    out.insert(out.end(), payload.begin(), payload.end());
    const uint32_t crc = crc32(out.data(), out.size());
    for (int i = 0; i < 4; ++i) out[16 + i] = static_cast<uint8_t>((crc >> (i * 8)) & 0xFF);
    return out;
  }

 private:
  struct Entry {
    std::string reading, surface;
    uint16_t lid, rid;
    int16_t cost;
  };
  std::vector<Entry> entries_;
  std::vector<int16_t> conn_;
  std::vector<bool> bnd_;
};

// Minimal fake Engine (without ModelBridge) for testing async stale-tap, learned precedence, and fallback.
class FakeJaEngine final : public Engine {
 public:
  bool key(const Key &k) override {
    if (k.release) return false;
    if (k.sym == kBackSpace) {
      if (input_.empty()) return false;
      input_.pop_back();
      return true;
    }
    if (k.sym >= 0x20 && k.sym < 0x7f) {
      input_.push_back(static_cast<char>(k.sym));
      return true;
    }
    return false;
  }
  std::string takeCommit() override { return std::exchange(commit_, {}); }
  Preedit preedit() override {
    Preedit p;
    if (!input_.empty()) p.segments.push_back({input_, true, false});
    return p;
  }
  bool composing() override { return !input_.empty(); }
  std::string input() override { return input_; }
  void flush() override {
    commit_ += input_;
    input_.clear();
  }
  void clear() override { input_.clear(); }
  int pageSize() override { return 6; }
  std::vector<Candidate> candidates(int max) override {
    std::vector<Candidate> out;
    const auto &src = input_.empty() ? nexts : words[input_];
    for (size_t i = 0; i < src.size() && static_cast<int>(out.size()) < max; ++i) out.push_back(src[i]);
    return out;
  }
  void selectAt(int index) override {
    const auto cands = candidates(40);
    if (index >= 0 && index < static_cast<int>(cands.size())) {
      picks.push_back(cands[static_cast<size_t>(index)].text);
      commit_ += cands[static_cast<size_t>(index)].text;
      input_.clear();
    }
  }
  void learn(const std::string &code, const std::string &text) override { taught.push_back(code + "\t" + text); }
  bool latin() override { return latin_; }
  void setLatin(bool on) override { latin_ = on; }
  bool alternate() override { return alt_; }
  void setAlternate(bool on) override { alt_ = on; }

  std::map<std::string, std::vector<Candidate>> words;
  std::vector<Candidate> nexts;
  std::vector<std::string> picks;
  std::vector<std::string> taught;
  std::string input_;
  std::string commit_;
  bool latin_ = false;
  bool alt_ = false;
};

struct TempDir {
  fs::path path;
  explicit TempDir(const std::string &tag) {
    path = fs::temp_directory_path() /
           ("sebtype-jamodel-test-" + tag + "-" +
            std::to_string(std::chrono::steady_clock::now().time_since_epoch().count()));
    fs::create_directories(path);
  }
  ~TempDir() {
    std::error_code ec;
    fs::remove_all(path, ec);
  }
};

std::string writeFixtureDict(const fs::path &dir) {
  MiniJaDict d;
  // Homophones intentionally ordered with equal/suboptimal base cost so LM must disambiguate by context!
  d.addEntry("きく", "聞く", 4, 4, 3000);
  d.addEntry("きく", "聴く", 4, 4, 3200);
  d.addEntry("きく", "効く", 4, 4, 3300);
  d.addEntry("はし", "端", 1, 1, 3000);
  d.addEntry("はし", "橋", 1, 1, 3100);
  d.addEntry("はし", "箸", 1, 1, 3200);
  d.addEntry("わたし", "私", 1, 1, 2200);
  d.addEntry("は", "は", 2, 2, 800);
  d.addEntry("を", "を", 2, 2, 800);
  d.addEntry("が", "が", 2, 2, 800);
  d.addEntry("に", "に", 2, 2, 800);
  d.addEntry("おんがく", "音楽", 1, 1, 2400);
  d.addEntry("くすり", "薬", 1, 1, 2400);
  d.addEntry("かわ", "川", 1, 1, 2400);
  d.addEntry("にほんご", "日本語", 1, 1, 2200);
  d.addEntry("しんかんせん", "新幹線", 1, 1, 2200);
  d.addEntry("きょう", "今日", 1, 1, 2200);
  d.addEntry("てんき", "天気", 1, 1, 2400);
  const auto bytes = d.build();
  const fs::path p = dir / "mini.dict";
  std::ofstream out(p, std::ios::binary);
  out.write(reinterpret_cast<const char *>(bytes.data()), static_cast<std::streamsize>(bytes.size()));
  return p.string();
}

void typeAscii(Engine &e, std::string_view s) {
  for (char c : s) e.key({static_cast<uint32_t>(static_cast<unsigned char>(c)), 0, false});
}

}  // namespace

// 1. Context-dependent homophone rescoring on PC Space conversion (preserving multi-bunsetsu segments!).
TEST(JapaneseModelTest, PcConversionRescoresHomophonesAndPreservesSegments) {
  TempDir td("pc-homo");
  const std::string dictPath = writeFixtureDict(td.path);

  JapanesePaths jp{dictPath, 0, 0, (td.path / "user").string(), "", /*touch=*/false};
  JapaneseModelPaths mp;
  mp.model = JA_MODEL;
  mp.threads = 2;
  mp.synchronous = true;
  mp.nextWords = false;
  mp.fieldText = true;
  auto eng = withJapaneseModel(makeJapanese(jp), mp, nullptr);
  ASSERT_TRUE(eng->available());
  eng->applySettings(Settings{}, /*learning=*/false);

  // "音楽を聴く" vs "薬が効く" (two bunsetsu: 音楽を | 聴く, 薬が | 効く)
  typeAscii(*eng, "ongakuwokiku");
  eng->key({kSpace, 0, false});
  const Preedit p1 = eng->preedit();
  EXPECT_EQ(p1.text(), "音楽を聴く");
  ASSERT_EQ(p1.segments.size(), 2u);
  EXPECT_EQ(p1.segments[0].text, "音楽を");
  EXPECT_EQ(p1.segments[1].text, "聴く");

  // Segment navigation & F7 Katakana transform must NOT be overwritten by LM.
  eng->key({kRight, 0, false});
  EXPECT_TRUE(eng->preedit().segments[1].highlight);
  eng->key({kF7, 0, false});
  EXPECT_EQ(eng->preedit().text(), "音楽をキク");

  // Enter commits, Ctrl+Backspace undoes cleanly.
  eng->key({kReturn, 0, false});
  EXPECT_EQ(eng->takeCommit(), "音楽をキク");
  eng->setContext("音楽をキク", "", false);
  EXPECT_TRUE(eng->key({kBackSpace, mod::Ctrl, false}));
  EXPECT_TRUE(eng->composing());
  eng->clear();
  eng->setContext("", "", false);

  // "薬が効く"
  typeAscii(*eng, "kusurigakiku");
  eng->key({kSpace, 0, false});
  EXPECT_EQ(eng->preedit().text(), "薬が効く");
}

// 2. Touch mode rescoring, prefix completion (generate()), and post-commit nextWords().
TEST(JapaneseModelTest, TouchRescoringPrefixCompletionAndNextWords) {
  TempDir td("touch");
  const std::string dictPath = writeFixtureDict(td.path);

  JapanesePaths jp{dictPath, 0, 0, (td.path / "user").string(), "", /*touch=*/true};
  JapaneseModelPaths mp;
  mp.model = JA_MODEL;
  mp.threads = 2;
  mp.synchronous = true;
  mp.nextWords = true;
  mp.fieldText = true;
  auto eng = withJapaneseModel(makeJapanese(jp), mp, nullptr);
  ASSERT_TRUE(eng->available());
  eng->applySettings(Settings{}, /*learning=*/false);

  // Homophone disambiguation in Touch mode with context
  eng->setContext("薬が", "", false);
  typeAscii(*eng, "kiku");
  auto cands = eng->candidates(10);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "効く");

  // Prefix completion: "東京から" + "shinkan" -> "新幹線"
  eng->clear();
  eng->setContext("東京から", "", false);
  typeAscii(*eng, "shinkan");
  cands = eng->candidates(10);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "新幹線");

  // Post-commit zero-query nextWords(): "今日はいい" -> "天気"
  eng->clear();
  eng->setContext("今日はいい", "", false);
  auto nexts = eng->candidates(10);
  ASSERT_FALSE(nexts.empty());
  EXPECT_EQ(nexts[0].text, "天気");
  eng->selectAt(0);
  EXPECT_EQ(eng->takeCommit(), "天気");
}

// 3. Learned words & My words stay ahead of unlearned LM suggestions (PC & Touch).
TEST(JapaneseModelTest, LearnedWordsAndMyWordsStayAheadOfLm) {
  TempDir td("learned");
  const std::string dictPath = writeFixtureDict(td.path);
  const fs::path userDir = td.path / "user";
  fs::create_directories(userDir);
  {
    std::ofstream mw(userDir / "ja_my_words.tsv");
    mw << "はし\tマイ箸\t名詞\tpersonal\n";
  }

  JapanesePaths jp{dictPath, 0, 0, userDir.string(), "", /*touch=*/true};
  JapaneseModelPaths mp;
  mp.model = JA_MODEL;
  mp.threads = 2;
  mp.synchronous = true;
  mp.nextWords = true;
  mp.fieldText = true;
  auto eng = withJapaneseModel(makeJapanese(jp), mp, nullptr);
  eng->setContext("川に", "", false);  // LM strongly prefers "橋" here
  typeAscii(*eng, "hashi");
  const auto cands = eng->candidates(10);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "マイ箸");
  EXPECT_TRUE(cands[0].learned);
}

// 4. Async worker & strict stale-tap validation: tapping an index from a superseded revision NEVER commits wrong word!
TEST(JapaneseModelTest, StaleTapAfterInputChangeOrCommitIsRejected) {
  std::mutex mu;
  std::condition_variable cv;
  int readyCount = 0;

  auto fake = std::make_unique<FakeJaEngine>();
  FakeJaEngine *raw = fake.get();
  raw->words["きく"] = {{"聞く", {}, false}, {"聴く", {}, false}, {"効く", {}, false}};
  raw->words["はし"] = {{"端", {}, false}, {"橋", {}, false}, {"箸", {}, false}};

  JapaneseModelPaths mp;
  mp.model = JA_MODEL;
  mp.threads = 1;
  mp.rankDelay = std::chrono::milliseconds(80);
  mp.synchronous = false;
  mp.nextWords = true;
  mp.fieldText = true;

  auto eng = withJapaneseModel(std::move(fake), mp, [&] {
    std::lock_guard g(mu);
    ++readyCount;
    cv.notify_all();
  });

  // Set context & type "きく", wait for async LM ranking to finish.
  eng->setContext("薬が", "", false);
  raw->input_ = "きく";
  eng->setContext("薬が", "", false);  // triggers changed() for "きく"
  {
    std::unique_lock l(mu);
    ASSERT_TRUE(cv.wait_for(l, std::chrono::seconds(15), [&] { return readyCount >= 1; }));
  }
  const auto list1 = eng->candidates(10);
  ASSERT_FALSE(list1.empty());
  EXPECT_EQ(list1[0].text, "効く");

  // Now input changes to "はし" (advancing rev_), while rankDelay keeps the new LM list in flight.
  // Tapping index 0 against the stale shown_ ("効く") MUST be rejected!
  raw->input_ = "はし";
  eng->setContext("川に", "", false);
  eng->selectAt(0);
  EXPECT_TRUE(eng->takeCommit().empty());
  EXPECT_TRUE(raw->picks.empty());
  EXPECT_EQ(raw->input_, "はし");

  // Also test stale tap after clear(): shown_ was composing, now not composing -> MUST reject.
  const int beforeReady = readyCount;
  {
    std::unique_lock l(mu);
    ASSERT_TRUE(cv.wait_for(l, std::chrono::seconds(15), [&] { return readyCount > beforeReady; }));
  }
  const auto list2 = eng->candidates(10);
  ASSERT_FALSE(list2.empty());
  EXPECT_EQ(list2[0].text, "橋");

  eng->clear();
  eng->selectAt(0);  // stale tap after clear (shownComposing_=true, nowComposing=false) -> rejected!
  EXPECT_TRUE(eng->takeCommit().empty());
  EXPECT_TRUE(raw->picks.empty());
}

// 5. Password field never sends context or produces LM next-word leaks, and missing model falls back cleanly.
TEST(JapaneseModelTest, PasswordPrivacyAndMissingModelFallbackAndCleanShutdown) {
  TempDir td("priv");
  const std::string dictPath = writeFixtureDict(td.path);

  // Missing model path -> graceful fallback to base KanaKanjiEngine without crashing.
  {
    JapanesePaths jp{dictPath, 0, 0, (td.path / "u1").string(), "", /*touch=*/true};
    JapaneseModelPaths mp;
    mp.model = (td.path / "nonexistent.sblm").string();
    mp.synchronous = true;
    auto eng = withJapaneseModel(makeJapanese(jp), mp, nullptr);
    ASSERT_TRUE(eng->available());
    typeAscii(*eng, "nihongo");
    const auto cands = eng->candidates(5);
    ASSERT_FALSE(cands.empty());
    EXPECT_EQ(cands[0].text, "日本語");
  }

  // Password field suppresses LM context & nextWords.
  {
    JapanesePaths jp{dictPath, 0, 0, (td.path / "u2").string(), "", /*touch=*/true};
    JapaneseModelPaths mp;
    mp.model = JA_MODEL;
    mp.threads = 1;
    mp.synchronous = true;
    mp.nextWords = true;
    mp.fieldText = true;
    auto eng = withJapaneseModel(makeJapanese(jp), mp, nullptr);
    eng->setField(Field::Password);
    eng->setContext("今日はいい", "", false);
    EXPECT_TRUE(eng->candidates(10).empty());
  }

  // Clean destruction while an async job is still in flight (no hang, no crash, no late ready callback).
  {
    std::atomic<bool> destroyed{false};
    std::atomic<bool> lateReady{false};
    JapanesePaths jp{dictPath, 0, 0, (td.path / "u3").string(), "", /*touch=*/true};
    JapaneseModelPaths mp;
    mp.model = JA_MODEL;
    mp.threads = 1;
    mp.rankDelay = std::chrono::milliseconds(150);
    mp.synchronous = false;
    {
      auto eng = withJapaneseModel(makeJapanese(jp), mp, [&] {
        if (destroyed.load()) lateReady.store(true);
      });
      eng->setContext("音楽を", "", false);
      typeAscii(*eng, "kiku");
    }
    destroyed.store(true);
    std::this_thread::sleep_for(std::chrono::milliseconds(50));
    EXPECT_FALSE(lateReady.load());
  }

  // requireModel=true causes available() to return false when .sblm cannot load.
  {
    JapanesePaths jp{dictPath, 0, 0, (td.path / "u4").string(), "", /*touch=*/true};
    JapaneseModelPaths mp;
    mp.model = (td.path / "nonexistent.sblm").string();
    mp.requireModel = true;
    auto eng = withJapaneseModel(makeJapanese(jp), mp, nullptr);
    EXPECT_FALSE(eng->available());
  }
}

// 6. P1.1: Stale Touch tap into Field::Password or after idle context change MUST NOT commit.
TEST(JapaneseModelTest, StaleTapIntoPasswordOrIdleContextChangeCommitsNothing) {
  TempDir td("stale-pw");
  const std::string dictPath = writeFixtureDict(td.path);

  JapanesePaths jp{dictPath, 0, 0, (td.path / "user").string(), "", /*touch=*/true};
  JapaneseModelPaths mp;
  mp.model = JA_MODEL;
  mp.threads = 2;
  mp.synchronous = true;
  mp.nextWords = true;
  mp.fieldText = true;
  auto eng = withJapaneseModel(makeJapanese(jp), mp, nullptr);
  ASSERT_TRUE(eng->available());
  eng->applySettings(Settings{}, /*learning=*/false);

  // Show next-word candidates after "お世話になっており" (includes "ます").
  eng->setContext("お世話になっており", "", false);
  const auto nexts = eng->candidates(10);
  ASSERT_FALSE(nexts.empty());

  // Switch into Field::Password, then deliver a stale tap selectAt(0): MUST commit nothing!
  eng->setField(Field::Password);
  eng->selectAt(0);
  EXPECT_TRUE(eng->takeCommit().empty());

  // Switch back to Field::Text, populate next-word candidates again, then change idle context.
  eng->setField(Field::Text);
  eng->setContext("今日はいい", "", false);
  ASSERT_FALSE(eng->candidates(10).empty());
  eng->setContext("別の文脈", "", false);
  // Stale tap before UI refreshes candidates for the new idle context MUST commit nothing!
  eng->selectAt(0);
  EXPECT_TRUE(eng->takeCommit().empty());
}

// 7. P1.4: Undo right after tapping an LM-only next word cleanly deletes ONLY that next word.
TEST(JapaneseModelTest, UndoAfterLmOnlyNextWordLeavesPreviousCommitClean) {
  TempDir td("undo-lm-next");
  const std::string dictPath = writeFixtureDict(td.path);

  JapanesePaths jp{dictPath, 0, 0, (td.path / "user").string(), "", /*touch=*/true};
  JapaneseModelPaths mp;
  mp.model = JA_MODEL;
  mp.threads = 2;
  mp.synchronous = true;
  mp.nextWords = true;
  mp.fieldText = true;
  auto eng = withJapaneseModel(makeJapanese(jp), mp, nullptr);
  ASSERT_TRUE(eng->available());
  eng->applySettings(Settings{}, /*learning=*/false);

  // Type and commit "今日" + "は" via Touch candidate taps so base_ has an undo snapshot for "は".
  typeAscii(*eng, "kyou");
  auto cands = eng->candidates(10);
  ASSERT_FALSE(cands.empty());
  int kyouIdx = -1;
  for (int i = 0; i < static_cast<int>(cands.size()); ++i) {
    if (cands[static_cast<size_t>(i)].text == "今日") {
      kyouIdx = i;
      break;
    }
  }
  ASSERT_GE(kyouIdx, 0);
  eng->selectAt(kyouIdx);
  EXPECT_EQ(eng->takeCommit(), "今日");

  typeAscii(*eng, "ha");
  cands = eng->candidates(10);
  ASSERT_FALSE(cands.empty());
  int haIdx = -1;
  for (int i = 0; i < static_cast<int>(cands.size()); ++i) {
    if (cands[static_cast<size_t>(i)].text == "は") {
      haIdx = i;
      break;
    }
  }
  ASSERT_GE(haIdx, 0);
  eng->selectAt(haIdx);
  EXPECT_EQ(eng->takeCommit(), "は");

  // Update context to "今日はいい" so LM produces an LM-only next word ("天気" — not in mini.dict BIGR).
  eng->setContext("今日はいい", "", false);
  const auto nexts = eng->candidates(10);
  ASSERT_FALSE(nexts.empty());
  const std::string picked = nexts[0].text;
  eng->selectAt(0);
  EXPECT_EQ(eng->takeCommit(), picked);

  // Calling undo() MUST delete ONLY the LM next word and return to Precomposition (not restore "は" or "きょう").
  ASSERT_TRUE(eng->undo());
  const Edit ed = eng->takeEdit();
  EXPECT_GT(ed.deleteBefore, 0);
  EXPECT_FALSE(eng->composing());
  EXPECT_TRUE(eng->preedit().text().empty());
}

// 8. P1.5: Picking an LM suggestion on a partial prefix or pending ASCII romaji MUST NOT write bogus entries to ja_learned.tsv.
TEST(JapaneseModelTest, LmSuggestionOnPartialPrefixOrPendingRomajiDoesNotPolluteLearnedTsv) {
  TempDir td("no-prefix-learn");
  const std::string dictPath = writeFixtureDict(td.path);
  const fs::path userDir = td.path / "user";
  fs::create_directories(userDir);

  {
    JapanesePaths jp{dictPath, 0, 0, userDir.string(), "", /*touch=*/true};
    JapaneseModelPaths mp;
    mp.model = JA_MODEL;
    mp.threads = 2;
    mp.synchronous = true;
    mp.nextWords = true;
    mp.fieldText = true;
    auto eng = withJapaneseModel(makeJapanese(jp), mp, nullptr);
    ASSERT_TRUE(eng->available());
    eng->applySettings(Settings{}, /*learning=*/true);

    // Case A: partial prefix "けいた" (not in mini.dict) -> LM generates prefix completion (e.g. 経済/形態/携帯...)
    eng->setContext("新しい", "", false);
    typeAscii(*eng, "keita");
    auto cands = eng->candidates(10);
    int lmOnlyIdx = -1;
    for (int i = 0; i < static_cast<int>(cands.size()); ++i) {
      const std::string &t = cands[static_cast<size_t>(i)].text;
      if (t != "けいた" && t != "ケイタ" && t != "keita") {
        lmOnlyIdx = i;
        break;
      }
    }
    ASSERT_GE(lmOnlyIdx, 0);
    eng->selectAt(lmOnlyIdx);
    EXPECT_FALSE(eng->takeCommit().empty());

    // Case B: pending ASCII romaji "shinkans" ("しんかん" + pending 's') -> select "新幹線"
    eng->clear();
    eng->setContext("東京から", "", false);
    typeAscii(*eng, "shinkans");
    cands = eng->candidates(10);
    int shinkanIdx = -1;
    for (int i = 0; i < static_cast<int>(cands.size()); ++i) {
      if (cands[static_cast<size_t>(i)].text == "新幹線") {
        shinkanIdx = i;
        break;
      }
    }
    ASSERT_GE(shinkanIdx, 0);
    eng->selectAt(shinkanIdx);
    EXPECT_EQ(eng->takeCommit(), "新幹線");
    eng->save();
  }

  // Inspect ja_learned.tsv: MUST NOT contain bogus prefix keys "けいた", "しんかん", or "しんかんs"!
  const fs::path learnedPath = userDir / "ja_learned.tsv";
  if (fs::exists(learnedPath)) {
    std::ifstream in(learnedPath);
    std::string line;
    while (std::getline(in, line)) {
      if (line.empty() || line[0] == '#') continue;
      const auto tab = line.find('\t');
      const std::string reading = (tab == std::string::npos) ? line : line.substr(0, tab);
      EXPECT_NE(reading, "けいた") << "Bogus prefix learned: " << line;
      EXPECT_NE(reading, "しんかん") << "Bogus partial reading learned: " << line;
      EXPECT_NE(reading, "しんかんs") << "Bogus pending-ASCII reading learned: " << line;
    }
  }
}

// 9. Katakana mode with Japanese LM: reranking, beam generation, Space conversion, and mid-composition toggle (#758).
TEST(JapaneseModelTest, KatakanaModeTouchAndPcRespectKatakanaAcrossLmRerankAndBeams) {
  TempDir td("kata-lm");
  MiniJaDict d;
  d.addEntry("きく", "聞く", 4, 4, 3000);
  d.addEntry("きく", "聴く", 4, 4, 3200);
  d.addEntry("きく", "効く", 4, 4, 3300);
  d.addEntry("おんがく", "音楽", 1, 1, 2400);
  d.addEntry("を", "を", 2, 2, 800);
  d.addEntry("しんかんせん", "新幹線", 1, 1, 2200);
  d.addEntry("こんぴゅーた", "コンピュータ", 1, 1, 3000);
  const auto bytes = d.build();
  const fs::path dictPath = td.path / "kata.dict";
  {
    std::ofstream out(dictPath, std::ios::binary);
    out.write(reinterpret_cast<const char *>(bytes.data()), static_cast<std::streamsize>(bytes.size()));
  }

  // A. Touch mode (synchronous)
  {
    JapanesePaths jp{dictPath.string(), 0, 0, (td.path / "u_touch").string(), "", /*touch=*/true};
    JapaneseModelPaths mp;
    mp.model = JA_MODEL;
    mp.threads = 2;
    mp.synchronous = true;
    mp.nextWords = true;
    mp.fieldText = true;
    auto eng = withJapaneseModel(makeJapanese(jp), mp, nullptr);
    ASSERT_TRUE(eng->available());
    eng->applySettings(Settings{}, /*learning=*/false);

    // Context strongly favors kanji "効く", yet katakana mode keeps "キク" at #1.
    eng->setAlternate(true);
    eng->setContext("薬が", "", false);
    typeAscii(*eng, "kiku");
    auto cands = eng->candidates(10);
    ASSERT_FALSE(cands.empty());
    EXPECT_EQ(cands[0].text, "キク");

    // Prefix where LM beam strongly generates kanji "新幹線" must NOT outrank "シンカン" in katakana mode.
    eng->clear();
    eng->setContext("東京から", "", false);
    typeAscii(*eng, "shinkan");
    cands = eng->candidates(10);
    ASSERT_FALSE(cands.empty());
    EXPECT_EQ(cands[0].text, "シンカン");

    // Mid-composition toggle ア -> あ immediately restores kanji LM completion "新幹線"; あ -> ア restores "シンカン".
    eng->setAlternate(false);
    cands = eng->candidates(10);
    ASSERT_FALSE(cands.empty());
    EXPECT_EQ(cands[0].text, "新幹線");

    eng->setAlternate(true);
    cands = eng->candidates(10);
    ASSERT_FALSE(cands.empty());
    EXPECT_EQ(cands[0].text, "シンカン");

    // Predicted katakana completion ("コンピュータ") CAN rank ahead of fragment ("コンピュ") in katakana mode.
    eng->clear();
    eng->setContext("", "", false);
    typeAscii(*eng, "konpyu");
    cands = eng->candidates(10);
    ASSERT_GE(cands.size(), 2u);
    EXPECT_TRUE(isKatakanaText(cands[0].text)) << "Expected katakana completion at #1, got: " << cands[0].text;
    EXPECT_EQ(cands[0].text, "コンピュータ");
  }

  // B. PC Conversion mode (synchronous)
  {
    JapanesePaths jp{dictPath.string(), 0, 0, (td.path / "u_pc").string(), "", /*touch=*/false};
    JapaneseModelPaths mp;
    mp.model = JA_MODEL;
    mp.threads = 2;
    mp.synchronous = true;
    mp.nextWords = false;
    mp.fieldText = true;
    auto eng = withJapaneseModel(makeJapanese(jp), mp, nullptr);
    ASSERT_TRUE(eng->available());
    eng->applySettings(Settings{}, /*learning=*/false);

    eng->setAlternate(true);
    typeAscii(*eng, "ongakuwokiku");
    eng->key({kSpace, 0, false});
    EXPECT_EQ(eng->preedit().text(), "オンガクヲキク");

    // Toggling back to hiragana mid-conversion re-runs LM homophone reranking -> "音楽を聴く".
    eng->setAlternate(false);
    EXPECT_EQ(eng->preedit().text(), "音楽を聴く");

    // Toggling back to katakana mid-conversion returns to "オンガクヲキク".
    eng->setAlternate(true);
    EXPECT_EQ(eng->preedit().text(), "オンガクヲキク");
  }
}

// 10. Async Touch mode: toggling あ -> ア mid-composition immediately exposes katakana candidates without stale hold.
TEST(JapaneseModelTest, KatakanaModeAsyncMidCompositionToggleUpdatesImmediately) {
  TempDir td("kata-async");
  const std::string dictPath = writeFixtureDict(td.path);

  std::mutex mu;
  std::condition_variable cv;
  int readyCount = 0;

  JapanesePaths jp{dictPath, 0, 0, (td.path / "user").string(), "", /*touch=*/true};
  JapaneseModelPaths mp;
  mp.model = JA_MODEL;
  mp.threads = 1;
  mp.rankDelay = std::chrono::milliseconds(80);
  mp.synchronous = false;
  mp.nextWords = true;
  mp.fieldText = true;

  auto eng = withJapaneseModel(makeJapanese(jp), mp, [&] {
    std::lock_guard g(mu);
    ++readyCount;
    cv.notify_all();
  });
  ASSERT_TRUE(eng->available());
  eng->applySettings(Settings{}, /*learning=*/false);

  eng->setContext("薬が", "", false);
  typeAscii(*eng, "kiku");
  {
    std::unique_lock l(mu);
    ASSERT_TRUE(cv.wait_for(l, std::chrono::seconds(15), [&] { return readyCount >= 1; }));
  }
  auto cands = eng->candidates(10);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "効く");

  // Toggle あ -> ア mid-composition: candidates() MUST show "キク" immediately even while async rankDelay is active!
  const int beforeKataReady = readyCount;
  eng->setAlternate(true);
  cands = eng->candidates(10);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "キク");

  // Once the async katakana LM job finishes, "キク" MUST still be #1.
  {
    std::unique_lock l(mu);
    ASSERT_TRUE(cv.wait_for(l, std::chrono::seconds(15), [&] { return readyCount > beforeKataReady; }));
  }
  cands = eng->candidates(10);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "キク");

  // Toggle ア -> あ mid-composition: once async LM job finishes, "効く" returns to #1.
  const int beforeHiraReady = readyCount;
  eng->setAlternate(false);
  {
    std::unique_lock l(mu);
    ASSERT_TRUE(cv.wait_for(l, std::chrono::seconds(15), [&] { return readyCount > beforeHiraReady; }));
  }
  cands = eng->candidates(10);
  ASSERT_FALSE(cands.empty());
  EXPECT_EQ(cands[0].text, "効く");
}

#ifdef JA_DICT
// 11. Full dictionary + LM: "ita" in katakana mode must rank "イタ" ahead of same-reading variant "ヰタ" (#758).
TEST(JapaneseModelTest, FullDictKatakanaModeItaRanksExactAheadOfSameReadingVariant) {
  if (!fs::exists(JA_DICT)) GTEST_SKIP() << "Full ja.dict not present at " << JA_DICT;
  TempDir td("kata-full-lm");

  // Touch + LM
  {
    JapanesePaths jp{JA_DICT, 0, 0, (td.path / "u_touch").string(), "", /*touch=*/true};
    JapaneseModelPaths mp;
    mp.model = JA_MODEL;
    mp.threads = 2;
    mp.synchronous = true;
    mp.nextWords = true;
    mp.fieldText = true;
    auto eng = withJapaneseModel(makeJapanese(jp), mp, nullptr);
    ASSERT_TRUE(eng->available());
    eng->applySettings(Settings{}, /*learning=*/false);
    eng->setAlternate(true);

    typeAscii(*eng, "ita");
    auto cands = eng->candidates(15);
    ASSERT_FALSE(cands.empty());
    EXPECT_NE(cands[0].text, "ヰタ");
    EXPECT_TRUE(isKatakanaText(cands[0].text)) << "got: " << cands[0].text;
    int itaIdx = -1, wiIdx = -1;
    for (int i = 0; i < static_cast<int>(cands.size()); ++i) {
      if (cands[static_cast<size_t>(i)].text == "イタ" && itaIdx < 0) itaIdx = i;
      if (cands[static_cast<size_t>(i)].text == "ヰタ" && wiIdx < 0) wiIdx = i;
    }
    ASSERT_GE(itaIdx, 0);
    if (wiIdx >= 0) EXPECT_LT(itaIdx, wiIdx);
  }

  // PC Space conversion + LM
  {
    JapanesePaths jp{JA_DICT, 0, 0, (td.path / "u_pc").string(), "", /*touch=*/false};
    JapaneseModelPaths mp;
    mp.model = JA_MODEL;
    mp.threads = 2;
    mp.synchronous = true;
    mp.nextWords = false;
    mp.fieldText = true;
    auto eng = withJapaneseModel(makeJapanese(jp), mp, nullptr);
    ASSERT_TRUE(eng->available());
    eng->applySettings(Settings{}, /*learning=*/false);
    eng->setAlternate(true);

    typeAscii(*eng, "ita");
    eng->key({kSpace, 0, false});
    EXPECT_EQ(eng->preedit().text(), "イタ");
  }
}
#endif

// 12. PR 2A: PC idle Backspace pops 1 UTF-8 char, >18-char context & >6/8-char prefSurf preserved,
//     cross-Enter RecentContext never leaks into empty-field nextWords, forget() clears context, SessionCache boosts.
TEST(JapaneseModelTest, DeepContextBackspaceRecentContextForgetAndSessionCache) {
  TempDir td("pr2a-ja");
  const std::string dictPath = writeFixtureDict(td.path);

  // A. Deep context > 18 chars preserved in JapaneseRankDump::context AND prefSurf > 6 chars keeps job.context.
  {
    JapanesePaths jp{dictPath, 0, 0, (td.path / "u_deep").string(), "", /*touch=*/true};
    JapaneseRankDump lastDump;
    bool gotDump = false;
    JapaneseModelPaths mp;
    mp.model = JA_MODEL;
    mp.threads = 2;
    mp.synchronous = true;
    mp.nextWords = true;
    mp.fieldText = true;
    mp.onDump = [&](const JapaneseRankDump &d) {
      lastDump = d;
      gotDump = true;
    };
    auto eng = withJapaneseModel(makeJapanese(jp), mp, nullptr);
    ASSERT_TRUE(eng->available());
    eng->applySettings(Settings{}, /*learning=*/true);

    // 41-char context (well past the old 18-char cap!)
    const std::string ctx41 = "今日はとても良い天気なので友達と一緒に大きな公園へ散歩に行きました。病院でもらった薬が";
    eng->setContext(ctx41, "", false);
    typeAscii(*eng, "kiku");
    ASSERT_TRUE(gotDump);
    EXPECT_TRUE(lastDump.ranked);
    EXPECT_GT(ja::utf8CharCount(lastDump.context), 18u) << "Context truncated at 18 chars: " << lastDump.context;
    EXPECT_NE(lastDump.context.find("今日はとても良い天気"), std::string::npos);
    EXPECT_EQ(eng->candidates(5).at(0).text, "効く");

    // forget() immediately clears live context_ & lmContext_.
    eng->clear();
    eng->forget();
    gotDump = false;
    typeAscii(*eng, "kiku");
    ASSERT_TRUE(gotDump);
    EXPECT_TRUE(lastDump.context.empty()) << "Context survived forget(): " << lastDump.context;
  }

  // B. PC idle Backspace pops 1 UTF-8 char instead of wiping context; idle Return clears live line while
  //    RecentContext preserves cross-turn context without leaking into empty-field nextWords.
  {
    JapanesePaths jp{dictPath, 0, 0, (td.path / "u_pc_bs").string(), "", /*touch=*/false};
    JapaneseRankDump lastDump;
    bool gotDump = false;
    JapaneseModelPaths mp;
    mp.model = JA_MODEL;
    mp.threads = 2;
    mp.synchronous = true;
    mp.nextWords = false;
    mp.fieldText = false;
    mp.onDump = [&](const JapaneseRankDump &d) {
      lastDump = d;
      gotDump = true;
    };
    auto eng = withJapaneseModel(makeJapanese(jp), mp, nullptr);
    ASSERT_TRUE(eng->available());
    eng->applySettings(Settings{}, /*learning=*/true);

    // Simulate PC committed context "薬があ" then 1 idle Backspace -> pops only "あ", keeping "薬が"!
    eng->setContext("薬があ", "", false);
    EXPECT_FALSE(eng->key({kBackSpace, 0, false}));
    typeAscii(*eng, "kiku");
    eng->key({kSpace, 0, false});
    ASSERT_TRUE(gotDump);
    EXPECT_EQ(lastDump.context, "薬が");
    EXPECT_EQ(eng->preedit().text(), "効く");

    // Idle Return clears live line, while RecentContext keeps same-app turn context for active conversion.
    eng->clear();
    auto now = std::chrono::steady_clock::time_point{std::chrono::seconds(4000)};
    RecentContext rc([&] { return now; });
    rc.recordTurn("app.ja", "病院でもらった薬が");
    eng->setRecentContext(&rc, "app.ja");
    EXPECT_FALSE(eng->key({kReturn, 0, false}));
    gotDump = false;
    typeAscii(*eng, "kiku");
    eng->key({kSpace, 0, false});
    ASSERT_TRUE(gotDump);
    EXPECT_NE(lastDump.context.find("病院でもらった薬が"), std::string::npos);
    EXPECT_EQ(eng->preedit().text(), "効く");
  }

  // C. Touch mode: cross-Enter RecentContext boosts active typing & SessionCache injects/boosts recent surface,
  //    while empty-field nextWords stays strictly suppressed when live context_ is empty.
  {
    JapanesePaths jp{dictPath, 0, 0, (td.path / "u_touch_rc").string(), "", /*touch=*/true};
    JapaneseModelPaths mp;
    mp.model = JA_MODEL;
    mp.threads = 2;
    mp.synchronous = true;
    mp.nextWords = true;
    mp.fieldText = true;
    auto eng = withJapaneseModel(makeJapanese(jp), mp, nullptr);
    ASSERT_TRUE(eng->available());
    eng->applySettings(Settings{}, /*learning=*/true);

    auto now = std::chrono::steady_clock::time_point{std::chrono::seconds(4000)};
    RecentContext rc([&] { return now; });
    rc.recordTurn("app.ja", "病院でもらった薬が");
    rc.recordCommit("app.ja", "稀玖", "きく", Lang::Japanese);
    eng->setRecentContext(&rc, "app.ja");

    // Empty live context: zero-query nextWords must NOT fire from RecentContext.
    eng->setContext("", "", false);
    EXPECT_TRUE(eng->candidates(5).empty());

    // Non-empty live context: zero-query nextWords DOES receive RecentContext + live text.
    {
      auto texts = [&] {
        std::vector<std::string> out;
        for (const auto &c : eng->candidates(5)) out.push_back(c.text);
        return out;
      };
      const std::string turn1 = "明日は東京に出張します";
      const std::string live = "今日は";
      RecentContext rcNext([&] { return now; });
      rcNext.recordTurn("app.ja", turn1);
      eng->setRecentContext(nullptr, "");
      eng->setContext(live, "", false);
      const auto nextNoRc = texts();
      eng->setContext(turn1 + "\n" + live, "", false);
      const auto nextComp = texts();
      eng->setRecentContext(&rcNext, "app.ja");
      eng->setContext(live, "", false);
      const auto nextWithRc = texts();
      EXPECT_EQ(nextWithRc, nextComp) << "Non-empty JA nextWords did not use effectiveLmContext()";
      EXPECT_NE(nextWithRc, nextNoRc) << "Expected Turn 1 RecentContext to change JA nextWords";

      // setContext() with selection == true preserves `before` instead of clearing it.
      eng->setRecentContext(nullptr, "");
      eng->setContext("今日はいい", "", true);
      const auto selNext = texts();
      EXPECT_FALSE(selNext.empty()) << "setContext(..., selection=true) should preserve `before`";
      eng->setRecentContext(&rc, "app.ja");
      eng->setContext("", "", false);
    }

    // Active typing with SessionCache entry "稀玖" (not in mini.dict or LM beam) injects "稀玖" into Touch candidates!
    typeAscii(*eng, "kiku");
    const auto cands = eng->candidates(10);
    bool foundKiku = false;
    for (const auto &c : cands) {
      if (c.text == "稀玖") foundKiku = true;
    }
    EXPECT_TRUE(foundKiku) << "Expected SessionCache-injected 稀玖 in candidates";

    // Revoking scope immediately invalidates cached list so "稀玖" disappears.
    eng->setRecentContext(&rc, "");
    const auto afterRevoke = eng->candidates(10);
    bool stillHasKiku = false;
    for (const auto &c : afterRevoke) {
      if (c.text == "稀玖") stillHasKiku = true;
    }
    EXPECT_FALSE(stillHasKiku) << "Stale SessionCache candidate survived scope revocation";
  }
}

// 13. PR 2B: Device-tiered scoreCount widens from 4 -> 6 on PC (!touch && !nextWords && threads >= 4),
//     while keeping phone/touch and low-thread (<4) strictly at 4.
TEST(JapaneseModelTest, DeviceTieredScoreCountWidensToSixOnPcOnly) {
  TempDir td("pr2b-ja-scorecount");
  MiniJaDict b;
  // 6-kana reading (no kLen<=5 bump) + 4-kana reading (short single segment) each with 7 close-cost homophones.
  b.addEntry("かんこうちく", "観光地区", 1, 1, 2600);
  b.addEntry("かんこうちく", "感光地区", 1, 1, 2650);
  b.addEntry("かんこうちく", "刊行地区", 1, 1, 2700);
  b.addEntry("かんこうちく", "慣行地区", 1, 1, 2750);
  b.addEntry("かんこうちく", "緩行地区", 1, 1, 2800);
  b.addEntry("かんこうちく", "貫行地区", 1, 1, 2850);
  b.addEntry("かんこうちく", "敢行地区", 1, 1, 2900);
  b.addEntry("かんこう", "観光", 1, 1, 2600);
  b.addEntry("かんこう", "刊行", 1, 1, 2650);
  b.addEntry("かんこう", "慣行", 1, 1, 2700);
  b.addEntry("かんこう", "敢行", 1, 1, 2750);
  b.addEntry("かんこう", "感光", 1, 1, 2800);
  b.addEntry("かんこう", "緩行", 1, 1, 2850);
  b.addEntry("かんこう", "貫行", 1, 1, 2900);
  const auto bytes = b.build();
  const fs::path dictPath = td.path / "six.dict";
  {
    std::ofstream out(dictPath, std::ios::binary);
    out.write(reinterpret_cast<const char *>(bytes.data()), static_cast<std::streamsize>(bytes.size()));
  }

  auto runDump = [&](std::string_view romaji, bool touch, bool nextWords, int threads, int overrideScoreCount,
                     const std::string &ctx = {}) {
    JapanesePaths jp{dictPath.string(), 0, 0,
                     (td.path / ("u_" + std::string(romaji) + "_" + std::to_string(touch) + "_" +
                                 std::to_string(nextWords) + "_" + std::to_string(threads) + "_" +
                                 std::to_string(overrideScoreCount) + "_" + std::to_string(ctx.size())))
                         .string(),
                     "", touch};
    JapaneseRankDump dump;
    bool got = false;
    JapaneseModelPaths mp;
    mp.model = JA_MODEL;
    mp.threads = threads;
    mp.synchronous = true;
    mp.nextWords = nextWords;
    mp.fieldText = touch;
    mp.scoreCount = overrideScoreCount;
    mp.onDump = [&](const JapaneseRankDump &d) {
      dump = d;
      got = true;
    };
    auto eng = withJapaneseModel(makeJapanese(jp), mp, nullptr);
    EXPECT_TRUE(eng->available());
    eng->applySettings(Settings{}, /*learning=*/false);
    if (!ctx.empty()) eng->setContext(ctx, "", false);
    typeAscii(*eng, romaji);
    if (!touch) eng->key({kSpace, 0, false});
    EXPECT_TRUE(got);
    return dump;
  };
  auto countScored = [](const JapaneseRankDump &d) {
    int n = 0;
    for (const auto &c : d.base)
      if (c.scored) ++n;
    return n;
  };

  // On 6-kana reading (outside kLen<=5 boost): PC (!touch && !nextWords) fetches 6 candidates regardless of
  // thread cap (Linux/Windows use 2 threads), touch/phone stays strictly at 4, explicit override is respected.
  EXPECT_EQ(runDump("kannkouchiku", /*touch=*/false, /*nextWords=*/false, /*threads=*/4, /*override=*/0).base.size(),
            6u);
  EXPECT_EQ(runDump("kannkouchiku", /*touch=*/false, /*nextWords=*/false, /*threads=*/2, /*override=*/0).base.size(),
            6u);
  EXPECT_EQ(countScored(runDump("kannkouchiku", /*touch=*/true, /*nextWords=*/true, /*threads=*/4, /*override=*/0)), 4);
  EXPECT_EQ(runDump("kannkouchiku", /*touch=*/false, /*nextWords=*/false, /*threads=*/4, /*override=*/3).base.size(),
            3u);
  // On short single-segment reading (4 kana): PC scores all 6 candidates at both 4 and 2 threads.
  EXPECT_EQ(countScored(runDump("kannkou", /*touch=*/false, /*nextWords=*/false, /*threads=*/4, /*override=*/0)), 6);
  EXPECT_EQ(countScored(runDump("kannkou", /*touch=*/false, /*nextWords=*/false, /*threads=*/2, /*override=*/0)), 6);
  // PC conversion with nextWords=true on 6-kana reading: 4 alone, widened to 5 when Japanese context is present.
  EXPECT_EQ(runDump("kannkouchiku", /*touch=*/false, /*nextWords=*/true, /*threads=*/2, /*override=*/0).base.size(),
            4u);
  EXPECT_EQ(countScored(runDump("kannkouchiku", /*touch=*/false, /*nextWords=*/true, /*threads=*/2, /*override=*/0,
                                "新しい本を出版する")),
            5);
}

// 14. #826: Rival homophone 1,200 static lattice cost behind #1 is passed to ja_lm when Japanese context
//     is present (promoting 箸 after ramen context), while remaining pruned when context is empty.
TEST(JapaneseModelTest, ContextWidensRivalCostWindowForHomophonesWhileAloneStaysPruned) {
  TempDir td("pr826-ja-costwindow");
  MiniJaDict b;
  // 1,200 static cost gap (> kDefaultScoreCostWindowPc=750, <= kDefaultCtxScoreCostWindowShortPc=2000).
  b.addEntry("はし", "橋", 1, 1, 2500);
  b.addEntry("はし", "箸", 1, 1, 3700);
  // 6-kana Touch case with 1,200 static cost gap (> 750, <= kDefaultCtxScoreCostWindowShortTouch=1600).
  b.addEntry("かんこうちく", "観光地区", 1, 1, 2500);
  b.addEntry("かんこうちく", "刊行地区", 1, 1, 3700);
  const auto bytes = b.build();
  const fs::path dictPath = td.path / "homophone.dict";
  {
    std::ofstream out(dictPath, std::ios::binary);
    out.write(reinterpret_cast<const char *>(bytes.data()), static_cast<std::streamsize>(bytes.size()));
  }

  // PC mode: empty context prunes the 1,200-gap rival and skips ja_lm completely.
  {
    JapanesePaths jp{dictPath.string(), 0, 0, (td.path / "u_pc_alone").string(), "", /*touch=*/false};
    bool gotDump = false;
    JapaneseModelPaths mp;
    mp.model = JA_MODEL;
    mp.threads = 2;
    mp.synchronous = true;
    mp.nextWords = false;
    mp.fieldText = false;
    mp.onDump = [&](const JapaneseRankDump &) { gotDump = true; };
    auto eng = withJapaneseModel(makeJapanese(jp), mp, nullptr);
    ASSERT_TRUE(eng->available());
    eng->applySettings(Settings{}, /*learning=*/false);
    typeAscii(*eng, "hashi");
    eng->key({kSpace, 0, false});
    EXPECT_FALSE(gotDump) << "Expected 1,200-cost rival to remain pruned when no Japanese context is present";
    EXPECT_EQ(eng->preedit().text(), "橋");
  }

  // PC mode: Japanese context widens rival cost window so 箸 is scored by ja_lm and promoted to #1.
  {
    JapanesePaths jp{dictPath.string(), 0, 0, (td.path / "u_pc_ctx").string(), "", /*touch=*/false};
    JapaneseRankDump dump;
    bool gotDump = false;
    JapaneseModelPaths mp;
    mp.model = JA_MODEL;
    mp.threads = 2;
    mp.synchronous = true;
    mp.nextWords = false;
    mp.fieldText = false;
    mp.onDump = [&](const JapaneseRankDump &d) {
      dump = d;
      gotDump = true;
    };
    auto eng = withJapaneseModel(makeJapanese(jp), mp, nullptr);
    ASSERT_TRUE(eng->available());
    eng->applySettings(Settings{}, /*learning=*/false);
    eng->setContext("ラーメンを食べるときに使う", "", false);
    typeAscii(*eng, "hashi");
    eng->key({kSpace, 0, false});
    ASSERT_TRUE(gotDump);
    bool hashiScored = false;
    for (const auto &c : dump.base) {
      if (c.text == "箸" && c.scored) hashiScored = true;
    }
    EXPECT_TRUE(hashiScored) << "Expected 1,200-cost rival 箸 to be scored by ja_lm when JA context is present";
    EXPECT_EQ(eng->preedit().text(), "箸");
  }

  // Touch mode (kLen == 6): empty context prunes 1,200-gap rival; JA context passes both to ja_lm.
  {
    JapanesePaths jp{dictPath.string(), 0, 0, (td.path / "u_touch_ctx").string(), "", /*touch=*/true};
    JapaneseRankDump dump;
    bool gotDump = false;
    JapaneseModelPaths mp;
    mp.model = JA_MODEL;
    mp.threads = 2;
    mp.synchronous = true;
    mp.nextWords = true;
    mp.fieldText = true;
    mp.onDump = [&](const JapaneseRankDump &d) {
      dump = d;
      gotDump = true;
    };
    auto eng = withJapaneseModel(makeJapanese(jp), mp, nullptr);
    ASSERT_TRUE(eng->available());
    eng->applySettings(Settings{}, /*learning=*/false);

    // Type up to the 5th kana first, then reset gotDump before the 6th kana so we test kLen == 6 specifically.
    typeAscii(*eng, "kannkouchik");
    gotDump = false;
    typeAscii(*eng, "u");
    EXPECT_FALSE(gotDump) << "Expected 1,200-cost 6-kana Touch rival to be pruned with empty context";

    eng->clear();
    eng->setContext("新しい本を出版する", "", false);
    typeAscii(*eng, "kannkouchik");
    gotDump = false;
    typeAscii(*eng, "u");
    ASSERT_TRUE(gotDump);
    EXPECT_EQ(dump.reading, "かんこうちく");
    bool rivalScored = false;
    for (const auto &c : dump.base) {
      if (c.text == "刊行地区" && c.scored) rivalScored = true;
    }
    EXPECT_TRUE(rivalScored) << "Expected 1,200-cost 6-kana Touch rival to be scored when JA context is present";
  }
}

// 15. #831: PC JapaneseModel wrapper supports numbered Composition, digit selection, paging, Precomposition
//     digit pass-through, and async Conversion catch-up on both ASCII and keypad digits.
TEST(JapaneseModelTest, PcHybridDigitSelectionPagingAndAsyncConversionCatchUp) {
  constexpr uint32_t kPageDown = 0xff56;
  constexpr uint32_t kKp1 = 0xffb1;

  TempDir td("pc-831-model");
  MiniJaDict b;
  const char *kanWords[8] = {"感", "観", "間", "館", "官", "管", "巻", "缶"};
  for (int i = 0; i < 8; ++i) {
    b.addEntry("かん", kanWords[i], 1, 1, static_cast<int16_t>(2200 + i * 50));
    std::string sfx;
    appendUtf8(static_cast<char32_t>(0x3042 + i), sfx);
    b.addEntry("かん" + sfx, std::string("感") + std::to_string(i), 1, 1, static_cast<int16_t>(2600 + i * 40));
  }
  b.addEntry("はし", "橋", 1, 1, 2500);
  b.addEntry("はし", "箸", 1, 1, 3100);
  const auto bytes = b.build();
  const fs::path dictPath = td.path / "hybrid.dict";
  {
    std::ofstream out(dictPath, std::ios::binary);
    out.write(reinterpret_cast<const char *>(bytes.data()), static_cast<std::streamsize>(bytes.size()));
  }

  // A. Synchronous PC wrapper: Precomposition digits, Composition numbering/paging/digit commit.
  {
    JapanesePaths jp{dictPath.string(), 0, 0, (td.path / "u_sync").string(), "", /*touch=*/false};
    JapaneseModelPaths mp;
    mp.model = JA_MODEL;
    mp.threads = 2;
    mp.synchronous = true;
    mp.nextWords = false;
    mp.fieldText = false;
    auto eng = withJapaneseModel(makeJapanese(jp), mp, nullptr);
    ASSERT_TRUE(eng->available());
    eng->applySettings(Settings{}, /*learning=*/false);

    // Precomposition digits pass through cleanly.
    typeAscii(*eng, "2026");
    EXPECT_FALSE(eng->composing());
    EXPECT_EQ(eng->takeCommit(), "2026");

    // Composition shows numbered candidates and supports Page_Down + digit commit.
    typeAscii(*eng, "kann");
    const auto allKan = eng->candidates(20);
    ASSERT_GE(allKan.size(), 8u);
    const Page p1 = eng->page();
    ASSERT_EQ(p1.items.size(), 6u);
    ASSERT_EQ(p1.labels.size(), 6u);
    EXPECT_EQ(p1.labels[0], "1. ");
    EXPECT_EQ(p1.cursor, 0);
    eng->key({kPageDown, 0, false});
    const Page p2 = eng->page();
    ASSERT_GE(p2.items.size(), 2u);
    EXPECT_EQ(p2.items[0].text, allKan[6].text);
    eng->key({'1', 0, false});
    EXPECT_FALSE(eng->composing());
    EXPECT_EQ(eng->takeCommit(), allKan[6].text);
  }

  // B. Async PC wrapper: pressing '1' or KP_1 right after Space catches up on the in-flight LM rerank
  //    and commits the LM-selected homophone ("箸") instead of static #1 ("橋").
  for (uint32_t pickKey : {static_cast<uint32_t>('1'), kKp1}) {
    JapanesePaths jp{dictPath.string(), 0, 0, (td.path / ("u_async_" + std::to_string(pickKey))).string(), "",
                     /*touch=*/false};
    JapaneseModelPaths mp;
    mp.model = JA_MODEL;
    mp.threads = 1;
    mp.rankDelay = std::chrono::milliseconds(40);
    mp.synchronous = false;
    mp.nextWords = false;
    mp.fieldText = false;
    auto eng = withJapaneseModel(makeJapanese(jp), mp, nullptr);
    ASSERT_TRUE(eng->available());
    eng->applySettings(Settings{}, /*learning=*/false);

    eng->setContext("ラーメンを食べるときに使う", "", false);
    typeAscii(*eng, "hashi");
    eng->key({kSpace, 0, false});
    // Immediately press '1' / KP_1 before the 40 ms rankDelay completes: must catch up and commit "箸".
    eng->key({pickKey, 0, false});
    EXPECT_FALSE(eng->composing()) << "pickKey=" << pickKey;
    EXPECT_EQ(eng->takeCommit(), "箸") << "pickKey=" << pickKey;
  }

  // C. Mouse select() in PC Conversion MUST commit the visible clicked candidate without reordering underneath
  //    the click (both while async LM is still running and if LM finished before the UI called page() again).
  for (bool waitForWorker : {false, true}) {
    JapanesePaths jp{dictPath.string(), 0, 0, (td.path / (waitForWorker ? "u_click_late" : "u_click_inflight")).string(),
                     "", /*touch=*/false};
    JapaneseModelPaths mp;
    mp.model = JA_MODEL;
    mp.threads = 1;
    mp.rankDelay = std::chrono::milliseconds(100);
    mp.synchronous = false;
    mp.nextWords = false;
    mp.fieldText = false;
    auto eng = withJapaneseModel(makeJapanese(jp), mp, nullptr);
    ASSERT_TRUE(eng->available());
    eng->applySettings(Settings{}, /*learning=*/false);

    eng->setContext("ラーメンを食べるときに使う", "", false);
    typeAscii(*eng, "hashi");
    eng->key({kSpace, 0, false});
    // UI reads the visible page before LM completes: slot 0 is "橋".
    const Page visible = eng->page();
    ASSERT_FALSE(visible.empty());
    EXPECT_EQ(visible.items[0].text, "橋");
    if (waitForWorker) {
      // Worker finishes in background before UI repaints; user clicks slot 0 expecting "橋".
      std::this_thread::sleep_for(std::chrono::milliseconds(180));
    }
    eng->select(0);
    EXPECT_FALSE(eng->composing()) << "waitForWorker=" << waitForWorker;
    EXPECT_EQ(eng->takeCommit(), "橋") << "waitForWorker=" << waitForWorker;
  }

  // D. Mouse changePage() in PC Conversion waits up to kListWait when async LM is fast and invalidates
  //    late results past kListWait so a slow LM completion never snaps selectedIndex back to page 1.
  {
    JapanesePaths jp{dictPath.string(), 0, 0, (td.path / "u_page_slow").string(), "", /*touch=*/false};
    JapaneseModelPaths mp;
    mp.model = JA_MODEL;
    mp.threads = 1;
    mp.rankDelay = std::chrono::milliseconds(380);  // > kListWait (300 ms)
    mp.synchronous = false;
    mp.nextWords = false;
    mp.fieldText = false;
    auto eng = withJapaneseModel(makeJapanese(jp), mp, nullptr);
    ASSERT_TRUE(eng->available());
    eng->applySettings(Settings{}, /*learning=*/false);

    typeAscii(*eng, "kann");
    eng->key({kSpace, 0, false});
    const Page p1 = eng->page();
    ASSERT_EQ(p1.items.size(), 6u);
    ASSERT_TRUE(p1.hasNext);

    eng->changePage(true);
    const Page p2 = eng->page();
    ASSERT_FALSE(p2.empty());
    EXPECT_TRUE(p2.hasPrev);
    EXPECT_NE(p2.items[0].text, p1.items[0].text);

    // Wait past the slow worker's rankDelay and verify page() does NOT snap back to page 1.
    std::this_thread::sleep_for(std::chrono::milliseconds(150));
    const Page p2After = eng->page();
    EXPECT_TRUE(p2After.hasPrev);
    EXPECT_EQ(p2After.items[0].text, p2.items[0].text);
  }
}
