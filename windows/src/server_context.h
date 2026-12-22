// SebType on Windows: RAM-only per-app scoping and hybrid TSF surrounding-text helpers shared
// between server.cpp and unit tests (#815). Apache-2.0, SebType.
#pragma once

#include "protocol.h"

#include <sebtype/core.h>

#include <cstdint>
#include <string>

namespace sebtype::win {

inline std::string pidScope(uint32_t pid) {
  return pid != 0 ? "win-pid:" + std::to_string(pid) : std::string{};
}

inline void applyClientScope(Core &core, uint32_t authPid) {
  core.setScope(pidScope(authPid), authPid != 0);
}

// Before switching scope/context on FocusIn or Language, if another app/thread still owns an
// active composition, clear it under the old app's scope and drop composer ownership so:
// 1. A delayed FocusOut from the old app returns pending=true and never records its text into the new scope.
// 2. The new app's first key does not run a redundant takesOver clear that would wipe FocusIn's hasBefore context.
inline bool resolveOtherComposer(Core &core, Composer &composer, const Request &q) {
  const bool otherOwned = composer.active() && !composer.mine(q);
  const bool legacyComposing = !composer.active() && !composer.mine(q) &&
                               core.running(core.language()) != nullptr &&
                               core.running(core.language())->composing();
  if (!otherOwned && !legacyComposing) return false;
  core.clear();
  composer.drop();
  return true;
}

// Returns true when an incoming Key/Select/Page/Latin takes over from another client that still has
// active ownership (or a legacy pre-#275 client with an active composition). When composer was already
// dropped cleanly on FocusIn, returns false so FocusIn's hasBefore context is preserved on the first key.
inline bool shouldClearOnTakeOver(Core &core, const Composer &composer, const Request &q) {
  if (!composer.takesOver(q)) return false;
  if (composer.active()) return true;
  Engine *e = core.running(core.language());
  return e != nullptr && e->composing();
}

// Clears stale live field context on a running, non-composing engine whenever a different client
// takes focus or sends a key (even if the previous client never started a composition).
// Must be called AFTER resolveOtherComposer() and applyClientScope() so no pendingTurn_ leaks across scopes.
inline void clearStaleContextOnSwitch(Core &core, uint32_t incomingClient, uint32_t &contextOwnerClient,
                                      bool willSetContext) {
  const bool switched = (contextOwnerClient != 0 && incomingClient != contextOwnerClient);
  if (switched && !willSetContext) {
    if (Engine *e = core.running(core.language()); e != nullptr && !e->composing()) {
      core.setContext("", "", false);
    }
  }
  if (switched || willSetContext) {
    contextOwnerClient = incomingClient;
  }
}

// Applies hybrid surrounding text from a FocusIn or Key request (never in password fields, and never
// mid-composition on Op::Key).
// On FocusIn, only applies when `q.hasBefore` is true AND the language's engine is already running
// (never cold-starting a stopped engine on FocusIn under the server lock).
// On Key, applies when `q.hasBefore` is true OR (for older TIPs doing Ctrl+BackSpace) when `!q.before.empty()`.
inline bool applyRequestContext(Core &core, const Request &q) {
  if (core.field() == Field::Password) return false;
  if (q.op == Op::FocusIn) {
    Engine *e = core.running(core.language());
    if (q.hasBefore && e != nullptr && !e->composing()) {
      core.setContext(q.before, "", false);
      return true;
    }
    return false;
  }
  if (q.op == Op::Key) {
    if (Engine *e = core.running(core.language()); e != nullptr && e->composing()) return false;
    if (q.hasBefore || !q.before.empty()) {
      core.setContext(q.before, "", false);
      return true;
    }
  }
  return false;
}

// Clears the active scope when the focused client loses focus or disconnects (without clobbering
// another app that has already taken focus since). Returns true if scope was cleared.
inline bool clearClientScopeOnFocusOut(Core &core, uint32_t authPid, uint32_t focusedScopePid,
                                       bool isActiveComposer) {
  if ((authPid != 0 && authPid == focusedScopePid) || (isActiveComposer && authPid == 0)) {
    core.setScope("", false);
    return true;
  }
  return false;
}

// Switches core to `lang` when needed: Windows keeps one language per app window (#665). What another app
// was typing in another language isn't this one's to type in: it is dropped, not committed here.
inline bool followLanguage(Core &core, Lang lang) {
  if (core.language() == lang) return false;
  core.clear();
  core.selectLanguage(lang);
  core.takeNotice(true);  // Windows shows its own switcher
  return true;
}

// Handles Op::Latin (tray left-click): selects `q.lang` when specified (keeping backward compatibility with
// older TIPs that leave q.lang == Lang::English), syncs Caps Lock when specified, toggles Latin mode on the
// target engine, and returns any text committed by leaving composition (#872).
inline std::string handleLatinRequest(Core &core, Composer &composer, const Request &q) {
  if (q.lang != Lang::English) {
    if (followLanguage(core, q.lang)) composer.drop();
    core.setCapsLock((q.key.mods & mod::Lock) != 0);
  }
  if (Engine *e = core.engine(core.language())) {
    e->setLatin(!e->latin());
    return e->takeCommit();
  }
  return {};
}

// Handles Op::Menu (tray menu selection): selects `q.lang` when specified so menu indices always match the
// requesting language's menu, then activates the selected item if in range (#872).
inline bool handleMenuRequest(Core &core, Composer &composer, const Request &q) {
  if (q.lang != Lang::English && followLanguage(core, q.lang)) composer.drop();
  const auto menu = core.menu();
  if (q.index >= 0 && q.index < static_cast<int>(menu.size())) {
    core.activate(menu[q.index]);
    return true;
  }
  return false;
}

// Handles Op::State: selects `q.lang` when specified (e.g. tray menu refresh before first keystroke) while
// leaving `q.lang == Lang::English` server-liveness probes untouched (#872).
inline void handleStateRequest(Core &core, Composer &composer, const Request &q) {
  if (q.lang != Lang::English && followLanguage(core, q.lang)) composer.drop();
}

}  // namespace sebtype::win
