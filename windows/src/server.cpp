// SebType on Windows: the one server per user and session. It hosts the core (SebType's own 中文
// Pinyin/Wubi 86 engines with chinese.sblm, and SebType's own 日本語 KanaKanjiEngine with ja.dict
// and japanese.sblm on sebtype-rt) for the text service in every app, which reach it over a named pipe: one process,
// so learned words have one writer. Each app window has its own language (#665), which its text service
// sends with each request. Apache-2.0, SebType.
//
//   sebtype-server.exe [/error:N]                 serves (started at logon, or by the text service, with the
//                                                 error its call met, for server.log)
//   sebtype-server.exe /deploy|/sync|/quit|/mozc|/settings
//                                                 tells the server (/deploy and /sync run locally when none
//                                                 runs), for setup and the Configurator; /mozc: 日本語 reads
//                                                 its user stores again; /settings: the core reads sebtype.conf
//                                                 again (swapping Pinyin/Wubi if Scheme changed), before it
//                                                 returns (#374); exit codes as /forget's, 7 the server
//                                                 running is too old to (none running reads it when it starts);
//   sebtype-server.exe /deploy-when-idle|/mozc-when-idle  the same for a sync, once typing is idle (#373);
//                                                 /deploy-when-idle returns when done, /mozc-when-idle once queued
//   sebtype-server.exe /deploy-when-idle /queue    returns once queued, for the Configurator's migration (#374),
//                                                 which mustn't wait for typing to end; both fail when the server
//                                                 didn't take it
//   sebtype-server.exe /forget:zh|/forget:ja       the language's engine forgets what it learned (itself when
//                                                 no server runs), for the Configurator (#375); returns when done;
//                                                 exit codes: 2 no mutex, 3 the server didn't answer, 4 it
//                                                 didn't take the request, 5 engine still busy after 5 minutes,
//                                                 6 something learned couldn't be deleted (server.log says what),
//                                                 7 the server running is too old to forget
#include <sebtype/core.h>
#include <sebtype/expanded_grid.h>
#include <sebtype/hosts.h>

#include "gate.h"
#include "pipe.h"
#include "rime_migrate.h"
#include "server_context.h"
#include "zh_lm.h"

#include <sddl.h>
#include <shellapi.h>
#include <shlobj.h>
#include <tlhelp32.h>

#include <algorithm>
#include <atomic>
#include <cwchar>
#include <exception>
#include <filesystem>
#include <fstream>
#include <memory>
#include <mutex>
#include <optional>
#include <sstream>
#include <thread>

