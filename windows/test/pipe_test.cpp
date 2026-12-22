// The text service's calls to a server that stops answering and then answers again (windows/src/pipe.h,
// #275): one key waits, the following ones don't and never reach it, and once it answers keys go through
// again, first dropping what the keys it stopped waiting for began, and the server sees those requests'
// apps gone; another app's typing since then is kept (Composer); a server that is gone while waited for lets
// the text service start a new one. An app's calls share one connection, and one the server closed is replaced
// with the request sent once (#674); what a reply leaves for later holds up neither that connection nor a
// Refresh (gate.h, #674). Uses the real pipe
// name, so it skips while a SebType server runs. windows/build.ps1 runs it; it also builds with MinGW:
//   x86_64-w64-mingw32-g++ -std=c++20 -O2 -static -I windows/src -I core/include windows/test/pipe_test.cpp -o pipe-test.exe
// Apache-2.0, SebType.
#include "gate.h"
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
std::atomic<bool> slowLater{false};   // a key's reply leaves slow work for later, as 日本語's suggestions
HANDLE laterStarted = CreateEventW(nullptr, FALSE, FALSE, nullptr), laterDone = CreateEventW(nullptr, FALSE, FALSE, nullptr);
std::mutex lock;
Composer composer;  // as the server's
// The server's turns at its core, and its worker: the slow work holds the core until laterDone.
CoreGate &gate = *new CoreGate(lock, [](bool suggest, Lang) {
  if (!suggest) return;
  SetEvent(laterStarted);
  WaitForSingleObject(laterDone, 5000);
});

