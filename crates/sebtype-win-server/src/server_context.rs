//! RAM-only per-app scoping, hybrid TSF surrounding-text helpers, tray/menu language dispatch,
//! and Windows 11 shell chrome classification.

use sebtype_core::{lang_name, modifier, Core, Field, Lang, MenuItem, Settings};

use crate::protocol::{Composer, Op, Reply, Request};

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
///
/// If any running engine is still composing when the switch is observed (for example, a Win32
/// foreground-window notification arriving before the old app's TSF FocusOut or the new app's
/// FocusIn), ownership transfer is deferred so the subsequent FocusIn/Key/Language (after the old
/// composition is resolved) still observes the switch and clears any live context retained across
/// `clear()`.
///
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
    let mut deferred = false;
    if switched {
        let cur_lang = core.language();
        if let Some(e) = core.running(cur_lang) {
            if e.composing() {
                deferred = true;
            } else if !will_set_context {
                core.set_context("", "", false);
            }
        }
        for lang in [Lang::Chinese, Lang::Wubi, Lang::Japanese] {
            if lang != cur_lang {
                if let Some(e) = core.running(lang) {
                    if e.composing() {
                        deferred = true;
                    } else {
                        e.reset_digit_separator();
                        e.set_context("", "", false);
                    }
                }
            }
        }
    }
    if !deferred {
        *context_owner_client = incoming_owner;
    }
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
/// Never cold-starts a stopped engine just to discard the switch notice.
pub fn follow_language(core: &mut Core, lang: Lang) -> bool {
    if core.language() == lang {
        return false;
    }
    core.clear();
    core.select_language(lang);
    if core.running(lang).is_some() {
        core.take_notice(true); // Windows shows its own switcher
    }
    true
}

/// Discards any pending language-switch notice without cold-starting a stopped engine.
/// `Lang::English` has no engine to cold-start so its notice can be cleared immediately.
/// If a CJK target engine is stopped, sets `*suppress_notice = true` so the stale notice is
/// consumed before the next operation that starts or queries the engine.
pub fn discard_notice_without_starting(core: &mut Core, suppress_notice: &mut bool) {
    let lang = core.language();
    if lang == Lang::English || core.running(lang).is_some() {
        let _ = core.take_notice(true);
        *suppress_notice = false;
    } else {
        *suppress_notice = true;
    }
}

/// Consumes a previously deferred language-switch notice right before an operation (such as
/// `Op::Key`) that is about to start/query the active engine and may generate its own notice.
pub fn consume_suppressed_notice(core: &mut Core, suppress_notice: &mut bool) {
    if *suppress_notice {
        *suppress_notice = false;
        let _ = core.take_notice(true);
    }
}

/// Builds the tray menu for `core.language()` without cold-starting a stopped engine.
fn menu_without_starting(core: &Core) -> Vec<MenuItem> {
    let settings = core.settings();
    let both_chinese =
        settings.languages.contains(&Lang::Chinese) && settings.languages.contains(&Lang::Wubi);
    let cur_lang = core.language();
    let mut items = Vec::new();
    for &l in &settings.languages {
        let icon = match l {
            Lang::Chinese => {
                if both_chinese {
                    "py"
                } else {
                    "zh"
                }
            }
            Lang::Wubi => {
                if both_chinese {
                    "wb"
                } else {
                    "zh"
                }
            }
            Lang::Japanese => "hira",
            Lang::English => "en",
        };
        items.push(MenuItem::language(l, lang_name(l), icon, l == cur_lang));
    }
    items.push(MenuItem::separator());
    let label = match cur_lang {
        Lang::Chinese | Lang::Wubi => {
            if settings.traditional == Some(true) {
                Some("繁 → 简\tCtrl+Shift+F")
            } else {
                Some("简 → 繁\tCtrl+Shift+F")
            }
        }
        Lang::Japanese => Some("あ → ア\tAlt+`"),
        Lang::English => None,
    };
    if let Some(label) = label {
        items.push(MenuItem::switch(label));
        items.push(MenuItem::separator());
    }
    items
}

