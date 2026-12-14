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

inline void applyClientScope(Core &core, uint32_t pid) {
  core.setScope(pidScope(pid), pid != 0);
}

// Applies hybrid surrounding text from a FocusIn or Key request (never in password fields).
// On FocusIn, only applies when `q.hasBefore` is true (distinguishing an empty field `before == ""`
// from a locked/unavailable app or an older text service).
// On Key, applies when `q.hasBefore` is true OR (for older TIPs doing Ctrl+BackSpace) when `!q.before.empty()`.
inline void applyRequestContext(Core &core, const Request &q) {
  if (core.field() == Field::Password) return;
  if (q.op == Op::FocusIn) {
    if (q.hasBefore) core.setContext(q.before, "", false);
  } else if (q.op == Op::Key) {
    if (q.hasBefore || !q.before.empty()) core.setContext(q.before, "", false);
  }
}

// Clears the active scope when the focused client loses focus or disconnects (without clobbering
// another app that has already taken focus since).
inline void clearClientScopeOnFocusOut(Core &core, uint32_t pid, uint32_t focusedClient, bool isActiveComposer) {
  if ((pid != 0 && pid == focusedClient) || (isActiveComposer && pid == 0)) {
    core.setScope("", false);
  }
}

}  // namespace sebtype::win
