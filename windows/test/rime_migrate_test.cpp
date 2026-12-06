// Tests for windows/src/rime_migrate.h: legacy Rime custom_phrase.txt, *.userdb.txt snapshots,
// multi-device sync snapshots, and uncompressed LevelDB SSTable + WAL migration. Apache-2.0, SebType.
#include "rime_migrate.h"

#include <cassert>
#include <cstdint>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <string>
#include <vector>

namespace {

namespace fs = std::filesystem;

void putVarint32(std::string &out, uint32_t v) {
  while (v >= 0x80) {
    out.push_back(static_cast<char>((v & 0x7Fu) | 0x80u));
    v >>= 7;
  }
  out.push_back(static_cast<char>(v));
}

void putVarint64(std::string &out, uint64_t v) {
  while (v >= 0x80) {
    out.push_back(static_cast<char>((v & 0x7Fu) | 0x80u));
    v >>= 7;
  }
  out.push_back(static_cast<char>(v));
}

void putU32LE(std::string &out, uint32_t v) {
  char b[4];
  std::memcpy(b, &v, 4);
  out.append(b, 4);
}

void putU64LE(std::string &out, uint64_t v) {
  char b[8];
  std::memcpy(b, &v, 8);
  out.append(b, 8);
}

std::string makeBlock(const std::vector<std::pair<std::string, std::string>> &entries) {
  std::string block;
  std::string prev;
  for (const auto &[k, v] : entries) {
    uint32_t shared = 0;
    while (shared < prev.size() && shared < k.size() && prev[shared] == k[shared]) ++shared;
    const uint32_t nonShared = static_cast<uint32_t>(k.size() - shared);
    putVarint32(block, shared);
    putVarint32(block, nonShared);
    putVarint32(block, static_cast<uint32_t>(v.size()));
    block.append(k.data() + shared, nonShared);
    block.append(v);
    prev = k;
  }
  putU32LE(block, 0);  // 1 restart at offset 0
  putU32LE(block, 1);  // num_restarts = 1
  return block;
}

std::string makeInternalKey(std::string_view userKey, uint64_t seq, uint8_t type) {
  std::string ik(userKey);
  putU64LE(ik, (seq << 8) | type);
  return ik;
}

// Builds a minimal valid uncompressed LevelDB SSTable (.ldb) containing the given internal-key entries.
std::string buildSst(const std::vector<std::pair<std::string, std::string>> &entries) {
  std::string sst;
  const std::string dataBlock = makeBlock(entries);
  const uint64_t dataOff = 0;
  const uint64_t dataSz = dataBlock.size();
  sst.append(dataBlock);
  sst.push_back('\x00');  // kNoCompression
  putU32LE(sst, 0);       // crc placeholder

  const uint64_t metaOff = sst.size();
  const std::string metaBlock = makeBlock({});
  const uint64_t metaSz = metaBlock.size();
  sst.append(metaBlock);
  sst.push_back('\x00');
  putU32LE(sst, 0);

  std::string dataHandle;
  putVarint64(dataHandle, dataOff);
  putVarint64(dataHandle, dataSz);
  const std::string indexBlock = makeBlock({{"z", dataHandle}});
  const uint64_t idxOff = sst.size();
  const uint64_t idxSz = indexBlock.size();
  sst.append(indexBlock);
  sst.push_back('\x00');
  putU32LE(sst, 0);

  std::string footer;
  putVarint64(footer, metaOff);
  putVarint64(footer, metaSz);
  putVarint64(footer, idxOff);
  putVarint64(footer, idxSz);
  footer.resize(40, '\0');
  putU64LE(footer, sebtype::win::migrate::detail::kLevelDbTableMagic);
  sst.append(footer);
  return sst;
}

std::string buildWalFullRecord(uint64_t seq, const std::vector<std::tuple<uint8_t, std::string, std::string>> &ops) {
  std::string batch;
  putU64LE(batch, seq);
  putU32LE(batch, static_cast<uint32_t>(ops.size()));
  for (const auto &[tag, k, v] : ops) {
    batch.push_back(static_cast<char>(tag));
    putVarint32(batch, static_cast<uint32_t>(k.size()));
    batch.append(k);
    if (tag == 1) {
      putVarint32(batch, static_cast<uint32_t>(v.size()));
      batch.append(v);
    }
  }
  std::string wal;
  putU32LE(wal, 0);  // crc placeholder
  wal.push_back(static_cast<char>(batch.size() & 0xFF));
  wal.push_back(static_cast<char>((batch.size() >> 8) & 0xFF));
  wal.push_back(static_cast<char>(1));  // FULL
  wal.append(batch);
  return wal;
}

void writeFile(const fs::path &p, const std::string &content) {
  fs::create_directories(p.parent_path());
  std::ofstream out(p, std::ios::binary);
  out.write(content.data(), static_cast<std::streamsize>(content.size()));
  assert(out.good());
}

std::string readFile(const fs::path &p) {
  std::ifstream in(p, std::ios::binary);
  std::ostringstream ss;
  ss << in.rdbuf();
  return ss.str();
}

struct TempDir {
  fs::path path;
  explicit TempDir(const char *tag) {
    path = fs::temp_directory_path() / (std::string("sebtype-rime-migrate-") + tag);
    std::error_code ec;
    fs::remove_all(path, ec);
    fs::create_directories(path);
  }
  ~TempDir() {
    std::error_code ec;
    fs::remove_all(path, ec);
  }
};

void testFullMigrationAndIdempotency() {
  TempDir tmp("full");
  const fs::path rime = tmp.path / "Rime";
  const fs::path dest = tmp.path / "chinese";

  // installation.yaml naming this PC's device id
  writeFile(rime / "installation.yaml",
            "distribution_code_name: Weasel\n"
            "installation_id: \"pc-win-1\"\n");

  // custom_phrase.txt with stock rime-ice entries before marker and user entries after marker
  writeFile(rime / "custom_phrase.txt",
            "# Rime table\n"
            "# https://github.com/iDvel/rime-ice\n"
            "又双叒叕\tyoushuan\t1\n"
            "# SebType: My words\n"
            "赛博打字\tsaibodazi\t500\n"
            "测试词\tceshici\n");

  // LevelDB rime_ice.userdb with SSTable + WAL (including a deletion overriding SSTable and a metadata key)
  const std::string sst = buildSst({
      {makeInternalKey("\x01/tick", 1, 1), "42"},
      {makeInternalKey("bei jing \t北京", 2, 1), "c=5 d=1.0 t=40"},
      {makeInternalKey("shan chu \t删除", 3, 1), "c=2 d=1.0 t=35"},
  });
  writeFile(rime / "rime_ice.userdb" / "000005.ldb", sst);
  const std::string wal = buildWalFullRecord(10, {
                                                     {0, "shan chu \t删除", ""},
                                                     {1, "wo men \t我们", "c=7 d=1.5 t=45"},
                                                 });
  writeFile(rime / "rime_ice.userdb" / "000006.log", wal);

  // Own device sync snapshot + another device's sync snapshot + zh_my_words.userdb.txt (must be skipped as userdb)
  writeFile(rime / "sync" / "pc-win-1" / "rime_ice.userdb.txt",
            "# Rime user dictionary\n"
            "#@/db_name\trime_ice\n"
            "ni hao \t你好\tc=3 d=1 t=30\n");
  writeFile(rime / "sync" / "pc-win-1" / "zh_my_words.userdb.txt",
            "# SebType Chinese My words\n"
            "ignored\tentry\t1\n");
  writeFile(rime / "sync" / "phone-1" / "rime_ice.userdb.txt",
            "# Rime user dictionary\n"
            "#@/db_name\trime_ice\n"
            "shou ji \t手机\tc=4 d=1 t=50\n");

  // Pre-existing SebType entry that must NOT be overwritten by Rime migration
  writeFile(dest / "zh_learned.tsv",
            "# SebType zh_learned 1\n"
            "ni hao\t你好\t99\t1765000000\t0\n");

  const auto r1 = sebtype::win::migrate::migrateFromRime(rime, dest, 1765001000);
  assert(r1.ran && r1.ok);
  assert(r1.myWordsCount == 2);
  assert(r1.learnedCount == 2);  // 北京 and 我们 (删除 was deleted in WAL, 你好 already existed)
  assert(r1.syncedDevicesCount == 1);

  const std::string myWords = readFile(dest / "zh_my_words.tsv");
  assert(myWords.find("又双叒叕") == std::string::npos);  // stock rime-ice excluded
  assert(myWords.find("赛博打字\tsaibodazi\t500\n") != std::string::npos);
  assert(myWords.find("测试词\tceshici\n") != std::string::npos);

  const std::string learned = readFile(dest / "zh_learned.tsv");
  assert(learned.find("bei jing\t北京\t5\t1577836840\t0\n") != std::string::npos);
  assert(learned.find("wo men\t我们\t7\t1577836845\t0\n") != std::string::npos);
  assert(learned.find("ni hao\t你好\t99\t1765000000\t0\n") != std::string::npos);  // preserved!
  assert(learned.find("删除") == std::string::npos);                              // WAL tombstone respected!
  assert(learned.find("tick") == std::string::npos);                              // metadata key skipped!
  assert(learned.find("ignored") == std::string::npos);                           // zh_my_words.userdb.txt skipped!

  const std::string phoneSync = readFile(dest / "sync" / "phone-1" / "rime_ice.userdb.txt");
  assert(phoneSync.find("手机") != std::string::npos);
  assert(fs::exists(dest / "zh_migrated.stamp"));

  // Second run is a no-op (stamp exists)
  const auto r2 = sebtype::win::migrate::migrateFromRime(rime, dest, 1765002000);
  assert(!r2.ran && r2.ok);
}

void testStockRimeIceOnlyCustomPhraseSkipped() {
  TempDir tmp("stock");
  const fs::path rime = tmp.path / "Rime";
  const fs::path dest = tmp.path / "chinese";
  writeFile(rime / "custom_phrase.txt",
            "# Rime table\n"
            "# rime-ice\n"
            "又双叒叕\tyoushuan\t1\n");
  const auto r = sebtype::win::migrate::migrateFromRime(rime, dest, 1765001000);
  assert(r.ran && r.ok);
  assert(r.myWordsCount == 0);
  assert(!fs::exists(dest / "zh_my_words.tsv"));
  assert(fs::exists(dest / "zh_migrated.stamp"));
}

void testMissingRimeDirMarksMigrated() {
  TempDir tmp("missing");
  const auto r = sebtype::win::migrate::migrateFromRime(tmp.path / "NoSuchRime", tmp.path / "chinese", 1765001000);
  assert(r.ran && r.ok);
  assert(r.learnedCount == 0 && r.myWordsCount == 0);
  assert(fs::exists(tmp.path / "chinese" / "zh_migrated.stamp"));
}

}  // namespace

int main() {
  testFullMigrationAndIdempotency();
  testStockRimeIceOnlyCustomPhraseSkipped();
  testMissingRimeDirMarksMigrated();
  std::cout << "PASS rime-migrate-test\n";
  return 0;
}
