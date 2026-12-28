//! Server pipe IPC, automatic server launch/recovery, and readiness/refresh timers.

use std::cell::Cell;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::AtomicI32;
use std::sync::OnceLock;

use sebtype_core::{
    modifier, not_ready_icon, not_ready_notice, Key, Lang, Preedit, Readiness, LIST_WAIT,
};
use sebtype_win_server::pipe::Guarded;
use sebtype_win_server::protocol::{Op, Reply, Request};

use super::{ServiceRefGuard, TextService};
use crate::com::ITfContext;
use crate::dll::dll_instance;
use crate::tray_util;
use crate::win32::*;

static SERVER: OnceLock<Guarded> = OnceLock::new();
pub(super) static ACTIVE_SERVICES: AtomicI32 = AtomicI32::new(0);

pub(super) fn server() -> &'static Guarded {
    SERVER.get_or_init(|| {
        // SAFETY: `GetCurrentProcessId` is a lock-free Win32 query with no preconditions.
        let pid = unsafe { GetCurrentProcessId() };
        Guarded::new(3000, 1000, 100, pid)
    })
}

pub(super) fn close_idle_server_pipes() {
    if let Some(s) = SERVER.get() {
        s.close_idle();
    }
}

thread_local! {
    static WATCHING: Cell<*const TextService> = const { Cell::new(ptr::null()) };
    static REFRESHING: Cell<*const TextService> = const { Cell::new(ptr::null()) };
}

unsafe extern "system" fn readiness_timer_proc(_: HWND, _: UINT, _: usize, _: DWORD) {
    let svc = WATCHING.with(|w| w.get());
    if !svc.is_null() {
        let guard = ServiceRefGuard::acquire(svc);
        if guard.get().is_activated() {
            guard.get().poll_readiness();
        } else {
            guard.get().stop_watching();
        }
    }
}

unsafe extern "system" fn refresh_timer_proc(_: HWND, _: UINT, _: usize, _: DWORD) {
    let svc = REFRESHING.with(|r| r.get());
    if !svc.is_null() {
        let guard = ServiceRefGuard::acquire(svc);
        if guard.get().is_activated() {
            guard.get().refresh();
        } else {
            guard.get().stop_refreshing();
        }
    }
}

fn not_ready(icon: &str) -> bool {
    icon.ends_with("-wait") || icon.ends_with("-off")
}

fn same_preedit(a: &Preedit, b: &Preedit) -> bool {
    a.cursor == b.cursor && a.segments == b.segments
}

fn server_path() -> Option<String> {
    let module_path = tray_util::win::module_file_path(dll_instance());
    let resolved = tray_util::resolve_install_exe_path(
        &module_path,
        "sebtype-server.exe",
        tray_util::win::win_file_exists,
    );
    if resolved.is_empty() || !tray_util::win::win_file_exists(&resolved) {
        return None;
    }
    Some(resolved)
}

impl TextService {
    pub(crate) fn drop_undo(&self) {
        {
            let mut r = self.reply.borrow_mut();
            r.preedit = Preedit::default();
            r.page = Default::default();
            r.aux.clear();
        }
        let _ = server().call(Request::new(Op::Reset));
    }

    pub(super) fn send(&self, request: &Request) -> bool {
        match self.send_into(request) {
            Some(r) => {
                *self.reply.borrow_mut() = r;
                true
            }
            None => false,
        }
    }