namespace sebtype::win {
namespace {

std::filesystem::path knownFolder(REFKNOWNFOLDERID id) {
  PWSTR p = nullptr;
  std::filesystem::path path;
  if (SUCCEEDED(SHGetKnownFolderPath(id, 0, nullptr, &p))) path = p;
  CoTaskMemFree(p);
  return path;
}

std::filesystem::path exeDir() {
  wchar_t p[MAX_PATH];
  GetModuleFileNameW(nullptr, p, MAX_PATH);
  return std::filesystem::path(p).parent_path();
}

std::string u8(const std::filesystem::path &p) { return utf8(p.wstring()); }

std::filesystem::path settingsPath() { return knownFolder(FOLDERID_RoamingAppData) / L"SebType" / L"sebtype.conf"; }
std::filesystem::path chineseUserDir() { return knownFolder(FOLDERID_RoamingAppData) / L"SebType" / L"chinese"; }
std::filesystem::path japaneseUserDir() { return knownFolder(FOLDERID_RoamingAppData) / L"SebType" / L"japanese"; }
std::filesystem::path legacyRimeDir() { return knownFolder(FOLDERID_RoamingAppData) / L"Rime"; }
bool hasMozcUserData(const std::filesystem::path &dir) {
  std::error_code ec;
  if (!std::filesystem::is_directory(dir, ec)) return false;
  for (const wchar_t *name : {L"mozc_learned.txt", L"mozc_learned.forgotten", L"mozc_learned", L"mozc_learned.own",
                              L"user_dictionary.db", L"config1.db", L"history.db"}) {
    if (std::filesystem::exists(dir / name, ec)) return true;
  }
  return false;
}

std::filesystem::path legacyMozcDir() {
  const auto low = knownFolder(FOLDERID_LocalAppDataLow) / L"Mozc";
  if (hasMozcUserData(low)) return low;
  const auto local = knownFolder(FOLDERID_LocalAppData) / L"Mozc";
  if (hasMozcUserData(local)) return local;
  return low;
}

// %TEMP%\rime.sebtype: server.log (no console; path kept for compatibility with existing test scripts and bug reports).
std::filesystem::path logDir() {
  wchar_t temp[MAX_PATH];
  const auto dir = std::filesystem::path(std::wstring(temp, GetTempPathW(MAX_PATH, temp))) / L"rime.sebtype";
  std::error_code e;
  std::filesystem::create_directories(dir, e);
  return dir;
}

// One line in server.log: starts, slow requests and the command line's failures, for bug reports.
void note(const std::string &line) {
  static std::mutex logLock;
  std::lock_guard<std::mutex> hold(logLock);
  SYSTEMTIME t;
  GetLocalTime(&t);
  char stamp[32];
  snprintf(stamp, sizeof(stamp), "%02d-%02d %02d:%02d:%02d.%03d %lu ", t.wMonth, t.wDay, t.wHour, t.wMinute,
           t.wSecond, t.wMilliseconds, GetCurrentProcessId());
  std::ofstream(logDir() / L"server.log", std::ios::app) << stamp << line << "\n";
}

// Which program started this one, for server.log.
std::string parent() {
  const DWORD self = GetCurrentProcessId();
  DWORD ppid = 0;
  HANDLE snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
  PROCESSENTRY32W e{sizeof(e)};
  for (BOOL ok = Process32FirstW(snap, &e); ok && !ppid; ok = Process32NextW(snap, &e))
    if (e.th32ProcessID == self) ppid = e.th32ParentProcessID;
  std::string name = "?";
  for (BOOL ok = Process32FirstW(snap, &e); ok; ok = Process32NextW(snap, &e))
    if (e.th32ProcessID == ppid) name = utf8(e.szExeFile);
  CloseHandle(snap);
  return name + " " + std::to_string(ppid);
}

struct FileStamp {
  bool exists = false;
  uint64_t mtime = 0;
  uint64_t size = 0;
  bool operator==(const FileStamp &) const = default;
};

FileStamp confStamp() {
  WIN32_FILE_ATTRIBUTE_DATA attr{};
  if (!GetFileAttributesExW(settingsPath().c_str(), GetFileExInfoStandard, &attr)) return {};
  const uint64_t mt =
      (static_cast<uint64_t>(attr.ftLastWriteTime.dwHighDateTime) << 32) | attr.ftLastWriteTime.dwLowDateTime;
  const uint64_t sz = (static_cast<uint64_t>(attr.nFileSizeHigh) << 32) | attr.nFileSizeLow;
  return {true, mt, sz};
}

bool hasMigratedJapanese() {
  std::error_code ec;
  const auto jaDir = japaneseUserDir();
  return std::filesystem::exists(jaDir / L".mozc-migrated", ec) ||
         std::filesystem::exists(jaDir / L"ja_migrated.stamp", ec) || !hasMozcUserData(legacyMozcDir());
}

// sebtype.conf, which the Configurator writes: the core's settings (learning, Chinese scheme/options,
// Japanese HalfWidthSpace, #374, #565, #738) and the candidate window's look (the text service's).
Settings readSettings() {
  std::ifstream f(settingsPath());
  std::stringstream s;
  s << f.rdbuf();
  Settings out = Settings::parse(s.str());
  // Default omitted [Chinese] and [Japanese] keys explicitly so reverting a setting back to default
  // in sebtype.conf updates running engines on /settings.
  if (!out.traditional) out.traditional = false;
  if (!out.fullWidthPunctuation) out.fullWidthPunctuation = true;
  if (!out.emoji) out.emoji = true;
  if (hasMigratedJapanese() && !out.halfWidthSpace) out.halfWidthSpace = false;
  return out;
}

// SebType's Chinese and Japanese models (#495, #565, #790), beside the server. sebtype-rt dispatches
// AVX2 or scalar kernels at runtime, so the models run on any x64 CPU.
std::string chineseModel() {
  const auto model = exeDir() / L"chinese.sblm";
  return std::filesystem::exists(model) ? u8(model) : "";
}

std::string japaneseModel() {
  const auto model = exeDir() / L"japanese.sblm";
  return std::filesystem::exists(model) ? u8(model) : "";
}

// One-time seamless migration of legacy Windows Mozc learned history, user_dictionary.db, and
// config1.db space width into %APPDATA%\SebType\japanese (#565).
void ensureJapaneseMigrated() {
  const auto jaDirPath = japaneseUserDir();
  const auto mozcDir = legacyMozcDir();
  std::error_code ec;
  if (!hasMozcUserData(mozcDir) ||
      std::filesystem::exists(jaDirPath / L"ja_migrated.stamp", ec) ||
      std::filesystem::exists(jaDirPath / L".mozc-migrated", ec)) {
    return;
  }
  makeJapanese({"", 0, 0, u8(jaDirPath), u8(mozcDir), false});
  if (std::filesystem::exists(jaDirPath / L"ja_migrated.stamp", ec)) {
    note("日本語: migrated legacy Mozc data from " + u8(mozcDir));
  } else {
    note("日本語: legacy Mozc migration incomplete (stamp not written; will retry)");
  }
}

// One-time seamless migration of legacy Windows Rime userdb / custom_phrase.txt / menu/page_size
// into PinyinStore and sebtype.conf (#564). Fail-closed: returns false if any read/parse/write failed
// (zh_migrated.stamp is left unwritten so /deploy or the next start retries).
bool ensureRimeMigrated() {
  const auto r = migrate::migrateFromRime(legacyRimeDir(), chineseUserDir(), settingsPath());
  if (!r.ran) return true;
  if (!r.ok) {
    note("中文: legacy Rime migration failed (stamp not written; will retry)");
    return false;
  }
  if (r.learnedCount > 0 || r.tombstoneCount > 0 || r.myWordsCount > 0 || r.syncedDevicesCount > 0 ||
      r.migratedPageSize > 0) {
    note("中文: migrated " + std::to_string(r.learnedCount) + " learned words, " +
         std::to_string(r.tombstoneCount) + " tombstones, " + std::to_string(r.myWordsCount) + " My words, " +
         std::to_string(r.syncedDevicesCount) + " synced device(s)" +
         (r.migratedPageSize > 0 ? ", page_size=" + std::to_string(r.migratedPageSize) : "") + " from Rime");
  }
  return true;
}

// Async-loaded zh_lm::Model wrapper for Wubi 86 ambiguous-code tie-breaking (#738).
// Loads chinese.sblm on a detached background thread via shared_ptr + cancel atomic so Wubi starts
// immediately and destroying WubiEngine on scheme swap never blocks the server lock waiting on model load.
struct WubiLm {
  struct State {
    std::mutex mu;
    std::atomic<bool> cancelled{false};
    std::unique_ptr<zh_lm::Model> model;
  };
  std::shared_ptr<State> st = std::make_shared<State>();

  WubiLm(std::string path, int threads) {
    auto s = st;
    std::thread([s = std::move(s), path = std::move(path), threads] {
      try {
        auto m = std::make_unique<zh_lm::Model>(path, threads, /*polling=*/false);
        if (s->cancelled.load(std::memory_order_acquire)) return;
        std::lock_guard<std::mutex> hold(s->mu);
        if (!s->cancelled.load(std::memory_order_acquire)) s->model = std::move(m);
      } catch (const std::exception &e) {
        note(std::string("中文: Wubi zh_lm load failed: ") + e.what());
      } catch (...) {
        note("中文: Wubi zh_lm load failed");
      }
    }).detach();
  }

