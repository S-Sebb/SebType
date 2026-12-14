// Unit tests for Windows protocol `hasBefore` round-trip, trusted PID scoping, and hybrid TSF
// surrounding-text forwarding into sebtype::Core (#815). Apache-2.0, SebType.
#include "server_context.h"

#include <sebtype/core.h>

#include <cstdio>
#include <memory>
#include <string>
#include <vector>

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

struct ContextCall {
  std::string before;
  std::string after;
  bool selection = false;
};

class MockEngine final : public Engine {
 public:
  bool key(const Key &k) override {
    if (!k.release && k.sym == 'a') {
      commit_ = "你";
      return true;
    }
    return false;
  }
  std::string takeCommit() override { return std::exchange(commit_, {}); }
  Preedit preedit() override { return {}; }
  Page page() override { return {}; }
  void select(int) override {}
  void changePage(bool) override {}
  void clear() override {}
  void flush() override {}
  bool composing() override { return false; }
  bool latin() override { return false; }
  void setLatin(bool) override {}
  bool alternate() override { return false; }
  void setAlternate(bool) override {}

  void setContext(const std::string &before, const std::string &after, bool selection) override {
    contextCalls.push_back({before, after, selection});
  }
  void setRecentContext(const RecentContext *recent, const std::string &scope) override {
    recentPtr = recent;
    recentScope = scope;
  }

  std::vector<ContextCall> contextCalls;
  const RecentContext *recentPtr = nullptr;
  std::string recentScope;

 private:
  std::string commit_;
};

void testProtocolHasBeforeRoundTrip() {
  Request q{Op::FocusIn};
  q.lang = Lang::Chinese;
  q.learning = true;
  q.client = 4242;
  q.thread = 77;
  q.before = "今天天气";
  q.hasBefore = true;

  const std::string wire = encode(q);
  Request out;
  CHECK(decode(wire, out));
  CHECK(out.op == Op::FocusIn && out.lang == Lang::Chinese && out.learning);
  CHECK(out.client == 4242 && out.thread == 77);
  CHECK(out.before == "今天天气" && out.hasBefore);

  // Empty field with hasBefore=true round-trips distinctly from unavailable/older TIP (hasBefore=false).
  Request emptyQ{Op::FocusIn};
  emptyQ.before = "";
  emptyQ.hasBefore = true;
  Request emptyOut;
  CHECK(decode(encode(emptyQ), emptyOut) && emptyOut.before.empty() && emptyOut.hasBefore);

  // Older TIP wire format (missing trailing hasBefore byte) decodes with hasBefore=false.
  const std::string pre815 = wire.substr(0, wire.size() - 1);
  Request legacy;
  CHECK(decode(pre815, legacy) && legacy.before == "今天天气" && legacy.thread == 77 && !legacy.hasBefore);
}

void testTrustedPidScopeAndFocusOut() {
  MockEngine *zh = nullptr;
  Settings s;
  s.languages = {Lang::Chinese, Lang::English};
  Core core(
      [&](Lang l) -> std::unique_ptr<Engine> {
        if (l == Lang::Chinese) {
          auto e = std::make_unique<MockEngine>();
          zh = e.get();
          return e;
        }
        return nullptr;
      },
      s);
  core.engine(Lang::Chinese);

  // Valid PID establishes a RAM-only scope.
  applyClientScope(core, 1234);
  CHECK(core.activeScope() == "win-pid:1234");
  CHECK(zh && zh->recentScope == "win-pid:1234");

  // Stale FocusOut from another app (PID 9999) must NOT clear PID 1234's scope.
  clearClientScopeOnFocusOut(core, /*pid=*/9999, /*focusedClient=*/1234, /*isActiveComposer=*/false);
  CHECK(core.activeScope() == "win-pid:1234");

  // Unknown PID non-composer FocusOut must NOT clear PID 1234's scope.
  clearClientScopeOnFocusOut(core, /*pid=*/0, /*focusedClient=*/1234, /*isActiveComposer=*/false);
  CHECK(core.activeScope() == "win-pid:1234");

  // Focused client FocusOut / disconnect clears scope.
  clearClientScopeOnFocusOut(core, /*pid=*/1234, /*focusedClient=*/1234, /*isActiveComposer=*/false);
  CHECK(core.activeScope().empty());
  CHECK(zh->recentScope.empty());

  // PID 0 never receives a named scope.
  applyClientScope(core, 0);
  CHECK(core.activeScope().empty());
}