/// Builds a `Reply` from `core` while preserving any pending commits and edits.
/// When `allow_cold_start` is `false` and `core.language()`'s engine is stopped, reads icon, menu,
/// and busy state without instantiating the engine under the server lock.
pub fn state_reply(
    core: &mut Core,
    taken: bool,
    mut commit: String,
    allow_cold_start: bool,
    suppress_notice: &mut bool,
) -> Reply {
    commit.push_str(&core.take_commit());
    let delete_before = core.take_edit().delete_before;
    let lang = core.language();
    if core.running(lang).is_none() && !allow_cold_start {
        let icon = core.icon_for(lang);
        let menu = menu_without_starting(core);
        let page_size = core.settings().page_size;
        let mut busy = core.chores_wait();
        core.for_each_engine(|e| {
            busy = busy || e.busy();
        });
        return Reply {
            taken,
            commit,
            delete_before,
            lang,
            icon,
            menu,
            page_size,
            busy,
            ..Reply::default()
        };
    }
    // Read updating/list_coming BEFORE preedit/page so a list arriving mid-read still triggers refresh.
    let (updating, list_coming) = core
        .running(lang)
        .map_or((false, false), |e| (e.updating(), e.list_coming()));
    let preedit = core.preedit();
    let page = core.page();
    let aux = core.aux();
    let highlighted = core.highlighted();
    let page_size = core.page_size();
    let lang = core.language();
    let icon = core.icon();
    let menu = core.menu();
    let notice = if *suppress_notice {
        *suppress_notice = false;
        let _ = core.take_notice(true);
        String::new()
    } else {
        core.take_notice(true)
    };
    let mut busy = core.chores_wait();
    core.for_each_engine(|e| {
        busy = busy || e.busy();
    });
    Reply {
        taken,
        commit,
        delete_before,
        updating,
        list_coming,
        preedit,
        page,
        aux,
        highlighted,
        page_size,
        lang,
        icon,
        menu,
        notice,
        busy,
        ..Reply::default()
    }
}

/// Completes `Op::FocusIn` (after `resolve_other_composer`, settings reload, and field update)
/// and constructs its `Reply` without cold-starting a stopped target engine.
#[allow(clippy::too_many_arguments)]
pub fn handle_focus_in_request(
    core: &mut Core,
    composer: &mut Composer,
    req: &Request,
    pid: u32,
    auth_pid: u32,
    focused_client: &mut u32,
    focused_scope_pid: &mut u32,
    context_owner_pid: &mut u32,
    suppress_notice: &mut bool,
) -> Reply {
    core.cancel_shift();
    if follow_language(core, req.lang) {
        composer.drop_owner();
    }
    core.set_caps_lock((req.key.mods & modifier::LOCK) != 0);
    if pid != 0 {
        if *focused_client != 0 && pid != *focused_client {
            core.end_latin(req.lang);
        }
        *focused_client = pid;
    }
    apply_client_scope(core, auth_pid);
    *focused_scope_pid = auth_pid;
    let lang = core.language();
    let will_set = core.field() != Field::Password
        && req.has_before
        && core.running(lang).is_some_and(|e| !e.composing());
    clear_stale_context_on_switch(core, auth_pid, context_owner_pid, will_set);
    apply_request_context(core, req);
    discard_notice_without_starting(core, suppress_notice);
    let mut r = state_reply(core, false, String::new(), false, suppress_notice);
    if let Some(e) = core.running(req.lang) {
        r.lang_busy = e.busy();
        r.forget_error = e.forget_error();
    }
    r
}