  ~WubiLm() {
    st->cancelled.store(true, std::memory_order_release);
    std::lock_guard<std::mutex> hold(st->mu);
    st->model.reset();
  }

  std::vector<float> score(const std::string &context, const std::vector<std::string> &texts) {
    std::unique_lock<std::mutex> hold(st->mu, std::try_to_lock);
    if (!hold.owns_lock() || !st->model) return {};
    try {
      return st->model->plain(context, texts);
    } catch (...) {
      return {};
    }
  }
};

// One server per user and session (Local: this session's namespace); /deploy and /sync take it while they
// stand in for one.
constexpr wchar_t kServerMutex[] = L"Local\\SebType.Server";
std::mutex lock;
Core *core = nullptr;
CoreGate *gate = nullptr;  // the requests' turns at core, under lock
Composer composer;              // under lock
uint32_t focusedClient = 0;     // under lock: PID of last focused app, so same-app focus keeps Shift-English (#778)
uint32_t focusedScopePid = 0;   // under lock: kernel-authenticated peer PID owning core's active RecentContext scope (#815)
uint32_t contextOwnerPid = 0;   // under lock: authenticated PID that last populated live engine field context (#815)
ChineseScheme activeChineseScheme = ChineseScheme::Pinyin;        // under lock
std::optional<ChineseScheme> deferredChineseScheme;               // under lock
FileStamp lastConfStamp;                                          // under lock

std::unique_ptr<Engine> makeEngine(Lang lang) {
  if (lang == Lang::Chinese) {
    ensureRimeMigrated();
    const std::string zhDir = u8(chineseUserDir());
    const std::string zhDict = u8(exeDir() / L"zh.dict");
    const std::string wbDict = u8(exeDir() / L"wb86.dict");
    const ChineseScheme scheme = core ? activeChineseScheme : readSettings().chineseScheme;
    static const std::string model = chineseModel();
    // Conservative thread count (<= 2, matching chinese.cpp): 1 on 2-vCPU VMs so neither Pinyin nor Wubi stalls
    // on ambiguous codes, 2 on 4+ hardware threads.
    const int threads = std::clamp<int>(std::thread::hardware_concurrency() >= 4 ? 2 : 1, 1, 2);

    if (scheme == ChineseScheme::Wubi86) {
      WubiPaths wp;
      wp.dictFile = wbDict;
      wp.userDir = zhDir;
      auto py = makePinyin({zhDict, 0, 0, zhDir, false});
      if (py && py->available()) wp.pinyinFallback = std::move(py);
      if (!model.empty()) {
        auto lm = std::make_shared<WubiLm>(model, threads);
        wp.lmScore = [lm = std::move(lm)](const std::string &ctx, const std::vector<std::string> &texts) {
          return lm->score(ctx, texts);
        };
      }
      note(model.empty() ? "中文: Wubi 86 alone (no chinese.sblm)"
                         : "中文: Wubi 86 with Pinyin fallback and zh_lm");
      return makeWubi(std::move(wp));
    }

    auto pinyin = makePinyin({zhDict, 0, 0, zhDir, false});
    note(model.empty() ? "中文: Pinyin alone (no chinese.sblm)" : "中文: with its model");
    if (model.empty()) return pinyin;
    // 简/繁 tables and character readings come from PinyinEngine's built-in zh.dict tables
    // (readings left empty: zero external files required).
    // No polling, as on Linux (#676).
    ChineseModelPaths paths{model, threads};
    paths.polling = false;
    paths.nextWords = false;  // the box shows only while typing
    paths.fieldText = false;  // the context is what was typed since the last key the app took itself
    return withChineseModel(std::move(pinyin), paths, nullptr);
  }
  // SebType's own zero-GPL Japanese KanaKanjiEngine (ja.dict + japanese.sblm, #565).
  if (lang == Lang::Japanese) {
    const std::string jaDir = u8(japaneseUserDir());
    const std::string jaDict = u8(exeDir() / L"ja.dict");
    const std::string legacyMozc = u8(legacyMozcDir());
    static const std::string model = japaneseModel();
    const int threads = std::clamp<int>(std::thread::hardware_concurrency() >= 4 ? 2 : 1, 1, 2);
    JapanesePaths jp;
    jp.dictFile = jaDict;
    jp.userDir = jaDir;
    jp.legacyMozcDir = legacyMozc;
    jp.touch = false;
    auto ja = makeJapanese(jp);
    note(model.empty() ? "日本語: KanaKanjiEngine alone (no japanese.sblm)"
                       : "日本語: with its model");
    if (model.empty()) return ja;
    JapaneseModelPaths mp;
    mp.model = model;
    mp.threads = threads;
    mp.nextWords = false;  // the box shows only while typing
    mp.fieldText = false;  // the context is what was typed since the last key the app took itself
    mp.polling = false;    // no spinning cores (#666, #676)
    return withJapaneseModel(std::move(ja), mp, nullptr);
  }
  return nullptr;
}

// Swaps the running Chinese engine once no Chinese composition is active, so /settings, /deploy, or
// background sebtype.conf edits never discard user preedit mid-composition (#738). Under lock.
void applyPendingSchemeSwap() {
  const ChineseScheme want = core->settings().chineseScheme;
  if (want == activeChineseScheme) {
    deferredChineseScheme.reset();
    return;
  }
  Engine *zh = core->running(Lang::Chinese);
  if (zh && zh->composing()) {
    if (deferredChineseScheme != want) {
      deferredChineseScheme = want;
      note(std::string("中文: scheme switch to ") + chineseSchemeId(want) + " deferred until composition ends");
    }
    return;
  }
  if (zh) {
    zh->save();
    core->stop(Lang::Chinese);
  }
  activeChineseScheme = want;
  deferredChineseScheme.reset();
  note(std::string("中文: scheme switched to ") + chineseSchemeId(activeChineseScheme));
}

// Re-reads sebtype.conf (when forced or when the file's mtime/size changed) and applies settings.
// Scheme changes are swapped cleanly once composition is idle. Under lock.
void reloadSettings(bool force) {
  const FileStamp stamp = confStamp();
  if (force || stamp != lastConfStamp) {
    Settings next = readSettings();
    lastConfStamp = stamp;
    core->setSettings(std::move(next));
  }
  applyPendingSchemeSwap();
}

// Forgets learned words for both Pinyin and Wubi 86 when Chinese is active in Pinyin mode
// (WubiEngine::forget() already forwards to its Pinyin fallback).
std::string forgetOtherChineseScheme() {
  if (activeChineseScheme == ChineseScheme::Wubi86) return {};
  auto wb = makeWubi({"", 0, 0, u8(chineseUserDir()), nullptr, {}});
  wb->forget();
  return wb->forgetError();
}

Reply state(bool taken, std::string commit = {}) {
  Reply r;
  r.taken = taken;
  r.commit = commit + core->takeCommit();
  r.deleteBefore = core->takeEdit().deleteBefore;
  // Before preedit and page: a list or conversion that arrives while they are read is still refreshed for (#627, #565).
  if (Engine *e = core->running(core->language())) {
    r.updating = e->updating();
    r.listComing = e->listComing();
  }
  r.preedit = core->preedit();
  r.page = core->page();
  r.aux = core->aux();
  r.highlighted = core->highlighted();
  r.pageSize = core->pageSize();
  r.lang = core->language();
  r.icon = core->icon();
  r.menu = core->menu();
  r.notice = core->takeNotice(true);
  r.busy = core->choresWait();
  core->forEachEngine([&](Engine &e) { r.busy = r.busy || e.busy(); });
  return r;
}

// For an app that isn't the one typing: its language's icon, not state(), which would take the notice and the
// commit, and show the preedit, meant for the app that typed.
Reply idle(Lang lang) {
  Reply r;
  r.lang = lang;
  r.icon = core->icon(lang);
  return r;
}

// A private field (#270) learns nothing new. server.log notes each change, which the tests read.
void followField(bool learning) {
  if (core->fieldLearning() == learning) return;
  core->setField(Field::Text, learning);
  note(learning ? "field: learns" : "field: private, learns nothing");
}

bool deploy() {
  const bool migrated = ensureRimeMigrated();
  if (!core->running(Lang::Japanese)) ensureJapaneseMigrated();
  reloadSettings(/*force=*/true);
  if (Engine *zh = core->running(Lang::Chinese);
      zh && zh->composing() && core->settings().chineseScheme != activeChineseScheme) {
    // Keep user preedit intact; applyPendingSchemeSwap() will swap to a fresh engine once composition ends.
    if (Engine *ja = core->running(Lang::Japanese)) {
      ja->save();
      ja->deploy();
    }
    return migrated;
  }
  core->engine(Lang::Chinese);
  if (Engine *ja = core->running(Lang::Japanese)) ja->save();
  core->forEachEngine([](Engine &e) { e.deploy(); });
  return migrated;
}

void reloadJapanese() {
  if (Engine *ja = core->running(Lang::Japanese)) {
    ja->save();
    ja->reload();
  }
}

bool follow(Lang lang) { return followLanguage(*core, lang); }

// Kernel-authenticated named-pipe peer PID for trusted RecentContext scoping (#815).
// Never trusts caller-supplied Request::client; returns 0 (disabling scoping) if the query fails.
uint32_t authenticatedPipePid(HANDLE pipe) {
  ULONG pid = 0;
  return (pipe && pipe != INVALID_HANDLE_VALUE && GetNamedPipeClientProcessId(pipe, &pid))
             ? static_cast<uint32_t>(pid)
             : 0;
}

// The requesting app's process ID: from Request::client, or the named pipe peer PID for older TIPs (#778).
uint32_t clientPid(const Request &q, HANDLE pipe) {
  if (q.client != 0) return q.client;
  return authenticatedPipePid(pipe);
}

bool isTaskbarWindow(HWND hwnd) {
  wchar_t cls[64];
  const int n = GetClassNameW(hwnd, cls, 64);
  if (n > 0 && (_wcsicmp(cls, L"Shell_TrayWnd") == 0 ||
                _wcsicmp(cls, L"Shell_SecondaryTrayWnd") == 0 ||
                _wcsicmp(cls, L"NotifyIconOverflowWindow") == 0 ||
                _wcsicmp(cls, L"TopLevelWindowForOverflowXamlIsland") == 0 ||
                _wcsicmp(cls, L"Shell_InputSwitchTopLevelWindow") == 0 ||
                _wcsicmp(cls, L"Shell_InputSwitchDismissOverlayWindow") == 0 ||
                _wcsicmp(cls, L"Xaml_WindowedPopupClass") == 0)) {
    return true;
  }
  DWORD pid = 0;
  GetWindowThreadProcessId(hwnd, &pid);
  if (pid == 0) return false;
  HANDLE proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
  if (!proc) return false;
  wchar_t path[MAX_PATH];
  DWORD len = MAX_PATH;
  bool shellHost = false;
  if (QueryFullProcessImageNameW(proc, 0, path, &len) && len > 0) {
    const wchar_t *base = wcsrchr(path, L'\\');
    base = base ? base + 1 : path;
    shellHost = _wcsicmp(base, L"TextInputHost.exe") == 0 || _wcsicmp(base, L"ctfmon.exe") == 0;
  }
  CloseHandle(proc);
  return shellHost;
}

void CALLBACK onForegroundWindow(HWINEVENTHOOK, DWORD, HWND hwnd, LONG, LONG, DWORD, DWORD) {
  if (!hwnd || isTaskbarWindow(hwnd)) return;
  DWORD fgPid = 0;
  GetWindowThreadProcessId(hwnd, &fgPid);
  if (fgPid == 0) return;
  std::lock_guard<std::mutex> hold(lock);
  if (focusedClient != 0 && fgPid != focusedClient) {
    // Another app took foreground (including plain Windows English apps that send no SebType requests):
    // end temporary Shift-English so returning to the previous app starts fresh (#778).
    core->endLatin(Lang::Chinese);
    core->endLatin(Lang::Japanese);
    focusedClient = fgPid;
  }
  if (focusedScopePid != 0 && fgPid != focusedScopePid) {
    core->setScope("", false);
    focusedScopePid = 0;
  }
  clearStaleContextOnSwitch(*core, fgPid, contextOwnerPid, /*willSetContext=*/false);
}

Reply handle(const Request &q, HANDLE pipe) {
  const DWORD asked = GetTickCount();
  const auto hold = gate->enter(q);
  // A Refresh, which the app's thread waits for, doesn't wait for the core (#674): it asks again in a frame.
  if (!hold.owns_lock()) {
    Reply r;
    r.pending = true;
    return r;
  }
  const DWORD started = GetTickCount();
  // The app stopped waiting (pipe.h's Guarded) and typed the key itself: done now, it would go in twice (#275).
  if (clientGone(pipe)) {
    note("op " + std::to_string(static_cast<int>(q.op)) + ": dropped, the app stopped waiting after " +
         std::to_string(started - asked) + " ms");
    return {};
  }
  struct Slow {  // a request that took over a second: what waited and what worked
    const Request &q;
    DWORD asked, started;
    ~Slow() {
      const DWORD done = GetTickCount();
      if (done - asked > 1000)
        note("op " + std::to_string(static_cast<int>(q.op)) + " lang " + std::to_string(static_cast<int>(q.lang)) +
             ": waited " + std::to_string(started - asked) + " ms, took " + std::to_string(done - started) + " ms");
    }
  } slow{q, asked, started};
  // Another app's or window's typing isn't carried on in this one's field (#688): it starts fresh; a late key-up
  // from the app typed in before doesn't touch it.
  if (composer.ignores(q)) return idle(q.lang);
  if (shouldClearOnTakeOver(*core, composer, q)) core->clear();
  const bool reset = composer.resets(q);
  const uint32_t pid = clientPid(q, pipe);
  const uint32_t authPid = authenticatedPipePid(pipe);
  bool taken = false;
  std::string commit;
  std::string extraForgetError;
  std::string deployError;
  switch (q.op) {
    case Op::Key: {  // in the app's language: the apps share one core, and another app's focus may have moved it
      follow(q.lang);
      followField(q.learning);
      if (pid != 0) {
        if (focusedClient != 0 && pid != focusedClient) core->endLatin(q.lang);
        focusedClient = pid;
      }
      applyClientScope(*core, authPid);
      focusedScopePid = authPid;
      const bool willSet = core->field() != Field::Password &&
                           !(core->running(core->language()) && core->running(core->language())->composing()) &&
                           (q.hasBefore || !q.before.empty());
      clearStaleContextOnSwitch(*core, authPid, contextOwnerPid, willSet);
      applyRequestContext(*core, q);
      taken = core->key(q.key);
      break;
    }
    case Op::Select: core->select(q.index); break;
    case Op::Page: core->changePage(q.next); break;
    case Op::SelectAt: core->selectExpandedCandidate(q.index); break;
    case Op::HighlightAt: core->highlightCandidate(q.index); break;
    case Op::Candidates: {
      if (!reset) return {};
      Reply r;
      if (Engine *e = core->running(core->language())) {
        r.updating = e->updating();
        r.listComing = e->listComing();
      }
      r.preedit = core->preedit();
      r.aux = core->aux();
      r.lang = core->language();
      r.icon = core->icon();
      r.highlighted = core->highlighted();
      r.pageSize = core->pageSize();
      const int maxCount = q.count > 0 ? std::min<int>(q.count, 512) : kExpandedFetchCount;
      r.page.items = core->candidateWindow(q.index, maxCount, r.hasMore);
      r.page.hasPrev = q.index > 0;
      r.page.hasNext = r.hasMore;
      r.refreshed = true;
      return r;
    }
    case Op::FocusOut:  // another app's typing since stays its own: a late FocusOut neither commits nor drops it
      if (!reset) {
        if (clearClientScopeOnFocusOut(*core, authPid, focusedScopePid, /*isActiveComposer=*/false)) focusedScopePid = 0;
        Reply r = idle(q.lang);
        r.pending = true;  // its text service keeps what it showed (leftInField)
        return r;
      }
      core->focusOut();
      if (clearClientScopeOnFocusOut(*core, authPid, focusedScopePid, /*isActiveComposer=*/true)) focusedScopePid = 0;
      break;
    case Op::FocusIn: {  // another app's typing goes under its own scope before switching scope/context (#688, #815)
      resolveOtherComposer(*core, composer, q);
      reloadSettings(/*force=*/false);
      followField(q.learning);
      core->cancelShift();
      if (follow(q.lang)) composer.drop();
      core->setCapsLock((q.key.mods & mod::Lock) != 0);
      // Reset temporary Shift-English only on app switches; preserve it across same-app fields, menus, and find bars (#778).
      if (pid != 0) {
        if (focusedClient != 0 && pid != focusedClient) core->endLatin(q.lang);
        focusedClient = pid;
      }
      applyClientScope(*core, authPid);
      focusedScopePid = authPid;
      Engine *runningEng = core->running(core->language());
      const bool willSet = core->field() != Field::Password && q.hasBefore && runningEng != nullptr &&
                           !runningEng->composing();
      clearStaleContextOnSwitch(*core, authPid, contextOwnerPid, willSet);
      applyRequestContext(*core, q);
      core->takeNotice(true);
      break;
    }
    case Op::Language:  // also from another keyboard, which the core never saw: the language starts fresh (#489)
      resolveOtherComposer(*core, composer, q);
      reloadSettings(/*force=*/false);
      core->cancelShift();
      if (pid != 0) focusedClient = pid;
      applyClientScope(*core, authPid);
      focusedScopePid = authPid;
      if (core->language() != q.lang) {
        // The switch commits what was typed into the app that typed it, not another app's: that one's is dropped,
        // and its FocusOut keeps what it showed (#688).
        if (!composer.mine(q)) core->clear(), composer.drop();
        core->selectLanguage(q.lang);
      }
      core->setCapsLock((q.key.mods & mod::Lock) != 0);
      core->endLatin(q.lang);
      core->takeNotice(true);
      break;
    case Op::Menu: {
      if (pid != 0) focusedClient = pid;
      applyClientScope(*core, authPid);
      focusedScopePid = authPid;
      handleMenuRequest(*core, composer, q);
      break;
    }
    case Op::Latin:
      // As Weasel's and Mozc's buttons did; what was being typed goes in as letters.
      if (pid != 0) focusedClient = pid;
      applyClientScope(*core, authPid);
      focusedScopePid = authPid;
      commit = handleLatinRequest(*core, composer, q);
      break;
    case Op::State:
      handleStateRequest(*core, composer, q);
      break;
    case Op::Ready: return idle(q.lang);
    case Op::Reset:
      if (reset) core->clear();
      else note("reset: kept, another app has typed since");
      break;
    case Op::Refresh: {  // the typing app's state, the model's list in its page; nothing for another app
      if (!reset) return {};
      Reply r = state(false);
      r.refreshed = true;
      return r;
    }
    case Op::Deploy:  // reloads Chinese and Japanese user stores / settings
      if (!deploy()) deployError = "legacy Rime migration failed";
      break;
    case Op::Mozc:  // reloads Japanese user stores (kept as /mozc for Configurator compatibility)
      reloadJapanese();
      break;
    // A sync's: these drop what is being typed, so they wait until typing is idle (#373); runChores does them.
    case Op::DeployWhenIdle: core->whenIdle(Core::Chore::Deploy, [] { deploy(); }); break;
    case Op::MozcWhenIdle: core->whenIdle(Core::Chore::ReloadJapanese, reloadJapanese); break;
    case Op::Sync:
      core->whenIdle(Core::Chore::Save, [] {
        core->engine(Lang::Chinese);
        core->forEachEngine([](Engine &e) { e.save(); });
        if (!core->running(Lang::Japanese)) {
          std::error_code ec;
          const auto jaDirPath = japaneseUserDir();
          if (std::filesystem::exists(jaDirPath / L"ja_learned.wal", ec)) {
            makeJapanese({"", 0, 0, u8(jaDirPath), u8(legacyMozcDir()), false})->save();
          }
        }
      });
      break;
    case Op::Quit: break;
    case Op::Forget:  // at once, under the lock: no key reaches the engine meanwhile;
                      // never on the idle queue, the Configurator waits for it
      if (q.lang == Lang::Japanese && !core->running(Lang::Japanese)) {
        core->clearRecentContext();
        auto ja = makeJapanese({"", 0, 0, u8(japaneseUserDir()), u8(legacyMozcDir()), false});
        ja->forget();
        extraForgetError = ja->forgetError();
        ja.reset();
      } else {
        core->forget(q.lang);
        if (q.lang == Lang::Chinese) extraForgetError = forgetOtherChineseScheme();
      }
      break;
    case Op::Settings: reloadSettings(/*force=*/true); break;
  }
  Reply r = state(taken, commit);
  // Apply any deferred Chinese scheme swap immediately once composition has ended (after collecting commit/state).
  applyPendingSchemeSwap();
  r.settings = q.op == Op::Settings;
  r.forgets = q.op == Op::Forget;
  if (Engine *e = core->running(q.lang)) {  // for /forget
    r.langBusy = e->busy();
    r.forgetError = e->forgetError();
  }
  if (r.forgetError.empty() && !extraForgetError.empty()) r.forgetError = std::move(extraForgetError);
  if (!deployError.empty()) r.forgetError = std::move(deployError);
  return r;
}

// Apps at any integrity level and in app containers (all application packages, and the restricted ones)
// may connect; the low mandatory label lets low-integrity apps write to it.
SECURITY_ATTRIBUTES *pipeSecurity() {
  static SECURITY_ATTRIBUTES sa{sizeof(sa), nullptr, FALSE};
  if (!sa.lpSecurityDescriptor)
    ConvertStringSecurityDescriptorToSecurityDescriptorW(
        L"D:(A;;GA;;;OW)(A;;GA;;;SY)(A;;GA;;;AC)(A;;GA;;;S-1-15-2-2)S:(ML;;NW;;;LW)", SDDL_REVISION_1,
        &sa.lpSecurityDescriptor, nullptr);
  return &sa;
}

// One app's connection: its requests in turn, until it closes it (pipe.h's Guarded keeps it for its next keys).
void serve(HANDLE pipe) {
  uint32_t quitBy = 0;
  const uint32_t authPid = authenticatedPipePid(pipe);
  bool quit = false;
  serveConnection(pipe, [&](const Request &q, std::string &out) {
    Reply r = handle(q, pipe);
    r.keeps = q.op != Op::Quit;
    out = encode(r);
    // Warm the language an app turned to, ready for its first key (both 中文 and 日本語 compute
    // LM lists on their own model workers, so update() has nothing to do).
    gate->later(false, q.op == Op::Language || q.op == Op::FocusIn ? q.lang : Lang::English);
    quit = q.op == Op::Quit;
    quitBy = q.client;
    return !quit;
  });
  if (!quit) {
    if (authPid != 0) {
      std::lock_guard<std::mutex> hold(lock);
      if (clearClientScopeOnFocusOut(*core, authPid, focusedScopePid, /*isActiveComposer=*/false)) focusedScopePid = 0;
    }
    return;
  }
  std::lock_guard<std::mutex> hold(lock);
  note(quitBy ? "quit, asked by app " + std::to_string(quitBy) : "quit, asked by /quit");
  core->forEachEngine([](Engine &e) { e.save(); });
  // Not ExitProcess: DLL detach and static destructors run after other threads are gone and could wait
  // forever, leaving the server unkillable and holding mapped dictionaries so Setup couldn't replace them (#190).
  TerminateProcess(GetCurrentProcess(), 0);
}

int run() {
  HANDLE token = nullptr;
  TOKEN_ELEVATION elevated{};
  DWORD session = 0, n = 0;
  if (OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &token)) {
    GetTokenInformation(token, TokenElevation, &elevated, sizeof(elevated), &n);
    GetTokenInformation(token, TokenSessionId, &session, sizeof(session), &n);
    CloseHandle(token);
  }
  const std::string origin = std::string(elevated.TokenIsElevated ? "elevated, " : "") + "session " +
                             std::to_string(session) + ", by " + parent();
  // One server per user and session; a second one leaves at once.
  HANDLE single = CreateMutexW(nullptr, TRUE, kServerMutex);
  if (const DWORD error = GetLastError(); !single || error == ERROR_ALREADY_EXISTS) {
    // Let go first: while this handle is open, the mutex stays, and a server started meanwhile leaves too.
    if (single) CloseHandle(single);
    note("second server (" + origin + "): left, the mutex " +
         (single ? "is taken" : "failed, error " + std::to_string(error)));
    return 0;
  }
  note("server started (" + origin + "): " + utf8(GetCommandLineW()));
  ensureRimeMigrated();  // migrate legacy Rime data & menu/page_size before reading sebtype.conf
  const Settings initial = readSettings();
  lastConfStamp = confStamp();
  activeChineseScheme = initial.chineseScheme;
  Core host(makeEngine, initial);
  core = &host;
  CoreGate turns(lock, [](bool suggest, Lang warm) {
    if (Engine *e = suggest ? core->running(core->language()) : nullptr) e->update();
    if (Engine *e = warm != Lang::English ? core->running(warm) : nullptr) e->warm();
  });
  gate = &turns;
  // The popup's words in Windows' display language when it is 中文 or 日本語 (#205).
  const LANGID ui = PRIMARYLANGID(GetUserDefaultUILanguage());
  host.setUiLanguage(ui == LANG_CHINESE ? Lang::Chinese : ui == LANG_JAPANESE ? Lang::Japanese : Lang::English);
  // The deploys, syncs, Japanese reloads, and direct sebtype.conf edits, once typing is idle (#373, #738).
  std::thread([] {
    for (;; Sleep(1000)) {
      std::lock_guard<std::mutex> hold(lock);
      reloadSettings(/*force=*/false);
      core->runChores();
    }
  }).detach();
  // Watch desktop foreground app changes so switching away through a plain-English app (which sends no
  // SebType requests) and back still resets temporary Shift-English (#778).
  std::thread([] {
    if (SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, nullptr, onForegroundWindow, 0, 0,
                        WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS)) {
      MSG msg;
      while (GetMessageW(&msg, nullptr, 0, 0) > 0) {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
      }
    }
  }).detach();
  const std::wstring name = pipeName();
  const auto instance = [&] {
    HANDLE pipe = CreateNamedPipeW(name.c_str(), PIPE_ACCESS_DUPLEX,
                                   PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                                   PIPE_UNLIMITED_INSTANCES, 65536, 65536, 0, pipeSecurity());
    if (pipe == INVALID_HANDLE_VALUE) note("no pipe, error " + std::to_string(GetLastError()));
    return pipe;
  };
  // The next instance is made as an app connects, as pipe_test's server does (#303): made only after the
  // connection's thread started, a quick call could end first and leave no instance, and the next app's call
  // would find no pipe, as if no server ran, and start a second one only to see it leave.
  for (HANDLE pipe = instance(); pipe != INVALID_HANDLE_VALUE;) {
    const bool connected = ConnectNamedPipe(pipe, nullptr) || GetLastError() == ERROR_PIPE_CONNECTED;
    HANDLE next = instance();
    if (connected) std::thread(serve, pipe).detach();  // an app that stops mid-call holds up only its own connection
    else CloseHandle(pipe);
    pipe = next;
  }
  return 1;
}

}  // namespace
}  // namespace sebtype::win