// Each connection, through the server's own loop: each request answered, unless it hangs, then only once it no
// longer does.
void serve(HANDLE pipe) {
  serveConnection(pipe, [&](const Request &q, std::string &out) {
    if (q.op == Op::Key) ++keys;
    if (q.op == Op::Reset) ++resets;
    while (hang && !stop) Sleep(10);
    Reply r;
    if (clientGone(pipe)) {
      ++gone;
    } else if (const auto hold = gate.enter(q); !hold.owns_lock()) {
      r.pending = true;  // as the server's handle()
    } else {
      if (composer.resets(q)) ++cleared;
      r.refreshed = q.op == Op::Refresh;
    }
    r.taken = true;
    r.keeps = !older;
    out = encode(r);
    gate.later(q.op == Op::Key && slowLater, Lang::English);
    return !closeAfter && !older;
  });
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
// settings), #495 (no updating, refreshed), #674 (no keeps, pending) or #694 (no listComing) still decodes, with what it lacks 0 or false, so the
// caller can tell; one from a newer one carries them. So does a request from a text service before #376 (no
// before) or #674 (no thread).
void replySuffix() {
  Reply now;
  now.commit = "x", now.busy = true, now.forgets = true, now.langBusy = true, now.forgetError = "segment.db: denied";
  now.deleteBefore = 2, now.settings = true, now.updating = true, now.refreshed = true, now.keeps = true, now.pending = true;
  now.listComing = true, now.hasMore = true, now.highlighted = 14, now.pageSize = 6;
  const std::string full = encode(now);
  Reply r;
  CHECK(decode(full, r) && r.commit == "x" && r.busy && r.forgets && r.langBusy && r.forgetError == now.forgetError &&
        r.deleteBefore == 2 && r.settings && r.updating && r.refreshed && r.keeps && r.pending && r.listComing &&
        r.hasMore && r.highlighted == 14 && r.pageSize == 6);
  const std::string before849 = full.substr(0, full.size() - 9);
  Reply e;
  CHECK(decode(before849, e) && e.listComing && !e.hasMore && e.highlighted == -1 && e.pageSize == 0);
  const std::string before694 = before849.substr(0, before849.size() - 1);
  Reply l;
  CHECK(decode(before694, l) && l.pending && !l.listComing);
  const std::string before674 = before694.substr(0, before694.size() - 2);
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
  q.before = "今日の記者", q.thread = 42, q.hasBefore = true;
  const std::string asked = encode(q);
  Request d;
  CHECK(decode(asked, d) && d.before == q.before && d.key.sym == q.key.sym && d.thread == 42 && d.hasBefore);
  const std::string before815q = asked.substr(0, asked.size() - 1);
  Request d815;
  CHECK(decode(before815q, d815) && d815.before == q.before && d815.thread == 42 && !d815.hasBefore);
  const std::string before674q = before815q.substr(0, before815q.size() - 4);
  CHECK(decode(before674q, d) && d.before == q.before && d.thread == 0 && !d.hasBefore);
  CHECK(decode(before674q.substr(0, before674q.size() - 4 - q.before.size()), d) && d.before.empty() && !d.hasBefore);

  // Empty before with hasBefore=true must round-trip distinctly from hasBefore=false.
  Request emptyField{Op::FocusIn};
  emptyField.before.clear();
  emptyField.hasBefore = true;
  Request decodedEmpty;
  CHECK(decode(encode(emptyField), decodedEmpty) && decodedEmpty.op == Op::FocusIn && decodedEmpty.before.empty() &&
        decodedEmpty.hasBefore);
}

// A Refresh reads the typing only for the app that typed last (#495): another app's would take its commit. Nor
// for the same app's window on another thread (#674): its text service would write this one's typing into its
// own field. A Reset, which drops what the app's unanswered keys began, is the app's, from whichever thread. A
// FocusOut commits it only for the thread that typed it: one that comes late from the app typed in before, after
// another began typing, would commit that one's typing into its own field (#688). That one's first key drops what
// the other typed, which goes into the other's field as it showed.
void refreshOnlyForTheTypingApp() {
  Composer c;
  Request k{Op::Key}, mine{Op::Refresh}, other{Op::Refresh}, otherWindow{Op::Refresh}, reset{Op::Reset};
  k.client = mine.client = otherWindow.client = reset.client = 1, other.client = 2;
  k.thread = mine.thread = 10, otherWindow.thread = reset.thread = 11;
  c.resets(k);
  CHECK(c.resets(mine) && !c.resets(other) && !c.resets(otherWindow) && c.resets(reset));

  Request a{Op::Key}, b{Op::Key}, aOut{Op::FocusOut}, bOut{Op::FocusOut}, bOtherWindowOut{Op::FocusOut};
  a.client = aOut.client = 1, b.client = bOut.client = bOtherWindowOut.client = 2;
  a.thread = aOut.thread = 10, b.thread = bOut.thread = 20, bOtherWindowOut.thread = 21;
  CHECK(!c.takesOver(a));  // app 1's thread 10 typed above: A goes on with its own typing
  c.resets(a);
  CHECK(c.resets(aOut));
  // A typed ni; B types h before A's FocusOut comes: B's composition starts afresh, and A's FocusOut is told
  // it isn't the one typing (as the server's reply says), so A's field gets the ni it showed.
  CHECK(c.takesOver(b));
  c.resets(b);
  CHECK(!c.takesOver(b) && !c.resets(aOut) && !c.resets(bOtherWindowOut) && c.resets(bOut));
  Preedit ni;
  ni.segments.push_back({"ni"});
  Reply notTyping;
  notTyping.pending = true;
  CHECK(leftInField(true, notTyping, "", ni) == "ni");
  Reply typing;
  typing.commit = "你";
  CHECK(leftInField(true, typing, "", ni) == "你" && leftInField(false, typing, "我", ni) == "我ni");
  // A commit whose edit hasn't run yet goes in before the FocusOut's.
  CHECK(leftInField(true, typing, "我", ni) == "我你" && leftInField(true, notTyping, "我", ni) == "我ni");

  // A late key-up from A, after B began typing, neither reaches the core nor takes B's typing over; B's own does.
  Request aUp = a, bUp = b;
  aUp.key.release = bUp.key.release = true;
  CHECK(c.ignores(aUp) && !c.ignores(bUp) && !c.ignores(a));
  CHECK(c.resets(bOut));

  // B's FocusIn in another language drops what A types (the server's follow): A's FocusOut, coming after it, is
  // then no longer the typing app's, and A keeps what it showed rather than an empty commit.
  c.resets(a);
  CHECK(c.resets(aOut));
  c.drop();  // B's FocusIn turned the core to 日本語
  CHECK(!c.resets(aOut) && !c.resets(bOut));

  // A language switch commits what was typed only for the app typing (the server's Op::Language): from B, while A
  // types, A's typing is dropped, not committed into B, and A's FocusOut keeps what A showed.
  Request aLang{Op::Language}, bLang{Op::Language};
  aLang.client = 1, aLang.thread = 10, bLang.client = 2, bLang.thread = 20;
  c.resets(a);
  CHECK(c.mine(aLang) && !c.mine(bLang));
  c.drop();  // B's switch
  CHECK(!c.mine(aLang) && !c.resets(aOut) && leftInField(true, notTyping, "", ni) == "ni");
}

// While the window has yet to draw a key's reply (its edit pending in the app), a key that acts on the list waits
// and so does every key after it, in order, each with its key message (the extra) to hand the app one the server
// didn't take; letters before it go at once; a modifier stays the app's; past the wait, or once drawn, nothing
// waits. The wait starts on any tick, even ones and zeros (#662).
void keysWaitForTheDrawing() {
  DrawQueue<int> d;
  const auto k = [](uint32_t sym, bool release = false) {
    Request q{Op::Key};
    q.key = {sym, 0, release};
    return q;
  };
  CHECK(!d.holds(k(' '), 0, 100));  // nothing pending
  d.ask(100);
  CHECK(!d.holds(k('n'), 1, 110) && !d.holds(k('n', true), 2, 110));  // a letter goes at once
  CHECK(d.holds(k(' '), 3, 120));                                      // Space waits for the drawing
  CHECK(d.holds(k(' ', true), 4, 125) && d.holds(k('h'), 5, 130));     // and what follows, in order
  CHECK(!d.holds(k(0xffe1), 6, 135));                                  // Shift: the app's
  CHECK(!DrawQueue<int>::actsOnList({'a', 0, false}) && DrawQueue<int>::actsOnList({'1', 0, false}) &&
        DrawQueue<int>::actsOnList({0xffb1, 0, false}) && DrawQueue<int>::actsOnList({0xff56, 0, false}) &&
        !DrawQueue<int>::actsOnList({' ', mod::Ctrl, false}));
  const auto keys = d.drawn();
  CHECK(keys.size() == 3 && keys[0].first.key.sym == ' ' && keys[0].second == 3 && keys[1].first.key.release &&
        keys[2].first.key.sym == 'h' && keys[2].second == 5);
  CHECK(!d.pending && d.keys.empty() && !d.holds(k(' '), 7, 140));
  d.ask(0);  // a tick of 0, as GetTickCount wraps
  CHECK(d.holds(k(' '), 8, 0) && !d.expired(999) && d.expired(1000) && !d.holds(k('n'), 9, 1000));
}

int main() {
  replySuffix();
  refreshOnlyForTheTypingApp();
  keysWaitForTheDrawing();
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

  // What a key's reply leaves for later (日本語's suggestions, #674) runs on the server's worker, holding the
  // core: a Refresh meanwhile, on the app's same kept connection, is told at once to ask again; a key waits only
  // for the work under way; a text service before #674 (no thread) still waits for its Refresh.
  slowLater = true;
  CHECK(timed(g).ok);
  slowLater = false;
  CHECK(WaitForSingleObject(laterStarted, 1000) == WAIT_OBJECT_0);
  Reply refreshed;
  DWORD start = GetTickCount();
  CHECK(g.call(Request{Op::Refresh}, refreshed) && refreshed.pending && !refreshed.refreshed);
  const DWORD refreshMs = GetTickCount() - start;
  std::thread([] { Sleep(200); SetEvent(laterDone); }).detach();
  t = timed(g);
  std::printf("while the later work runs: a Refresh %lu ms (before: until it ends), the next key %lu ms (it ends at 200)\n",
              refreshMs, t.ms);
  CHECK(refreshMs < 100 && t.ok && t.ms < 450);
  slowLater = true;
  CHECK(timed(g).ok);
  slowLater = false;
  CHECK(WaitForSingleObject(laterStarted, 1000) == WAIT_OBJECT_0);
  std::thread([] { Sleep(200); SetEvent(laterDone); }).detach();
  start = GetTickCount();
  Request older674{Op::Refresh};
  older674.client = GetCurrentProcessId();
  CHECK(call(older674, refreshed, 1000, 1000) && !refreshed.pending && GetTickCount() - start >= 150);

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