void testHybridSetContextAndPasswordGating() {
  MockEngine *zh = nullptr;
  Settings s;
  s.languages = {Lang::Chinese, Lang::English};
  Core core(
      [&](Lang l) -> std::unique_ptr<Engine> {
        if (l == Lang::Chinese) {
          auto e = std::make_unique<MockEngine>();
          zh = e.get();
          return e;
        }
        return nullptr;
      },
      s);
  core.engine(Lang::Chinese);
  applyClientScope(core, 5678);

  // FocusIn with hasBefore=false (locked/unavailable app) leaves own-commit tracking untouched.
  Request lockedFocus{Op::FocusIn};
  lockedFocus.hasBefore = false;
  applyRequestContext(core, lockedFocus);
  CHECK(zh->contextCalls.empty());

  // FocusIn with hasBefore=true and non-empty before forwards surrounding text.
  Request focusText{Op::FocusIn};
  focusText.before = "我在写代码";
  focusText.hasBefore = true;
  applyRequestContext(core, focusText);
  CHECK(zh->contextCalls.size() == 1 && zh->contextCalls.back().before == "我在写代码" &&
        zh->contextCalls.back().after.empty() && !zh->contextCalls.back().selection);

  // Commit a turn, then FocusIn with hasBefore=true and empty before (chat Send cleared the field):
  // setContext("", "", false) runs AND flushes the pending turn into same-app RecentContext.
  CHECK(core.key({'a', 0, false}));
  CHECK(core.takeCommit() == "你");
  Request emptyFocus{Op::FocusIn};
  emptyFocus.before = "";
  emptyFocus.hasBefore = true;
  applyRequestContext(core, emptyFocus);
  CHECK(zh->contextCalls.size() == 2 && zh->contextCalls.back().before.empty());
  CHECK(core.recentContext().recentText("win-pid:5678") == "你");

  // Op::Key with hasBefore=true forwards fresh context (first key of a new composition after caret move).
  Request firstKey{Op::Key};
  firstKey.before = "移动到这里";
  firstKey.hasBefore = true;
  applyRequestContext(core, firstKey);
  CHECK(zh->contextCalls.size() == 3 && zh->contextCalls.back().before == "移动到这里");

  // Op::Key with hasBefore=false and empty before does NOT call setContext.
  Request midCompKey{Op::Key};
  midCompKey.before = "";
  midCompKey.hasBefore = false;
  applyRequestContext(core, midCompKey);
  CHECK(zh->contextCalls.size() == 3);

  // Backward compat: older TIP sending non-empty before on Ctrl+BackSpace with hasBefore=false still forwards.
  Request legacyUndo{Op::Key};
  legacyUndo.before = "今日";
  legacyUndo.hasBefore = false;
  applyRequestContext(core, legacyUndo);
  CHECK(zh->contextCalls.size() == 4 && zh->contextCalls.back().before == "今日");

  // Password field NEVER forwards surrounding text even if hasBefore=true.
  core.setField(Field::Password, false);
  Request pwdFocus{Op::FocusIn};
  pwdFocus.before = "secret123";
  pwdFocus.hasBefore = true;
  applyRequestContext(core, pwdFocus);
  Request pwdKey{Op::Key};
  pwdKey.before = "secret123";
  pwdKey.hasBefore = true;
  applyRequestContext(core, pwdKey);
  CHECK(zh->contextCalls.size() == 4);
}

}  // namespace

int main() {
  testProtocolHasBeforeRoundTrip();
  testTrustedPidScopeAndFocusOut();
  testHybridSetContextAndPasswordGating();
  std::printf(failures ? "server context test: %d failed\n" : "server context test: all passed\n", failures);
  return failures ? 1 : 0;
}