    pub(super) fn send_into(&self, request: &Request) -> Option<Reply> {
        let error = match server().call(request.clone()) {
            Ok(reply) => {
                self.warned.set(false);
                return Some(reply);
            }
            Err(err) => err,
        };
        if error == ERROR_TIMEOUT || self.secure_mode.get() {
            return None;
        }
        // UAC-elevated and AppContainer processes never start the server (it would run elevated
        // or sandboxed and be unable to serve normal desktop apps). Fail closed on any token query
        // error so a restricted sandbox never spawns a server.
        static CANNOT_SPAWN_SERVER: OnceLock<bool> = OnceLock::new();
        let cannot_spawn = *CANNOT_SPAWN_SERVER.get_or_init(|| {
            // SAFETY: Queries the current process token's elevation type and AppContainer status
            // into stack-owned variables and closes the token handle before returning.
            unsafe {
                let mut token: HANDLE = ptr::null_mut();
                if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                    return true;
                }
                let mut elev_type: u32 = TOKEN_ELEVATION_TYPE_DEFAULT;
                let mut n: DWORD = 0;
                let elev_ok = GetTokenInformation(
                    token,
                    TOKEN_ELEVATION_TYPE,
                    &mut elev_type as *mut u32 as *mut c_void,
                    std::mem::size_of::<u32>() as DWORD,
                    &mut n,
                ) != 0;
                let mut is_app_container: DWORD = 0;
                n = 0;
                let app_container_ok = GetTokenInformation(
                    token,
                    TOKEN_IS_APP_CONTAINER,
                    &mut is_app_container as *mut DWORD as *mut c_void,
                    std::mem::size_of::<DWORD>() as DWORD,
                    &mut n,
                ) != 0;
                CloseHandle(token);
                !elev_ok
                    || elev_type == TOKEN_ELEVATION_TYPE_FULL
                    || !app_container_ok
                    || is_app_container != 0
            }
        });
        if cannot_spawn {
            return None;
        }
        // SAFETY: `GetTickCount64` is a stateless Win32 monotonic clock query.
        let now = unsafe { GetTickCount64() };
        let started = self.server_started.get();
        if started != 0 && now.saturating_sub(started) < 10_000 {
            return None;
        }
        let srv_path = server_path()?;
        let dir = tray_util::parent_dir_of(&srv_path);
        if !dir.is_empty() {
            let mark = to_wide_str(&format!("{dir}\\uninstalling"));
            // SAFETY: `mark` is NUL-terminated UTF-16.
            if unsafe { GetFileAttributesW(mark.as_ptr()) } != INVALID_FILE_ATTRIBUTES {
                return None;
            }
        }
        self.server_started.set(now);

