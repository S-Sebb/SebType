// SebType on Windows: the one server per user and session. It hosts the core (librime and Mozc in this
// process; Mozc in sebtype-mozc.dll, loaded at the first 日本語 key) for the text service in every app, which
// reach it over a named pipe: one process, so the learned words have one writer. Each app window has its own
// language (#665), which its text service sends with each request. MIT, SebType.
//
//   sebtype-server.exe [/error:N]                 serves (started at logon, or by the text service, with the
//                                                 error its call met, for server.log)
//   sebtype-server.exe /deploy|/sync|/quit|/mozc|/settings
//                                                 tells the server (/deploy and /sync do it themselves when
//                                                 none runs, and return when Rime is done), for setup and the
//                                                 Configurator; /mozc: Mozc reads its files again;
//                                                 /settings: the core reads sebtype.conf again, before it
//                                                 returns (#374); exit codes as /forget's, 7 the server running
//                                                 is too old to (none running reads it when it starts);
//   sebtype-server.exe /deploy-when-idle|/mozc-when-idle  the same for a sync, once typing is idle (#373);
//                                                 /deploy-when-idle returns when done, /mozc-when-idle once queued
//   sebtype-server.exe /deploy-when-idle /queue    returns once queued, for the Configurator's migration (#374),
//                                                 which mustn't wait for typing to end; both fail when the server
//                                                 didn't take it
//   sebtype-server.exe /forget:zh|/forget:ja       the language's engine forgets what it learned (itself when
//                                                 no server runs), for the Configurator (#375); returns when done;
//                                                 exit codes: 2 no mutex, 3 the server didn't answer, 4 it
//                                                 didn't take the request, 5 Rime still busy after 5 minutes,
//                                                 6 something learned couldn't be deleted (server.log says what),
//                                                 7 the server running is too old to forget
#include <sebtype/core.h>
#include <sebtype/hosts.h>

#include "gate.h"
#include "pipe.h"

#include <sddl.h>
#include <shellapi.h>
#include <shlobj.h>
#include <tlhelp32.h>

#include <filesystem>
#include <fstream>
#include <mutex>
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

// %TEMP%\rime.sebtype, where Weasel logged (#129): Rime's log and the server's own (it has no console).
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

// sebtype.conf, which the Configurator writes: the core's settings (its learning, #374) and the candidate
// window's look (the text service's).
Settings readSettings() {
  std::ifstream f(knownFolder(FOLDERID_RoamingAppData) / L"SebType" / L"sebtype.conf");
  std::stringstream s;
  s << f.rdbuf();
  return Settings::parse(s.str());
}

// SebType's Chinese model (#495), beside the server. ggml is built for AVX2 (windows/CMakeLists.txt): an older CPU
// types with Rime alone rather than crash the server.
std::string chineseModel() {
  const auto model = exeDir() / L"chinese.gguf";
  return IsProcessorFeaturePresent(PF_AVX2_INSTRUCTIONS_AVAILABLE) && std::filesystem::exists(model) ? u8(model) : "";
}

