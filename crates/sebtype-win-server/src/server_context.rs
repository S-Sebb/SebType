//! RAM-only per-app scoping, hybrid TSF surrounding-text helpers, tray/menu language dispatch,
//! and Windows 11 shell chrome classification.

use sebtype_core::{modifier, Core, Field, Lang, Settings};

use crate::protocol::{Composer, Op, Request};

pub fn pid_scope(pid: u32) -> String {
    if pid != 0 {
        format!("win-pid:{pid}")
    } else {
        String::new()
    }
}

pub fn apply_client_scope(core: &mut Core, auth_pid: u32) {
    let scope = pid_scope(auth_pid);
    core.set_scope(&scope, auth_pid != 0);
}

/// Before switching scope/context on FocusIn or Language, if another app/thread still owns an
/// active composition, clear it under the old app's scope and drop composer ownership so:
/// 1. A delayed FocusOut from the old app returns `pending = true` and never records its text into
///    the new scope.
/// 2. The new app's first key does not run a redundant `takes_over` clear that would wipe
///    FocusIn's `has_before` context.
pub fn resolve_other_composer(core: &mut Core, composer: &mut Composer, q: &Request) -> bool {
    let other_owned = composer.active() && !composer.mine(q);
    let lang = core.language();
    let legacy_composing = !composer.active()
        && !composer.mine(q)
        && core.running(lang).is_some_and(|e| e.composing());
    if !other_owned && !legacy_composing {
        return false;
    }
    core.clear();
    composer.drop_owner();
    true
}

/// Returns true when an incoming Key/Select/Page/Latin/Menu/SelectAt/HighlightAt takes over from
/// another client that still has active ownership (or a legacy pre-#275 client with an active
/// composition). When composer was already dropped cleanly on FocusIn, returns false so FocusIn's
/// `has_before` context is preserved on the first key.
pub fn should_clear_on_take_over(core: &mut Core, composer: &Composer, q: &Request) -> bool {
    if !composer.takes_over(q) {
        return false;
    }
    if composer.active() {
        return true;
    }
    let lang = core.language();
    core.running(lang).is_some_and(|e| e.composing())
}

/// Sentinel `context_owner_client` marking context last touched by an unauthenticated client
/// (`incoming_client == 0`, e.g. when `GetNamedPipeClientProcessId` fails). Never equals `0`
/// ("no owner yet") or any valid Windows PID (multiples of 4), so the next real client always
/// observes a switch and clears stale live context unless it supplies fresh surrounding text.
const UNKNOWN_CONTEXT_OWNER: u32 = u32::MAX;

/// Applies the incoming request's field classification (`Field::Password` vs `Field::Text`) and
/// learning flag to `core`. Password fields always disable learning regardless of `learning`.
/// Returns `true` when `core`'s field or learning state changed.
pub fn apply_request_field(core: &mut Core, password: bool, learning: bool) -> bool {
    let field = if password {
        Field::Password
    } else {
        Field::Text
    };
    let effective_learning = !password && learning;
    if core.field() == field && core.field_learning() == effective_learning {
        return false;
    }
    core.set_field(field, effective_learning);
    true
}

/// Clears stale live field context on running, non-composing engines whenever a different client
/// takes focus or sends a key or language switch (even if the previous client never started a
/// composition).
/// Must be called AFTER `resolve_other_composer()` and `apply_client_scope()` so no `pending_turn`
/// leaks across scopes.
pub fn clear_stale_context_on_switch(
    core: &mut Core,
    incoming_client: u32,
    context_owner_client: &mut u32,
    will_set_context: bool,
) {
    let incoming_owner = if incoming_client != 0 {
        incoming_client
    } else {
        UNKNOWN_CONTEXT_OWNER
    };
    let switched = *context_owner_client != 0 && incoming_owner != *context_owner_client;
    if switched {
        let cur_lang = core.language();
        if !will_set_context && core.running(cur_lang).is_some_and(|e| !e.composing()) {
            core.set_context("", "", false);
        }
        for lang in [Lang::Chinese, Lang::Wubi, Lang::Japanese] {
            if lang != cur_lang {
                if let Some(e) = core.running(lang) {
                    if !e.composing() {
                        e.reset_digit_separator();
                        e.set_context("", "", false);
                    }
                }
            }
        }
    }
    *context_owner_client = incoming_owner;
}

/// Applies hybrid surrounding text from a FocusIn, Language, or Key request (never in password
/// fields, and never mid-composition on `Op::Key`).
/// On FocusIn and Language, only applies when `q.has_before` is true AND the language's engine is
/// already running (never cold-starting a stopped engine under the server lock).
/// On Key, applies when `q.has_before` is true OR (for older TIPs doing Ctrl+BackSpace) when
/// `!q.before.is_empty()`.
pub fn apply_request_context(core: &mut Core, q: &Request) -> bool {
    if core.field() == Field::Password {
        return false;
    }
    let lang = core.language();
    if matches!(q.op, Op::FocusIn | Op::Language) {
        let composing = match core.running(lang) {
            Some(e) => e.composing(),
            None => return false,
        };
        if q.has_before && !composing {
            core.set_context(&q.before, "", false);
            return true;
        }
        return false;
    }
    if q.op == Op::Key {
        if core.running(lang).is_some_and(|e| e.composing()) {
            return false;
        }
        if q.has_before || !q.before.is_empty() {
            core.set_context(&q.before, "", false);
            return true;
        }
    }
    false
}

