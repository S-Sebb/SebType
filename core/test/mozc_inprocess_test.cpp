// In-process Mozc transport (mozc_inprocess.cpp) around minimal sebtype_mozc_* C stubs: startup/preload logging (#721).
#include <gtest/gtest.h>

#include <atomic>
#include <chrono>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

#include "mozc_transport.h"
#include "sebtype_mozc.h"

namespace {

std::atomic<int> g_openResult{1};
std::atomic<int> g_openCalls{0};
std::atomic<int> g_closeCalls{0};

void resetStub(int openResult) {
  g_openResult = openResult;
  g_openCalls = 0;
  g_closeCalls = 0;
}

void waitLoaded(const sebtype::MozcTransport &t) {
  const auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(5);
  while (t.loading() && std::chrono::steady_clock::now() < deadline) {
    std::this_thread::sleep_for(std::chrono::milliseconds(5));
  }
}

}  // namespace

extern "C" {

int sebtype_mozc_open(const char *, const char *, int64_t, int64_t) {
  ++g_openCalls;
  return g_openResult.load();
}
int sebtype_mozc_eval(const char *, size_t, char **, size_t *) { return 0; }
void sebtype_mozc_free(char *bytes) { std::free(bytes); }
void sebtype_mozc_close() { ++g_closeCalls; }
void sebtype_mozc_set_learning(int) {}
int sebtype_mozc_take_learned(char **, size_t *) { return 0; }
int sebtype_mozc_learn(const char *, size_t, const char *, size_t, int64_t) { return 0; }
int sebtype_mozc_import_user_dictionary(const char *, size_t, char **, size_t *) { return 0; }

}  // extern "C"

using namespace sebtype;

TEST(MozcInProcessTest, LogsReadyWhenOpenSucceeds) {
  resetStub(1);
  std::vector<std::string> logs;
  MozcPaths paths;
  paths.profileDir = "/tmp/sebtype-mozc-inprocess-test-unused";
  paths.log = [&](const std::string &line) { logs.push_back(line); };
  auto t = makeMozcTransport(paths);
  EXPECT_FALSE(t->loading());
  EXPECT_TRUE(t->open());
  EXPECT_EQ(g_openCalls.load(), 1);
  ASSERT_EQ(logs.size(), 1u);
  EXPECT_NE(logs[0].find("Mozc ready in "), std::string::npos) << logs[0];
}

TEST(MozcInProcessTest, LogsFailureWhenOpenFails) {
  resetStub(0);
  std::vector<std::string> logs;
  MozcPaths paths;
  paths.profileDir = "/nonexistent/mozc-profile";
  paths.log = [&](const std::string &line) { logs.push_back(line); };
  auto t = makeMozcTransport(paths);
  EXPECT_FALSE(t->loading());
  EXPECT_FALSE(t->open());
  EXPECT_EQ(g_openCalls.load(), 1);
  ASSERT_EQ(logs.size(), 1u);
  EXPECT_NE(logs[0].find("Mozc failed to open"), std::string::npos) << logs[0];
  EXPECT_NE(logs[0].find(paths.profileDir), std::string::npos) << logs[0];
}

TEST(MozcInProcessTest, PreloadLogsReadyInBackground) {
  resetStub(1);
  const auto preload = std::filesystem::temp_directory_path() / "sebtype-mozc-preload-test.bin";
  {
    std::ofstream f(preload, std::ios::binary);
    f << "mozc";
  }
  std::mutex mu;
  std::vector<std::string> logs;
  MozcPaths paths;
  paths.profileDir = "/tmp/sebtype-mozc-inprocess-test-unused";
  paths.preload = preload.string();
  paths.log = [&](const std::string &line) {
    std::lock_guard<std::mutex> hold(mu);
    logs.push_back(line);
  };
  auto t = makeMozcTransport(paths);
  waitLoaded(*t);
  std::error_code ec;
  std::filesystem::remove(preload, ec);
  EXPECT_FALSE(t->loading());
  EXPECT_TRUE(t->open());
  EXPECT_EQ(g_openCalls.load(), 1);
  std::lock_guard<std::mutex> hold(mu);
  ASSERT_EQ(logs.size(), 1u);
  EXPECT_NE(logs[0].find("Mozc ready in "), std::string::npos) << logs[0];
}

TEST(MozcInProcessTest, MissingPreloadLogsFailureWithoutCallingOpen) {
  resetStub(1);
  std::mutex mu;
  std::vector<std::string> logs;
  MozcPaths paths;
  paths.profileDir = "/tmp/sebtype-mozc-inprocess-test-unused";
  paths.preload = "/nonexistent/sebtype-mozc.dll";
  paths.log = [&](const std::string &line) {
    std::lock_guard<std::mutex> hold(mu);
    logs.push_back(line);
  };
  auto t = makeMozcTransport(paths);
  waitLoaded(*t);
  EXPECT_FALSE(t->loading());
  EXPECT_FALSE(t->open());
  EXPECT_EQ(g_openCalls.load(), 0);
  EXPECT_EQ(g_closeCalls.load(), 0);
  std::lock_guard<std::mutex> hold(mu);
  ASSERT_EQ(logs.size(), 1u);
  EXPECT_NE(logs[0].find("Mozc failed to load"), std::string::npos) << logs[0];
  EXPECT_NE(logs[0].find(paths.preload), std::string::npos) << logs[0];
}

TEST(MozcInProcessTest, ForgetWithMissingPreloadReportsError) {
  resetStub(1);
  MozcPaths paths;
  paths.profileDir = "/tmp/sebtype-mozc-inprocess-test-unused";
  paths.preload = "/nonexistent/sebtype-mozc.dll";
  auto t = makeMozcTransport(paths);
  waitLoaded(*t);
  EXPECT_TRUE(t->forgetError().empty());
  t->forget();
  waitLoaded(*t);
  EXPECT_FALSE(t->loading());
  EXPECT_FALSE(t->open());
  EXPECT_EQ(g_openCalls.load(), 0);
  EXPECT_NE(t->forgetError().find("Mozc failed to load"), std::string::npos) << t->forgetError();
  EXPECT_NE(t->forgetError().find(paths.preload), std::string::npos) << t->forgetError();
}