/// Completes `Op::Language` (after `resolve_other_composer` and settings reload) and constructs
/// its `Reply` without cold-starting a stopped target engine.
#[allow(clippy::too_many_arguments)]
pub fn handle_language_request(
    core: &mut Core,
    composer: &mut Composer,
    req: &Request,
    pid: u32,
    auth_pid: u32,
    focused_client: &mut u32,
    focused_scope_pid: &mut u32,
    context_owner_pid: &mut u32,
    suppress_notice: &mut bool,
) -> Reply {
    core.cancel_shift();
    if pid != 0 {
        *focused_client = pid;
    }
    apply_client_scope(core, auth_pid);
    *focused_scope_pid = auth_pid;
    if core.language() != req.lang {
        if !composer.mine(req) {
            core.clear();
            composer.drop_owner();
        }
        core.select_language(req.lang);
    }
    core.set_caps_lock((req.key.mods & modifier::LOCK) != 0);
    core.end_latin(req.lang);
    let lang = core.language();
    let will_set = core.field() != Field::Password
        && req.has_before
        && core.running(lang).is_some_and(|e| !e.composing());
    clear_stale_context_on_switch(core, auth_pid, context_owner_pid, will_set);
    apply_request_context(core, req);
    discard_notice_without_starting(core, suppress_notice);
    let mut r = state_reply(core, false, String::new(), false, suppress_notice);
    if let Some(e) = core.running(req.lang) {
        r.lang_busy = e.busy();
        r.forget_error = e.forget_error();
    }
    r
}

/// Handles `Op::Reset`: when `authorized` (`Composer::resets`), clears the active composition and
/// returns `None` so the caller emits normal state; when rejected (another app or sibling thread),
/// returns `Some(idle_reply)` immediately without leaking preedit/candidates or consuming pending
/// commits/edits.
pub fn handle_reset_request(core: &mut Core, authorized: bool, lang: Lang) -> Option<Reply> {
    if authorized {
        core.clear();
        None
    } else {
        Some(Reply {
            lang,
            icon: core.icon_for(lang),
            ..Reply::default()
        })
    }
}

/// Handles `Op::Latin` (tray left-click): selects `q.lang` when specified (keeping backward
/// compatibility with older TIPs that leave `q.lang == Lang::English`), syncs Caps Lock when
/// specified, toggles Latin mode on the target engine, and returns any text committed by leaving
/// composition (#872).
pub fn handle_latin_request(
    core: &mut Core,
    composer: &mut Composer,
    q: &Request,
    suppress_notice: &mut bool,
) -> String {
    let mut switched = false;
    if q.lang != Lang::English {
        if follow_language(core, q.lang) {
            composer.drop_owner();
            switched = true;
        }
        core.set_caps_lock((q.key.mods & modifier::LOCK) != 0);
    }
    let lang = core.language();
    if core.engine(lang).is_some() {
        if switched || *suppress_notice {
            *suppress_notice = false;
            let _ = core.take_notice(true);
        }
        if let Some(e) = core.running(lang) {
            let next = !e.latin();
            e.set_latin(next);
            return e.take_commit();
        }
    } else if switched || *suppress_notice {
        *suppress_notice = false;
        let _ = core.take_notice(true);
    }
    String::new()
}

/// Handles `Op::Menu` (tray menu selection): selects `q.lang` when specified so menu indices always
/// match the requesting language's menu, then activates the selected item if in range (#872).
pub fn handle_menu_request(
    core: &mut Core,
    composer: &mut Composer,
    q: &Request,
    suppress_notice: &mut bool,
) -> bool {
    let mut switched = false;
    if q.lang != Lang::English && follow_language(core, q.lang) {
        composer.drop_owner();
        switched = true;
    }
    let menu = core.menu();
    if switched || *suppress_notice {
        *suppress_notice = false;
        let _ = core.take_notice(true);
    }
    if q.index >= 0 && (q.index as usize) < menu.len() {
        core.activate(&menu[q.index as usize]);
        return true;
    }
    false
}

/// Handles `Op::State`: selects `q.lang` when specified (e.g. tray menu refresh before first
/// keystroke) while leaving `q.lang == Lang::English` server-liveness probes untouched (#872).
pub fn handle_state_request(
    core: &mut Core,
    composer: &mut Composer,
    q: &Request,
    suppress_notice: &mut bool,
) {
    if q.lang != Lang::English && follow_language(core, q.lang) {
        composer.drop_owner();
        discard_notice_without_starting(core, suppress_notice);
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