std::unique_ptr<Engine> makeEngine(Lang lang) {
  // The folders SebType's Weasel and Mozc (and its mozc_server.exe before #233) used, so learned words and
  // settings carry over.
  if (lang == Lang::Chinese) {
    auto rime = makeRime({u8(exeDir() / L"data"), u8(knownFolder(FOLDERID_RoamingAppData) / L"Rime"), u8(logDir())});
    static const std::string model = chineseModel();
    note(model.empty() ? "中文: Rime alone (no chinese.gguf, or a CPU without AVX2)" : "中文: with its model");
    if (model.empty()) return rime;
    // OpenCC's s2t and t2s for 繁 are in Rime's shared data, under Program Files: OpenCC opens its files by
    // narrow paths, which a user folder's non-ASCII name would break. The text service asks for the model's
    // list (Op::Refresh) while the reply says updating, so the engine needs no READY.
    // Two threads, as on Linux with fewer than 16 hardware threads (Linux uses four with more, #666; no Windows PC
    // with that many was measured). Never more than the cores: on TCSBackEnd's 2 vCPU each ranking took 46 s with
    // four. No polling, as on Linux: on TCSBackEnd with two threads, the rankings that were shown took 20.4 / 65 ms
    // (p50 / p95) without it and 20.0 / 143 ms with it; the candidates are the same either way (#676).
    ChineseModelPaths paths{model, u8(exeDir() / L"data" / L"opencc"), std::thread::hardware_concurrency() >= 4 ? 2 : 1};
    paths.polling = false;
    paths.nextWords = false;  // the box shows only while typing, as with Rime alone
    paths.fieldText = false;  // the context is what was typed since the last key the app took itself
    paths.boxWaits = true;   // the box never reorders a key's list (#694)
    paths.readings = u8(knownFolder(FOLDERID_RoamingAppData) / L"Rime" / L"sebtype_readings.txt");  // setup unzips SebType's Chinese data there
    return withChineseModel(std::move(rime), paths, nullptr);
  }
  // Mozc loads in its own thread, and 日本語 is grey until then (#312).
  if (lang == Lang::Japanese) {
    note("日本語: loading Mozc");
    MozcPaths paths{u8(knownFolder(FOLDERID_LocalAppDataLow) / L"Mozc"), u8(knownFolder(FOLDERID_RoamingAppData) / L"Rime")};
    paths.preload = u8(exeDir() / L"sebtype-mozc.dll");
    paths.laterSuggestions = true;
    paths.log = [](const std::string &line) { note("日本語: " + line); };
    return makeMozc(paths);
  }
  return nullptr;
}

// One server per user and session (Local: this session's namespace); /deploy and /sync take it while they
// stand in for one.
constexpr wchar_t kServerMutex[] = L"Local\\SebType.Server";
std::mutex lock;
Core *core = nullptr;
CoreGate *gate = nullptr;  // the requests' turns at core, under lock
Composer composer;  // under lock

