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
      composing_ = false;
      return true;
    }
    if (!k.release && k.sym == 'n') {
      composing_ = true;
      preeditText_ = "n";
      return true;
    }
    return false;
  }
  std::string takeCommit() override { return std::exchange(commit_, {}); }
  Preedit preedit() override {
    Preedit p;
    if (!preeditText_.empty()) p.segments.push_back({preeditText_, true, false});
    return p;
  }
  Page page() override { return {}; }
  void select(int) override {}
  void changePage(bool) override {}
  void clear() override {
    composing_ = false;
    preeditText_.clear();
    liveContext_.clear();
    ++clearCount;
  }
  void flush() override {
    if (composing_) {
      commit_ = std::exchange(preeditText_, {});
      composing_ = false;
    }
  }
  bool composing() override { return composing_; }
  bool latin() override { return latin_; }
  void setLatin(bool on) override {
    if (on && composing_) {
      commit_ = std::exchange(preeditText_, {});
      composing_ = false;
    }
    latin_ = on;
  }
  bool alternate() override { return alternate_; }
  void setAlternate(bool on) override { alternate_ = on; }

  void setContext(const std::string &before, const std::string &after, bool selection) override {
    liveContext_ = before;
    contextCalls.push_back({before, after, selection});
  }
  void setRecentContext(const RecentContext *recent, const std::string &scope) override {
    recentPtr = recent;
    recentScope = scope;
  }

  std::vector<ContextCall> contextCalls;
  const RecentContext *recentPtr = nullptr;
  std::string recentScope;
  std::string liveContext_;
  int clearCount = 0;

 private:
  std::string commit_;
  std::string preeditText_;
  bool composing_ = false;
  bool latin_ = false;
  bool alternate_ = false;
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

void testFocusInDoesNotColdStartStoppedEngine() {
  int factoryCalls = 0;
  Settings s;
  s.languages = {Lang::Chinese, Lang::English};
  Core core(
      [&](Lang l) -> std::unique_ptr<Engine> {
        if (l == Lang::Chinese) {
          ++factoryCalls;
          return std::make_unique<MockEngine>();
        }
        return nullptr;
      },
      s);
  applyClientScope(core, 7001);
  CHECK(core.running(Lang::Chinese) == nullptr);

  Request focusIn{Op::FocusIn};
  focusIn.lang = Lang::Chinese;
  focusIn.before = "冷启动不应发生";
  focusIn.hasBefore = true;
  applyRequestContext(core, focusIn);
  CHECK(factoryCalls == 0 && core.running(Lang::Chinese) == nullptr);

  // First Op::Key with hasBefore=true does start the engine and apply context.
  Request keyReq{Op::Key};
  keyReq.lang = Lang::Chinese;
  keyReq.before = "首次按键上下文";
  keyReq.hasBefore = true;
  applyRequestContext(core, keyReq);
  CHECK(factoryCalls == 1 && core.running(Lang::Chinese) != nullptr);
}

void testInterleavedFocusInDelayedFocusOutAndFirstKeyTakeover() {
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

  Composer composer;
  uint32_t focusedScopePid = 0;

  // 1. App A (authPid=100, thread=10) commits "你" (into pendingTurn_) and starts composing "n".
  applyClientScope(core, 100);
  focusedScopePid = 100;
  Request aCommit{Op::Key};
  aCommit.client = 100, aCommit.thread = 10, aCommit.lang = Lang::Chinese, aCommit.key = {'a', 0, false};
  composer.resets(aCommit);
  CHECK(core.key(aCommit.key) && core.takeCommit() == "你");

  Request aComp{Op::Key};
  aComp.client = 100, aComp.thread = 10, aComp.lang = Lang::Chinese, aComp.key = {'n', 0, false};
  composer.resets(aComp);
  CHECK(core.key(aComp.key) && zh->composing());

  // 2. App B (authPid=200, thread=20, SAME language Chinese) sends FocusIn with hasBefore="今天".
  // Must resolve App A's ownership BEFORE switching scope and BEFORE applying App B's hasBefore!
  Request bFocusIn{Op::FocusIn};
  bFocusIn.client = 200, bFocusIn.thread = 20, bFocusIn.lang = Lang::Chinese;
  bFocusIn.before = "今天", bFocusIn.hasBefore = true;
  CHECK(resolveOtherComposer(core, composer, bFocusIn));
  CHECK(!zh->composing());
  // App A's pending turn "你" was flushed to App A's own scope (win-pid:100), never App B's!
  CHECK(core.recentContext().recentText("win-pid:100") == "你");
  CHECK(core.recentContext().recentText("win-pid:200").empty());

  applyClientScope(core, 200);
  focusedScopePid = 200;
  applyRequestContext(core, bFocusIn);
  CHECK(core.activeScope() == "win-pid:200");
  CHECK(zh->liveContext_ == "今天");

  // 3. Delayed FocusOut from App A arrives: composer.resets() is false, so App B's scope and context stay intact.
  Request aFocusOut{Op::FocusOut};
  aFocusOut.client = 100, aFocusOut.thread = 10, aFocusOut.lang = Lang::Chinese;
  CHECK(!composer.resets(aFocusOut));
  CHECK(!clearClientScopeOnFocusOut(core, /*authPid=*/100, focusedScopePid, /*isActiveComposer=*/false));
  CHECK(core.activeScope() == "win-pid:200");
  CHECK(core.recentContext().recentText("win-pid:200").empty());

  // 4. First key from App B arrives (with hasBefore=false, e.g. locked TSF on keydown):
  // shouldClearOnTakeOver MUST be false so App B's FocusIn context ("今天") is NOT wiped!
  Request bFirstKey{Op::Key};
  bFirstKey.client = 200, bFirstKey.thread = 20, bFirstKey.lang = Lang::Chinese, bFirstKey.key = {'n', 0, false};
  bFirstKey.hasBefore = false;
  const int clearsBefore = zh->clearCount;
  CHECK(!shouldClearOnTakeOver(core, composer, bFirstKey));
  composer.resets(bFirstKey);
  CHECK(zh->clearCount == clearsBefore);
  CHECK(zh->liveContext_ == "今天");
  CHECK(core.key(bFirstKey.key) && zh->composing());

  // 5. Contrast: if App C (300, 30) sends Op::Key directly WITHOUT FocusIn while App B still owns composer,
  // shouldClearOnTakeOver MUST be true so App B's composition is cleared.
  Request cDirectKey{Op::Key};
  cDirectKey.client = 300, cDirectKey.thread = 30, cDirectKey.lang = Lang::Chinese, cDirectKey.key = {'n', 0, false};
  CHECK(shouldClearOnTakeOver(core, composer, cDirectKey));
}