        let si = StartupInfoW {
            cb: std::mem::size_of::<StartupInfoW>() as DWORD,
            ..StartupInfoW::default()
        };
        let mut pi = ProcessInformation::default();
        let app_w = to_wide_str(&srv_path);
        let mut cmd = to_wide_str(&format!("\"{srv_path}\" /error:{error}"));
        // SAFETY: `app_w` is a NUL-terminated UTF-16 executable path, `cmd` is a mutable
        // NUL-terminated UTF-16 command line, `si` has valid `cb`, and `pi` receives the new
        // process/thread handles.
        let launched = unsafe {
            CreateProcessW(
                app_w.as_ptr(),
                cmd.as_mut_ptr(),
                ptr::null(),
                ptr::null(),
                0,
                CREATE_NO_WINDOW | DETACHED_PROCESS,
                ptr::null(),
                ptr::null(),
                &si,
                &mut pi,
            ) != 0
        };
        if !launched {
            return None;
        }
        // SAFETY: `CreateProcessW` succeeded so `pi.h_thread` is a valid handle to close.
        unsafe { CloseHandle(pi.h_thread) };
        let mut out = None;
        for _ in 0..60 {
            // SAFETY: `pi.h_process` is a valid handle until closed below.
            let ended = unsafe { WaitForSingleObject(pi.h_process, 50) == WAIT_OBJECT_0 };
            match server().call(request.clone()) {
                Ok(r) => {
                    out = Some(r);
                    break;
                }
                Err(err) => {
                    if ended || err == ERROR_TIMEOUT {
                        break;
                    }
                }
            }
        }
        // SAFETY: `pi.h_process` is closed exactly once after the wait loop finishes.
        unsafe { CloseHandle(pi.h_process) };
        if out.is_some() {
            self.warned.set(false);
        }
        out
    }

    pub(super) unsafe fn unavailable(
        &self,
        context: *mut ITfContext,
        k: &Key,
        w_param: WPARAM,
        l_param: LPARAM,
    ) -> bool {
        let ch = if k.release || (k.mods & (modifier::CTRL | modifier::ALT)) != 0 {
            None
        } else {
            Self::typed_char(w_param, l_param)
        };
        let typed = ch.is_some()
            || (!k.release && k.sym < 0xff00 && (k.mods & (modifier::CTRL | modifier::ALT)) == 0);
        let icon = not_ready_icon(self.lang.get(), Readiness::Unavailable);
        let settling = !self.composition.get().is_null() || self.reply_is_composing();
        if settling {
            self.settling.set(true);
            let mut r = self.reply.borrow_mut();
            let mut extra = String::new();
            for seg in &r.preedit.segments {
                extra.push_str(&seg.text);
            }
            if let Some(c) = ch {
                extra.push_str(&String::from_utf16_lossy(&[c]));
            }
            r.commit.push_str(&extra);
            r.preedit = Preedit::default();
            r.page = Default::default();
            r.aux.clear();
        }
        if !settling && self.reply.borrow().icon == icon && (!typed || self.warned.get()) {
            return false;
        }
        {
            let mut r = self.reply.borrow_mut();
            r.lang = self.lang.get();
            r.icon = icon;
            if typed && !self.warned.replace(true) {
                let ui = primary_lang_id(GetUserDefaultUILanguage());
                let ui_lang = if ui == LANG_CHINESE {
                    Lang::Chinese
                } else if ui == LANG_JAPANESE {
                    Lang::Japanese
                } else {
                    Lang::English
                };
                r.notice = not_ready_notice(self.lang.get(), Readiness::Unavailable, ui_lang);
            }
        }
        let held = settling && !k.release && ch.is_none() && !(0xffe1..=0xffee).contains(&k.sym);
        if held {
            self.hold(w_param, l_param, false);
        }
        if settling {
            self.settle_own.set(false);
        }
        self.apply(context);
        settling && !k.release && (ch.is_some() || held)
    }

    // --- Timers: Readiness & Async Candidate Refresh ---

    pub(super) unsafe fn watch_readiness(&self) {
        if self.poll.get() != 0 || !not_ready(&self.reply.borrow().icon) {
            return;
        }
        let self_ptr = self as *const Self;
        let prev = WATCHING.with(|w| w.get());
        if !prev.is_null() && prev != self_ptr {
            (*prev).stop_watching();
        }
        WATCHING.with(|w| w.set(self_ptr));
        let id = SetTimer(ptr::null_mut(), 0, 1000, Some(readiness_timer_proc));
        self.poll.set(id);
    }

    unsafe fn poll_readiness(&self) {
        let mut q = Request::new(Op::Ready);
        q.lang = self.lang.get();
        let Ok(r) = server().call(q) else {
            return;
        };
        if !self.is_activated() {
            self.stop_watching();
            return;
        }
        self.warned.set(false);
        let ready_now = !not_ready(&r.icon);
        self.reply.borrow_mut().icon = r.icon;
        self.update_button();
        if ready_now || !self.is_activated() {
            self.stop_watching();
        }
    }

    pub(super) unsafe fn stop_watching(&self) {
        let id = self.poll.replace(0);
        if id != 0 {
            KillTimer(ptr::null_mut(), id);
        }
        let self_ptr = self as *const Self;
        WATCHING.with(|w| {
            if w.get() == self_ptr {
                w.set(ptr::null());
            }
        });
    }

    pub(super) unsafe fn watch_updates(&self) {
        if !self.reply.borrow().updating {
            self.stop_refreshing();
            return;
        }
        self.refresh_until.set(GetTickCount64() + 2000);
        if self.refresh_timer.get() != 0 {
            return;
        }
        let self_ptr = self as *const Self;
        let prev = REFRESHING.with(|r| r.get());
        if !prev.is_null() && prev != self_ptr {
            (*prev).stop_refreshing();
        }
        REFRESHING.with(|r| r.set(self_ptr));
        let id = SetTimer(ptr::null_mut(), 0, 16, Some(refresh_timer_proc));
        self.refresh_timer.set(id);
    }

    unsafe fn refresh(&self) {
        let until = self.refresh_until.get();
        let ctx = self.context.get();
        if self.settling.get() || ctx.is_null() {
            self.stop_refreshing();
            return;
        }
        if GetTickCount64() >= until {
            self.show_waited();
            self.stop_refreshing();
            return;
        }
        if !self.reply.borrow().commit.is_empty() {
            return;
        }
        let mut q = Request::new(Op::Refresh);
        q.lang = self.lang.get();
        let Ok(r) = server().call(q) else {
            self.show_waited();
            self.stop_refreshing();
            return;
        };
        if r.pending {
            if self.list_waiting.get()
                && GetTickCount64().saturating_sub(self.list_wait_since.get())
                    >= LIST_WAIT.as_millis() as u64
            {
                self.show_waited();
            }
            return;
        }
        if !r.refreshed {
            self.stop_refreshing();
            return;
        }
        let list_only = !self.composition.get().is_null()
            && self.window.borrow().is_some()
            && r.commit.is_empty()
            && r.delete_before == 0
            && r.notice.is_empty()
            && same_preedit(&r.preedit, &self.reply.borrow().preedit);
        *self.reply.borrow_mut() = r;
        if list_only {
            if !self.window_waits(false) {
                if let Some(win) = self.window_rc() {
                    let was_inline = self.inline_preedit();
                    let rep = self.reply_clone();
                    let caret = self.caret.get();
                    win.show(&rep, !was_inline, &caret);
                    if !self.is_activated() {
                        self.stop_refreshing();
                        return;
                    }
                    if !was_inline && self.inline_preedit() {
                        self.refresh_inline_preedit();
                    }
                }
            }
            if !self.is_activated() {
                self.stop_refreshing();
                return;
            }
            self.update_button();
            if self.is_activated() {
                self.watch_readiness();
                self.watch_updates();
            }
        } else {
            self.apply(ctx);
        }
        if self.is_activated() {
            self.refresh_until.set(until);
        }
    }

    pub(crate) fn window_waits(&self, commits: bool) -> bool {
        // SAFETY: `GetTickCount64` is a stateless Win32 monotonic clock query.
        let now = unsafe { GetTickCount64() };
        let wait_eligible = {
            let r = self.reply.borrow();
            r.list_coming && !commits && r.notice.is_empty()
        };
        if wait_eligible {
            if !self.list_waiting.get() {
                self.list_waiting.set(true);
                self.list_wait_since.set(now);
            }
            if now.saturating_sub(self.list_wait_since.get()) < LIST_WAIT.as_millis() as u64 {
                return true;
            }
        }
        self.list_waiting.set(false);
        false
    }

    pub(super) unsafe fn show_waited(&self) {
        if !self.list_waiting.replace(false) {
            return;
        }
        if let Some(win) = self.window_rc() {
            let was_inline = self.inline_preedit();
            let rep = self.reply_clone();
            let caret = self.caret.get();
            win.show(&rep, !was_inline, &caret);
            if !was_inline && self.inline_preedit() {
                self.refresh_inline_preedit();
            }
        }
    }

    pub(super) unsafe fn stop_refreshing(&self) {
        let id = self.refresh_timer.replace(0);
        if id != 0 {
            KillTimer(ptr::null_mut(), id);
        }
        let self_ptr = self as *const Self;
        REFRESHING.with(|r| {
            if r.get() == self_ptr {
                r.set(ptr::null());
            }
        });
    }
}