int WINAPI wWinMain(HINSTANCE, HINSTANCE, PWSTR, int) {
  using namespace sebtype;
  using namespace sebtype::win;
  // From the whole command line: wWinMain's own argument came differently on Windows than under Wine, and
  // /deploy from setup.ps1 started a server that never returned.
  int argc = 0;
  wchar_t **argv = CommandLineToArgvW(GetCommandLineW(), &argc);
  const std::wstring arg = argv && argc > 1 ? argv[1] : L"";
  const bool queue = argc > 2 && _wcsicmp(argv[2], L"/queue") == 0;
  LocalFree(argv);
  Request q;
  if (_wcsicmp(arg.c_str(), L"/deploy") == 0) q.op = Op::Deploy;
  else if (_wcsicmp(arg.c_str(), L"/sync") == 0) q.op = Op::Sync;
  else if (_wcsicmp(arg.c_str(), L"/quit") == 0) q.op = Op::Quit;
  else if (_wcsicmp(arg.c_str(), L"/mozc") == 0) q.op = Op::Mozc;
  else if (_wcsicmp(arg.c_str(), L"/deploy-when-idle") == 0) q.op = Op::DeployWhenIdle;
  else if (_wcsicmp(arg.c_str(), L"/mozc-when-idle") == 0) q.op = Op::MozcWhenIdle;
  else if (_wcsicmp(arg.c_str(), L"/forget:zh") == 0) q.op = Op::Forget, q.lang = Lang::Chinese;
  else if (_wcsicmp(arg.c_str(), L"/forget:ja") == 0) q.op = Op::Forget, q.lang = Lang::Japanese;
  else if (_wcsicmp(arg.c_str(), L"/settings") == 0) q.op = Op::Settings;
  else return run();
  Reply r;
  // No server: nothing to tell, and one reads its user stores when it starts.
  if (q.op == Op::Quit || q.op == Op::Mozc) return call(q, r, 5000), 0;
  const auto failed = [&](int code, const char *what) {
    note(std::string(utf8(arg)) + ": " + what + " (error " + std::to_string(GetLastError()) + "), exit " +
         std::to_string(code));
    return code;
  };
  if (!call(Request{Op::State}, r, 5000)) {
    // No server: do the work here, and leave no server running (one started from an elevated Setup would be
    // out of the apps' reach). Holding the server's mutex keeps a second instance from starting meanwhile;
    // an app's next key starts the server after.
    HANDLE single = CreateMutexW(nullptr, TRUE, kServerMutex);
    if (!single) return failed(2, "no mutex");
    bool mine = GetLastError() != ERROR_ALREADY_EXISTS;
    // Taken: by a server starting, until it answers, or by another of these standing in for one, which never
    // answers but lets go when done (#641). Then this one stands in too: settings may have changed since.
    for (const DWORD start = GetTickCount(); !mine;) {
      if (call(Request{Op::State}, r, 0)) break;
      const DWORD waited = WaitForSingleObject(single, 200);
      mine = waited == WAIT_OBJECT_0 || waited == WAIT_ABANDONED;  // abandoned: it exited holding it
      if (!mine && GetTickCount() - start > 300000) return failed(3, "the server didn't answer");
    }
    if (mine) {
      // None runs: the next one reads sebtype.conf and its user stores when it starts.
      if (q.op == Op::Settings || q.op == Op::MozcWhenIdle) {
        ReleaseMutex(single);
        CloseHandle(single);
        return 0;
      }
      const DWORD start = GetTickCount();
      if (q.op == Op::Forget && q.lang == Lang::Japanese) {
        auto ja = makeJapanese({"", 0, 0, u8(japaneseUserDir()), u8(legacyMozcDir()), false});
        ja->forget();
        r.forgetError = ja->forgetError();
        ja.reset();
        note(utf8(arg) + " in this process: " + std::to_string((GetTickCount() - start) / 1000) + " s");
        ReleaseMutex(single);
        CloseHandle(single);
        return r.forgetError.empty() ? 0 : failed(6, r.forgetError.c_str());
      }
      // Standalone /deploy, /sync, /forget:zh: run lightweight store operations without loading LM models.
      if (!ensureRimeMigrated()) {
        ReleaseMutex(single);
        CloseHandle(single);
        return failed(6, "legacy Rime migration failed");
      }
      const auto zhDirPath = chineseUserDir();
      const std::string zhDir = u8(zhDirPath);
      std::string err;
      if (q.op == Op::Forget) {
        auto py = makePinyin({"", 0, 0, zhDir, false});
        py->forget();
        err = py->forgetError();
        auto wb = makeWubi({"", 0, 0, zhDir, nullptr, {}});
        wb->forget();
        if (err.empty()) err = wb->forgetError();
      } else if (q.op == Op::Sync) {
        std::error_code ec;
        if (std::filesystem::exists(zhDirPath / L"zh_learned.wal", ec)) {
          makePinyin({"", 0, 0, zhDir, false})->save();
        }
        if (std::filesystem::exists(zhDirPath / L"wb86_learned.wal", ec)) {
          makeWubi({"", 0, 0, zhDir, nullptr, {}})->save();
        }
        const auto jaDirPath = japaneseUserDir();
        if (std::filesystem::exists(jaDirPath / L"ja_learned.wal", ec)) {
          makeJapanese({"", 0, 0, u8(jaDirPath), u8(legacyMozcDir()), false})->save();
        }
      } else if (q.op == Op::Deploy) {
        ensureJapaneseMigrated();
      }
      note(utf8(arg) + " in this process: " + std::to_string((GetTickCount() - start) / 1000) + " s");
      ReleaseMutex(single);
      CloseHandle(single);
      return err.empty() ? 0 : failed(6, err.c_str());
    }
    CloseHandle(single);
  }
  if (!call(q, r, 5000, 60000)) return failed(4, "the server didn't take the request");
  if (q.op == Op::Forget && !r.forgets) return failed(7, "the server can't forget (one before #375 still runs)");
  if (q.op == Op::Settings)
    return r.settings ? 0 : failed(7, "the server can't read sebtype.conf again (one before #374 still runs)");
  if (q.op == Op::MozcWhenIdle || queue) return 0;  // queued: it waits for idle typing, the caller doesn't
  const std::string deployError = q.op == Op::Deploy ? r.forgetError : std::string{};
  // Until the engine is done: setup's typing and the Configurator's next step need it. A forget waits for its engine
  // only, not for a sync's chores waiting until typing is idle (#373).
  for (DWORD start = GetTickCount(); q.op == Op::Forget ? r.langBusy : r.busy; Sleep(200)) {
    if (GetTickCount() - start > 300000) return failed(5, "still busy after 5 minutes");
    Request poll;
    poll.lang = q.lang;  // its engine's forgetError
    if (!call(poll, r, 5000)) return failed(3, "the server didn't answer");
  }
  if (!deployError.empty()) return failed(6, deployError.c_str());
  return q.op == Op::Forget && !r.forgetError.empty() ? failed(6, r.forgetError.c_str()) : 0;
}