void testClearLiveContextOnIdleAppSwitchAndComposingKeySkip() {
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

  uint32_t contextOwnerPid = 0;

  // App A (PID 100) focuses in with hasBefore=true and types NOTHING (no active composer).
  applyClientScope(core, 100);
  Request aFocus{Op::FocusIn};
  aFocus.lang = Lang::Chinese, aFocus.before = "App A private draft", aFocus.hasBefore = true;
  clearStaleContextOnSwitch(core, 100, contextOwnerPid, /*willSetContext=*/true);
  CHECK(applyRequestContext(core, aFocus));
  CHECK(zh->liveContext_ == "App A private draft");
  CHECK(contextOwnerPid == 100);

  // App B (PID 200) focuses in with hasBefore=false (e.g. locked TSF store / terminal):
  // App A's live context MUST be cleared even though App A never started a composition!
  applyClientScope(core, 200);
  Request bFocus{Op::FocusIn};
  bFocus.lang = Lang::Chinese, bFocus.hasBefore = false;
  clearStaleContextOnSwitch(core, 200, contextOwnerPid, /*willSetContext=*/false);
  CHECK(!applyRequestContext(core, bFocus));
  CHECK(zh->liveContext_.empty());
  CHECK(contextOwnerPid == 200);

  // While App B is composing, Op::Key with hasBefore=true MUST NOT overwrite live context mid-composition.
  Request bStart{Op::Key};
  bStart.lang = Lang::Chinese, bStart.before = "App B live", bStart.hasBefore = true, bStart.key = {'n', 0, false};
  CHECK(applyRequestContext(core, bStart));
  CHECK(core.key(bStart.key) && zh->composing());
  CHECK(zh->liveContext_ == "App B live");

  Request bMidComp{Op::Key};
  bMidComp.lang = Lang::Chinese, bMidComp.before = "stale mid-comp", bMidComp.hasBefore = true,
  bMidComp.key = {'n', 0, false};
  CHECK(!applyRequestContext(core, bMidComp));
  CHECK(zh->liveContext_ == "App B live");
}

void testExpandedProtocolAndComposer() {
  // Encode/decode round-trip for expanded candidate window Request & Reply (#849).
  Request q{Op::Candidates};
  q.lang = Lang::Chinese;
  q.index = 24;
  q.count = 80;
  q.client = 42;
  q.thread = 7;
  Request qDec;
  CHECK(decode(encode(q), qDec));
  CHECK(qDec.op == Op::Candidates && qDec.index == 24 && qDec.count == 80 && qDec.client == 42 && qDec.thread == 7);

  Reply r;
  r.refreshed = true;
  r.hasMore = true;
  r.highlighted = 14;
  r.pageSize = 6;
  r.page.items = {{"是", ""}, {"时", ""}};
  Reply rDec;
  CHECK(decode(encode(r), rDec));
  CHECK(rDec.refreshed && rDec.hasMore && rDec.highlighted == 14 && rDec.pageSize == 6 && rDec.page.items.size() == 2);

  // Composer enforces ownership for Op::Candidates / Op::SelectAt / Op::HighlightAt.
  Composer c;
  Request k{Op::Key};
  k.client = 100, k.thread = 10;
  c.resets(k);
  Request sameCand{Op::Candidates};
  sameCand.client = 100, sameCand.thread = 10;
  Request otherCand{Op::Candidates};
  otherCand.client = 200, otherCand.thread = 20;
  CHECK(c.resets(sameCand));
  CHECK(!c.resets(otherCand));
  Request otherSelect{Op::SelectAt};
  otherSelect.client = 200, otherSelect.thread = 20;
  CHECK(c.takesOver(otherSelect));
  Request otherMenu{Op::Menu};
  otherMenu.client = 200, otherMenu.thread = 20;
  CHECK(c.takesOver(otherMenu));
}

