// The text service's calls to a server that stops answering and then answers again (windows/src/pipe.h,
// #275): one key waits, the following ones don't and never reach it, and once it answers keys go through
// again, first dropping what the keys it stopped waiting for began, and the server sees those requests'
// apps gone; another app's typing since then is kept (Composer); a server that is gone while waited for lets
// the text service start a new one. An app's calls share one connection, and one the server closed is replaced
// with the request sent once (#674). Uses the real pipe
// name, so it skips while a SebType server runs. windows/build.ps1 runs it; it also builds with MinGW:
//   x86_64-w64-mingw32-g++ -std=c++20 -O2 -static -I windows/src -I core/include windows/test/pipe_test.cpp -o pipe-test.exe
// MIT, SebType.
#include "pipe.h"

#include <algorithm>
#include <atomic>
#include <cstdio>
#include <mutex>
#include <thread>

using namespace sebtype;
using namespace sebtype::win;

namespace {

int failures = 0;
#define CHECK(cond)                                                \
  do {                                                             \
    if (!(cond)) {                                                 \
      std::printf("FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond); \
      ++failures;                                                  \
    }                                                              \
  } while (0)

std::atomic<bool> hang{false}, stop{false};
std::atomic<int> keys{0};    // Key requests the server got
std::atomic<int> resets{0};  // Reset requests
std::atomic<int> gone{0};    // requests whose app had stopped waiting once the server got to them
std::atomic<int> cleared{0};  // Resets that dropped what was being typed
std::atomic<int> connections{0};  // connections the server took
std::atomic<bool> closeAfter{false};  // the server closes each connection after its reply, said to be kept
std::atomic<bool> older{false};       // and says so, as a server before #674
std::mutex lock;
Composer composer;  // as the server's

// Each connection, through the server's own loop: each request answered, unless it hangs, then only once it no
// longer does.
void serve(HANDLE pipe) {
  serveConnection(pipe, [&](const Request &q, std::string &out) {
    if (q.op == Op::Key) ++keys;
    if (q.op == Op::Reset) ++resets;
    while (hang && !stop) Sleep(10);
    if (clientGone(pipe)) {
      ++gone;
    } else {
      std::lock_guard<std::mutex> hold(lock);
      if (composer.resets(q)) ++cleared;
    }
    Reply r;
    r.taken = true;
    r.keeps = !older;
    out = encode(r);
    return !closeAfter && !older;
  }, [] {});
}

HANDLE instance() {
  return CreateNamedPipeW(pipeName().c_str(), PIPE_ACCESS_DUPLEX, PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT,
                          PIPE_UNLIMITED_INSTANCES, 65536, 65536, 0, nullptr);
}

// The next instance is made as soon as a client connects, so the next call never finds no pipe (which is
// a server that is gone, not one that hangs).
void server() {
  HANDLE pipe = instance();
  while (!stop) {
    if (ConnectNamedPipe(pipe, nullptr) || GetLastError() == ERROR_PIPE_CONNECTED) {
      HANDLE next = instance();
      ++connections;
      if (stop) {
        CloseHandle(pipe);
        pipe = next;
        break;
      }
      std::thread(serve, pipe).detach();
      pipe = next;
    } else {
      CloseHandle(pipe);
      pipe = instance();
    }
  }
  CloseHandle(pipe);
}

Request key() {
  Request q{Op::Key};
  q.key = {'a', 0, false};
  return q;
}

// Milliseconds a call took, its result and last error.
struct Took {
  DWORD ms;
  bool ok;
  DWORD error;
};
Took timed(Guarded &g, Op op = Op::Key) {
  Reply r;
  Request q = key();
  q.op = op;
  const DWORD start = GetTickCount();
  const bool ok = g.call(q, r);
  return {GetTickCount() - start, ok, GetLastError()};
}

}  // namespace

// A reply from a server before #375 (no forgets, langBusy, forgetError), #376 (no deleteBefore), #374 (no
// settings), #495 (no updating, refreshed) or #674 (no keeps, pending) still decodes, with what it lacks 0 or false, so the
// caller can tell; one from a newer one carries them. So does a request from a text service before #376 (no
// before) or #674 (no thread).
void replySuffix() {
  Reply now;
  now.commit = "x", now.busy = true, now.forgets = true, now.langBusy = true, now.forgetError = "segment.db: denied";
  now.deleteBefore = 2, now.settings = true, now.updating = true, now.refreshed = true, now.keeps = true, now.pending = true;
  const std::string full = encode(now);
  Reply r;
  CHECK(decode(full, r) && r.commit == "x" && r.busy && r.forgets && r.langBusy && r.forgetError == now.forgetError &&
        r.deleteBefore == 2 && r.settings && r.updating && r.refreshed && r.keeps && r.pending);
  const std::string before674 = full.substr(0, full.size() - 2);
  Reply k;
  CHECK(decode(before674, k) && k.updating && k.refreshed && !k.keeps && !k.pending);
  const std::string before495 = before674.substr(0, before674.size() - 2);
  Reply u;
  CHECK(decode(before495, u) && u.settings && !u.updating && !u.refreshed && !u.keeps);
  const std::string before374 = before495.substr(0, before495.size() - 1);
  Reply b;
  CHECK(decode(before374, b) && b.deleteBefore == 2 && !b.settings);
  const std::string before376 = before374.substr(0, before374.size() - 4);
  Reply c;
  CHECK(decode(before376, c) && c.forgets && c.forgetError == now.forgetError && c.deleteBefore == 0 && !c.settings);
  const std::string old = before376.substr(0, before376.size() - (2 + 4 + now.forgetError.size()));
  Reply o;
  CHECK(decode(old, o) && o.commit == "x" && o.busy && !o.forgets && !o.langBusy && o.forgetError.empty() && !o.settings);
  CHECK(!decode(before374.substr(0, before374.size() - 1), o));  // cut short within the suffix

  Request q = key();
  q.before = "今日の記者", q.thread = 42;
  const std::string asked = encode(q);
  Request d;
  CHECK(decode(asked, d) && d.before == q.before && d.key.sym == q.key.sym && d.thread == 42);
  const std::string before674q = asked.substr(0, asked.size() - 4);
  CHECK(decode(before674q, d) && d.before == q.before && d.thread == 0);
  CHECK(decode(before674q.substr(0, before674q.size() - 4 - q.before.size()), d) && d.before.empty());
}

// A Refresh reads the typing only for the app that typed last (#495): another app's would take its commit. Nor
// for the same app's window on another thread (#674): its text service would write this one's typing into its
// own field. A Reset, which drops what the app's unanswered keys began, is the app's, from whichever thread.
void refreshOnlyForTheTypingApp() {
  Composer c;
  Request k{Op::Key}, mine{Op::Refresh}, other{Op::Refresh}, otherWindow{Op::Refresh}, reset{Op::Reset};
  k.client = mine.client = otherWindow.client = reset.client = 1, other.client = 2;
  k.thread = mine.thread = 10, otherWindow.thread = reset.thread = 11;
  c.resets(k);
  CHECK(c.resets(mine) && !c.resets(other) && !c.resets(otherWindow) && c.resets(reset));
}

// What the server does after a reply (Mozc's suggestions, #674) is skipped when the app's next request is already
// there: that one doesn't wait behind work for the last.
void afterSkippedForAWaitingRequest() {
  const std::wstring name = pipeName() + L".after";
  HANDLE pipe = CreateNamedPipeW(name.c_str(), PIPE_ACCESS_DUPLEX, PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT,
                                 1, 65536, 65536, 0, nullptr);
  HANDLE written = CreateEventW(nullptr, TRUE, FALSE, nullptr);
  int handled = 0, afters = 0;
  std::thread serving([&] {
    ConnectNamedPipe(pipe, nullptr);
    serveConnection(pipe, [&](const Request &, std::string &out) {
      if (handled++ == 0) WaitForSingleObject(written, 5000);  // both keys sent before the first reply
      out = encode(Reply{});
      return true;
    }, [&] { ++afters; });
  });
  HANDLE app = CreateFileW(name.c_str(), GENERIC_READ | GENERIC_WRITE, 0, nullptr, OPEN_EXISTING, 0, nullptr);
  DWORD mode = PIPE_READMODE_MESSAGE, n = 0;
  SetNamedPipeHandleState(app, &mode, nullptr, nullptr);
  const std::string q = encode(key());
  for (int i = 0; i < 2; ++i) WriteFile(app, q.data(), static_cast<DWORD>(q.size()), &n, nullptr);
  SetEvent(written);
  char buf[4096];
  for (int i = 0; i < 2; ++i) ReadFile(app, buf, sizeof(buf), &n, nullptr);
  CloseHandle(app);
  serving.join();
  CloseHandle(written);
  std::printf("2 keys, the second sent before the first's reply: after() ran %d times (before the fix: 2)\n", afters);
  CHECK(handled == 2 && afters == 1);
}

int main() {
  replySuffix();
  refreshOnlyForTheTypingApp();
  afterSkippedForAWaitingRequest();
  Reply r;
  if (call(Request{Op::State}, r, 0, 200)) {
    std::printf("SKIP a SebType server runs\n");
    return 0;
  }
  std::thread(server).detach();
  Sleep(100);
  Guarded g(500, 300, 50);

  Took t = timed(g);
  CHECK(t.ok && !g.down() && gone == 0);

  // The next keys go over the same connection; one the server closed (as a restarted server's are) is
  // replaced, each key reaching it once. An older server's, closed after each reply, isn't kept.
  int took = connections, reachedBefore = keys;
  for (int i = 0; i < 10; ++i) CHECK(timed(g).ok);
  std::printf("10 keys: %d new connections (before #674: 10)\n", connections - took);
  CHECK(connections == took && keys == reachedBefore + 10);
  older = true;
  took = connections, reachedBefore = keys;
  CHECK(timed(g).ok && timed(g).ok);
  older = false;
  CHECK(timed(g).ok);
  CHECK(connections == took + 2 && keys == reachedBefore + 3);
  closeAfter = true;
  CHECK(timed(g).ok);
  closeAfter = false;
  Sleep(50);
  took = connections, reachedBefore = keys;
  CHECK(timed(g).ok && timed(g).ok);
  CHECK(connections == took + 1 && keys == reachedBefore + 2);

  // It stops answering: the first key waits replyMs, the next ones fail at once and don't reach it.
  hang = true;
  t = timed(g);
  std::printf("first key to a hung server: %lu ms\n", t.ms);
  CHECK(!t.ok && t.error == ERROR_TIMEOUT && t.ms >= 450 && g.down());
  const int reached = keys;
  DWORD slowest = 0, total = 0;
  for (int i = 0; i < 20; ++i) {
    t = timed(g);
    CHECK(!t.ok && t.error == ERROR_TIMEOUT);
    slowest = std::max(slowest, t.ms);
    total += t.ms;
    Sleep(20);
  }
  std::printf("next 20 keys: %lu ms in all, slowest %lu ms (before #275: 20 x 5000 ms)\n", total, slowest);
  CHECK(slowest <= 100 && keys == reached);

  // It answers again: the server finds the waiting key's app gone, and within retryMs a Reset drops what that
  // key may have begun before the next key goes through.
  hang = false;
  Sleep(350);
  CHECK(gone >= 1);
  int before = resets, wentBefore = gone, clearedBefore = cleared;
  t = timed(g);
  std::printf("first key after it answers again: %lu ms\n", t.ms);
  CHECK(t.ok && !g.down() && keys == reached + 1 && resets == before + 1 && gone == wentBefore);
  CHECK(cleared == clearedBefore + 1);

  // Two apps: A stops waiting, B types once the server answers again, then A's next call (even Ready) probes.
  // Its Reset must keep B's typing: A's own was dropped with its key.
  {
    Guarded a(500, 300, 50, 1), b(500, 300, 50, 2);
    CHECK(timed(a).ok);
    hang = true;
    CHECK(!timed(a).ok && a.down());
    hang = false;
    CHECK(timed(b).ok);
    Sleep(350);
    before = resets, clearedBefore = cleared;
    t = timed(a, Op::Ready);
    CHECK(t.ok && resets == before + 1 && cleared == clearedBefore);
  }  // the apps quit: their connections close, as all of them do when the server is gone

  // It hangs, then is gone: the text service may start a new one (no ERROR_TIMEOUT).
  hang = true;
  t = timed(g);
  CHECK(!t.ok && g.down());
  stop = true;
  call(Request{Op::State}, r, 0, 50);  // ends the server's wait for a connection
  Sleep(350);
  t = timed(g);
  CHECK(!t.ok && t.error != ERROR_TIMEOUT && !g.down());

  std::printf(failures ? "pipe test: %d failed\n" : "pipe test: all passed\n", failures);
  return failures ? 1 : 0;
}