/// Clears the active scope when the focused client loses focus or disconnects (without clobbering
/// another app that has already taken focus since). Returns true if scope was cleared.
pub fn clear_client_scope_on_focus_out(
    core: &mut Core,
    auth_pid: u32,
    focused_scope_pid: u32,
    is_active_composer: bool,
) -> bool {
    if (auth_pid != 0 && auth_pid == focused_scope_pid) || (is_active_composer && auth_pid == 0) {
        core.set_scope("", false);
        return true;
    }
    false
}

/// Legacy PR 1 compatibility: when settings migrated `[Chinese] Scheme=wubi86` (`wb` enabled,
/// `zh` disabled) before PR 2 migrates Windows TSF profiles from `K_PROFILE_ZH` to `K_PROFILE_WB`,
/// route incoming `Lang::Chinese` requests to `Lang::Wubi`.
pub fn resolve_legacy_wubi_lang(settings: &Settings, lang: Lang) -> Lang {
    if lang == Lang::Chinese
        && settings.languages.contains(&Lang::Wubi)
        && !settings.languages.contains(&Lang::Chinese)
    {
        Lang::Wubi
    } else {
        lang
    }
}

/// Switches core to `lang` when needed: Windows keeps one language per app window (#665). What
/// another app was typing in another language isn't this one's to type in: it is dropped.
pub fn follow_language(core: &mut Core, lang: Lang) -> bool {
    if core.language() == lang {
        return false;
    }
    core.clear();
    core.select_language(lang);
    core.take_notice(true); // Windows shows its own switcher
    true
}

/// Handles `Op::Latin` (tray left-click): selects `q.lang` when specified (keeping backward
/// compatibility with older TIPs that leave `q.lang == Lang::English`), syncs Caps Lock when
/// specified, toggles Latin mode on the target engine, and returns any text committed by leaving
/// composition (#872).
pub fn handle_latin_request(core: &mut Core, composer: &mut Composer, q: &Request) -> String {
    if q.lang != Lang::English {
        if follow_language(core, q.lang) {
            composer.drop_owner();
        }
        core.set_caps_lock((q.key.mods & modifier::LOCK) != 0);
    }
    let lang = core.language();
    if let Some(e) = core.engine(lang) {
        let next = !e.latin();
        e.set_latin(next);
        return e.take_commit();
    }
    String::new()
}

/// Handles `Op::Menu` (tray menu selection): selects `q.lang` when specified so menu indices always
/// match the requesting language's menu, then activates the selected item if in range (#872).
pub fn handle_menu_request(core: &mut Core, composer: &mut Composer, q: &Request) -> bool {
    if q.lang != Lang::English && follow_language(core, q.lang) {
        composer.drop_owner();
    }
    let menu = core.menu();
    if q.index >= 0 && (q.index as usize) < menu.len() {
        core.activate(&menu[q.index as usize]);
        return true;
    }
    false
}

/// Handles `Op::State`: selects `q.lang` when specified (e.g. tray menu refresh before first
/// keystroke) while leaving `q.lang == Lang::English` server-liveness probes untouched (#872).
pub fn handle_state_request(core: &mut Core, composer: &mut Composer, q: &Request) {
    if q.lang != Lang::English && follow_language(core, q.lang) {
        composer.drop_owner();
    }
}

/// Window class names belonging to Windows taskbar / Win11 24H2 XAML tray overflow / input switcher
/// chrome whose foreground focus must NOT reset temporary Shift-English (#778, #872).
pub fn is_taskbar_window_class(class_name: &str) -> bool {
    const CLASSES: [&str; 7] = [
        "Shell_TrayWnd",
        "Shell_SecondaryTrayWnd",
        "NotifyIconOverflowWindow",
        "TopLevelWindowForOverflowXamlIsland",
        "Shell_InputSwitchTopLevelWindow",
        "Shell_InputSwitchDismissOverlayWindow",
        "Xaml_WindowedPopupClass",
    ];
    CLASSES.iter().any(|c| class_name.eq_ignore_ascii_case(c))
}

/// Shell host executables (Win11 TextInputHost / ctfmon) whose transient foreground popups must
/// NOT reset temporary Shift-English (#872).
pub fn is_shell_host_exe(exe_basename: &str) -> bool {
    exe_basename.eq_ignore_ascii_case("TextInputHost.exe")
        || exe_basename.eq_ignore_ascii_case("ctfmon.exe")
}