void testTrayLatinMenuAndStateLanguageHandling() {
  MockEngine *zh = nullptr;
  MockEngine *ja = nullptr;
  Settings s;
  s.languages = {Lang::English, Lang::Chinese, Lang::Japanese};
  Core core(
      [&](Lang l) -> std::unique_ptr<Engine> {
        if (l == Lang::Chinese) {
          auto e = std::make_unique<MockEngine>();
          zh = e.get();
          return e;
        }
        if (l == Lang::Japanese) {
          auto e = std::make_unique<MockEngine>();
          ja = e.get();
          return e;
        }
        return nullptr;
      },
      s);
  Composer composer;

  // Fresh server starts on Lang::English (home language).
  CHECK(core.language() == Lang::English);

  // Op::State with q.lang == Lang::English (liveness probe) does NOT change core.language().
  Request probe{Op::State};
  handleStateRequest(core, composer, probe);
  CHECK(core.language() == Lang::English);

  // Op::Latin with q.lang == Lang::Chinese switches core to Chinese and toggles Latin even without FocusIn.
  Request zhLatin{Op::Latin};
  zhLatin.lang = Lang::Chinese;
  zhLatin.client = 100, zhLatin.thread = 10;
  CHECK(handleLatinRequest(core, composer, zhLatin).empty());
  CHECK(core.language() == Lang::Chinese);
  CHECK(zh != nullptr && zh->latin());
  CHECK(core.icon() == "zh-a");

  // Second Op::Latin toggles Chinese back to 中.
  CHECK(handleLatinRequest(core, composer, zhLatin).empty());
  CHECK(!zh->latin());
  CHECK(core.icon() == "zh");

  // Op::Latin while composing commits unfinished preedit.
  Request keyN{Op::Key};
  keyN.lang = Lang::Chinese, keyN.client = 100, keyN.thread = 10, keyN.key = {'n', 0, false};
  composer.resets(keyN);
  CHECK(core.key(keyN.key) && zh->composing());
  const std::string committed = handleLatinRequest(core, composer, zhLatin);
  CHECK(committed == "n" && !zh->composing() && zh->latin() && core.icon() == "zh-a");

  // Op::State with q.lang == Lang::Japanese populates Japanese menu & icon before any keystroke.
  Request jaState{Op::State};
  jaState.lang = Lang::Japanese;
  handleStateRequest(core, composer, jaState);
  CHECK(core.language() == Lang::Japanese);
  CHECK(core.icon() == "hira");
  const auto jaMenu = core.menu();
  int jaSwitchIdx = -1;
  for (size_t i = 0; i < jaMenu.size(); ++i) {
    if (jaMenu[i].kind == MenuItem::Switch) jaSwitchIdx = static_cast<int>(i);
  }
  CHECK(jaSwitchIdx >= 0);

  // Even if core moved back to Chinese, Op::Menu with q.lang == Lang::Japanese acts on Japanese's menu!
  followLanguage(core, Lang::Chinese);
  CHECK(core.language() == Lang::Chinese);
  Request jaMenuPick{Op::Menu};
  jaMenuPick.lang = Lang::Japanese;
  jaMenuPick.index = jaSwitchIdx;
  CHECK(handleMenuRequest(core, composer, jaMenuPick));
  CHECK(core.language() == Lang::Japanese);
  CHECK(ja != nullptr && ja->alternate());
  CHECK(core.icon() == "kata");

  // Op::Latin with q.lang == Lang::Japanese toggles Japanese Direct (ja-a) and back to Katakana (kata).
  Request jaLatin{Op::Latin};
  jaLatin.lang = Lang::Japanese;
  CHECK(handleLatinRequest(core, composer, jaLatin).empty());
  CHECK(ja->latin() && core.icon() == "ja-a");
  CHECK(handleLatinRequest(core, composer, jaLatin).empty());
  CHECK(!ja->latin() && core.icon() == "kata");

  // Legacy TIP (q.lang == Lang::English) preserves current core.language() instead of switching to English.
  Request legacyLatin{Op::Latin};
  CHECK(legacyLatin.lang == Lang::English);
  CHECK(handleLatinRequest(core, composer, legacyLatin).empty());
  CHECK(core.language() == Lang::Japanese && ja->latin());
}

}  // namespace

int main() {
  testProtocolHasBeforeRoundTrip();
  testTrustedPidScopeAndFocusOut();
  testHybridSetContextAndPasswordGating();
  testFocusInDoesNotColdStartStoppedEngine();
  testInterleavedFocusInDelayedFocusOutAndFirstKeyTakeover();
  testClearLiveContextOnIdleAppSwitchAndComposingKeySkip();
  testExpandedProtocolAndComposer();
  testTrayLatinMenuAndStateLanguageHandling();
  std::printf(failures ? "server context test: %d failed\n" : "server context test: all passed\n", failures);
  return failures ? 1 : 0;
}