Reply state(bool taken, std::string commit = {}) {
  Reply r;
  r.taken = taken;
  r.commit = commit + core->takeCommit();
  r.deleteBefore = core->takeEdit().deleteBefore;
  r.preedit = core->preedit();
  // Before the page: a list that comes while the page is read is then still refreshed for (#627).
  if (Engine *e = core->running(core->language())) {
    r.updating = e->updating();
    r.listComing = e->listComing();
  }
  r.page = core->page();
  r.aux = core->aux();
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

void deploy() {
  core->engine(Lang::Chinese);
  core->forEachEngine([](Engine &e) { e.deploy(); });
}

void reloadMozc() {
  if (Engine *mozc = core->running(Lang::Japanese)) mozc->reload();
}

// The language of the app that asks: Windows keeps one per app window (#665). What another app was typing in
// another language isn't this one's to type in: it is dropped, not committed here.
bool follow(Lang lang) {
  if (core->language() == lang) return false;
  core->clear();
  core->selectLanguage(lang);
  core->takeNotice(true);  // Windows shows its own switcher
  return true;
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
  if (composer.takesOver(q)) core->clear();
  const bool reset = composer.resets(q);
  bool taken = false;
  std::string commit;
  switch (q.op) {
    case Op::Key:  // in the app's language: the apps share one core, and another app's focus may have moved it
      follow(q.lang);
      followField(q.learning);
      if (!q.before.empty()) core->setContext(q.before);
      if (Engine *e = core->running(q.lang)) e->setBoxWait(std::chrono::milliseconds(q.boxWaitMs));
      taken = core->key(q.key);
      break;
    case Op::Select: core->select(q.index); break;
    case Op::Page: core->changePage(q.next); break;
    case Op::FocusOut:  // another app's typing since stays its own: a late FocusOut neither commits nor drops it
      if (!reset) {
        Reply r = idle(q.lang);
        r.pending = true;  // its text service keeps what it showed (leftInField)
        return r;
      }
      core->focusOut();
      break;
    case Op::FocusIn:  // another app's typing, in another language, goes: its FocusOut keeps what it showed (#688)
      followField(q.learning);
      if (follow(q.lang)) composer.drop();
      core->takeNotice(true);
      break;
    case Op::Language:  // also from another keyboard, which the core never saw: the language starts fresh (#489)
      if (core->language() != q.lang) {
        // The switch commits what was typed into the app that typed it, not another app's: that one's is dropped,
        // and its FocusOut keeps what it showed (#688).
        if (!composer.mine(q)) core->clear(), composer.drop();
        core->selectLanguage(q.lang);
      }
      core->endLatin(q.lang);
      core->takeNotice(true);
      break;
    case Op::Menu: {
      const auto menu = core->menu();
      if (q.index >= 0 && q.index < static_cast<int>(menu.size())) core->activate(menu[q.index]);
      break;
    }
    case Op::Latin:
      // As Weasel's and Mozc's buttons did; what was being typed goes in as letters.
      if (Engine *e = core->engine(core->language())) {
        e->setLatin(!e->latin());
        commit = e->takeCommit();
      }
      break;
    case Op::State: break;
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
    case Op::Deploy:  // Rime's, started for it when no app has typed Chinese yet; Mozc's page size
      deploy();
      break;
    case Op::Mozc:  // in the background: 日本語 is grey until it is done (#312)
      reloadMozc();
      break;
    // A sync's: these drop what is being typed, so they wait until typing is idle (#373); runChores does them.
    case Op::DeployWhenIdle: core->whenIdle(Core::Chore::Deploy, deploy); break;
    case Op::MozcWhenIdle: core->whenIdle(Core::Chore::ReloadJapanese, reloadMozc); break;
    case Op::Sync:
      core->whenIdle(Core::Chore::Save, [] {
        core->engine(Lang::Chinese);
        core->forEachEngine([](Engine &e) { e.save(); });
      });
      break;
    case Op::Quit: break;
    case Op::Forget:  // at once, under the lock: no key reaches the engine meanwhile (Mozc's goes on in the
                      // background); never on the idle queue, the Configurator waits for it
      if (Engine *e = core->engine(q.lang)) e->forget();
      break;
    case Op::Settings: core->setSettings(readSettings()); break;
  }
  Reply r = state(taken, commit);
  r.settings = q.op == Op::Settings;
  if (Engine *e = core->running(q.lang)) {  // for /forget
    r.forgets = q.op == Op::Forget;
    r.langBusy = e->busy();
    r.forgetError = e->forgetError();
  }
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
  bool quit = false;
  serveConnection(pipe, [&](const Request &q, std::string &out) {
    Reply r = handle(q, pipe);
    r.keeps = q.op != Op::Quit;
    out = encode(r);
    // For the worker (#674): Mozc's suggestions for the key, which the text service's Refresh reads (中文's
    // list comes from its model's own worker, update() has none to make), and the language an app turned to,
    // ready for its first key.
    gate->later(r.updating && r.lang == Lang::Japanese, q.op == Op::Language || q.op == Op::FocusIn ? q.lang : Lang::English);
    quit = q.op == Op::Quit;
    quitBy = q.client;
    return !quit;
  });
  if (!quit) return;
  std::lock_guard<std::mutex> hold(lock);
  note(quitBy ? "quit, asked by app " + std::to_string(quitBy) : "quit, asked by /quit");
  core->forEachEngine([](Engine &e) { e.save(); });
  // Not ExitProcess: its DLL detach and librime's static destructors run after the other threads are
  // gone and could wait for one forever. A process stuck exiting can't be terminated (taskkill fails)
  // and keeps the Rime tables mapped, so Setup couldn't replace them (#190).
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
    note("second server (" + origin + "): left, the mutex " + (single ? "is taken" : "failed, error " + std::to_string(error)));
    return 0;
  }
  note("server started (" + origin + "): " + utf8(GetCommandLineW()));
  Core host(makeEngine, readSettings());
  core = &host;
  CoreGate turns(lock, [](bool suggest, Lang warm) {
    if (Engine *e = suggest ? core->running(core->language()) : nullptr) e->update();
    if (Engine *e = warm != Lang::English ? core->running(warm) : nullptr) e->warm();
  });
  gate = &turns;
  // The popup's words in Windows' display language when it is 中文 or 日本語 (#205).
  const LANGID ui = PRIMARYLANGID(GetUserDefaultUILanguage());
  host.setUiLanguage(ui == LANG_CHINESE ? Lang::Chinese : ui == LANG_JAPANESE ? Lang::Japanese : Lang::English);
  // The deploys, syncs and Mozc reloads asked for, once typing is idle (#373).
  std::thread([] {
    for (;; Sleep(1000)) {
      std::lock_guard<std::mutex> hold(lock);
      core->runChores();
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
  // No server: nothing to tell, and one reads Mozc's files when it starts.
  if (q.op == Op::Quit || q.op == Op::Mozc) return call(q, r, 5000), 0;
  const auto failed = [&](int code, const char *what) {
    note(std::string(utf8(arg)) + ": " + what + " (error " + std::to_string(GetLastError()) + "), exit " + std::to_string(code));
    return code;
  };
  if (!call(Request{Op::State}, r, 5000)) {
    // No server: the engine does it here (Rime as Weasel's deployer did), and no server is left running (one
    // started from an elevated Setup would be out of the apps' reach). Holding the server's mutex keeps a
    // second engine from starting meanwhile; an app's next key starts the server after.
    HANDLE single = CreateMutexW(nullptr, TRUE, kServerMutex);
    if (!single) return failed(2, "no mutex");
    bool mine = GetLastError() != ERROR_ALREADY_EXISTS;
    // Taken: by a server starting, until it answers, or by another of these standing in for one, which never
    // answers but lets go when done (setup.ps1's /deploy while the setup wizard's Next asks for its own, #641).
    // Then this one stands in too: the settings may have changed since that one read them.
    for (const DWORD start = GetTickCount(); !mine;) {
      if (call(Request{Op::State}, r, 0)) break;
      const DWORD waited = WaitForSingleObject(single, 200);
      mine = waited == WAIT_OBJECT_0 || waited == WAIT_ABANDONED;  // abandoned: it exited holding it
      if (!mine && GetTickCount() - start > 300000) return failed(3, "the server didn't answer");
    }
    if (mine) {
      // None runs: the next one reads sebtype.conf, and Mozc its files, when it starts.
      if (q.op == Op::Settings || q.op == Op::MozcWhenIdle) return 0;
      const DWORD start = GetTickCount();
      Engine *e = makeEngine(q.op == Op::Forget ? q.lang : Lang::Chinese).release();  // never closed: exiting ends its threads
      q.op == Op::Sync ? e->save() : q.op == Op::Forget ? e->forget() : e->deploy();  // with no server, no one types: at once
      for (; e->busy(); Sleep(200))
        if (GetTickCount() - start > 300000) return failed(5, "still busy after 5 minutes");
      note(utf8(arg) + " in this process: " + std::to_string((GetTickCount() - start) / 1000) + " s");
      r.forgetError = e->forgetError();
      return r.forgetError.empty() ? 0 : failed(6, r.forgetError.c_str());
    }
    CloseHandle(single);
  }
  if (!call(q, r, 5000, 60000)) return failed(4, "the server didn't take the request");
  if (q.op == Op::Forget && !r.forgets) return failed(7, "the server can't forget (one before #375 still runs)");
  if (q.op == Op::Settings) return r.settings ? 0 : failed(7, "the server can't read sebtype.conf again (one before #374 still runs)");
  if (q.op == Op::MozcWhenIdle || queue) return 0;  // queued: it waits for idle typing, the caller doesn't
  // Until Rime is done: setup's typing and the Configurator's next step need it. A forget waits for its engine
  // only, not for a sync's chores waiting until typing is idle (#373).
  for (DWORD start = GetTickCount(); q.op == Op::Forget ? r.langBusy : r.busy; Sleep(200)) {
    if (GetTickCount() - start > 300000) return failed(5, "still busy after 5 minutes");
    Request poll;
    poll.lang = q.lang;  // its engine's forgetError
    if (!call(poll, r, 5000)) return failed(3, "the server didn't answer");
  }
  return q.op == Op::Forget && !r.forgetError.empty() ? failed(6, r.forgetError.c_str()) : 0;
}
