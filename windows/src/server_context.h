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

// Applies hybrid surrounding text from a FocusIn or Key request (never in password fields).
// On FocusIn, only applies when `q.hasBefore` is true AND the language's engine is already running
// (never cold-starting a stopped engine on FocusIn under the server lock).
// On Key, applies when `q.hasBefore` is true OR (for older TIPs doing Ctrl+BackSpace) when `!q.before.empty()`.
inline void applyRequestContext(Core &core, const Request &q) {
  if (core.field() == Field::Password) return;
  if (q.op == Op::FocusIn) {
    if (q.hasBefore && core.running(core.language()) != nullptr) {
      core.setContext(q.before, "", false);
    }
  } else if (q.op == Op::Key) {
    if (q.hasBefore || !q.before.empty()) core.setContext(q.before, "", false);
  }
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

}  // namespace sebtype::win
