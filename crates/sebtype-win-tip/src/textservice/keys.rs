//! Virtual-key translation, Shift tap mouse-hook guard, `DrawQueue` holding, and key replay.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::ptr;

use sebtype_core::{
    is_modifier, modifier, not_ready_icon, types_text, ExpandedKeyKind, Key, Lang, Preedit,
    Readiness, LIST_WAIT,
};
use sebtype_win_server::protocol::{DrawQueue, Op, Request};

use super::{Held, InputField, ServiceRefGuard, Tested, TextService, K_MAX_SURROUNDING_UNITS};
use crate::com::{com_release, ITfContext, IUnknown};
use crate::dll::dll_instance;
use crate::ui_element::is_latin_icon;
use crate::win32::*;

/// Null-terminated UTF-16 encoding of `"SebType.Replay"` for allocation-free use in `DllMain`.
pub(crate) const K_REPLAY_WINDOW_CLASS_W: &[u16] = &[
    b'S' as u16,
    b'e' as u16,
    b'b' as u16,
    b'T' as u16,
    b'y' as u16,
    b'p' as u16,
    b'e' as u16,
    b'.' as u16,
    b'R' as u16,
    b'e' as u16,
    b'p' as u16,
    b'l' as u16,
    b'a' as u16,
    b'y' as u16,
    0,
];
const _: () = {
    let bytes = b"SebType.Replay";
    assert!(K_REPLAY_WINDOW_CLASS_W.len() == bytes.len() + 1);
    assert!(K_REPLAY_WINDOW_CLASS_W[bytes.len()] == 0);
    let mut i = 0;
    while i < bytes.len() {
        assert!(K_REPLAY_WINDOW_CLASS_W[i] == bytes[i] as u16);
        i += 1;
    }
};

const K_REPLAY_NEXT: UINT = WM_APP;
const K_REPLAY_AFTER: UINT = WM_APP + 1;

thread_local! {
    static DRAW_TIMERS: RefCell<Vec<(usize, *const TextService)>> = const { RefCell::new(Vec::new()) };
    static SHIFT_MOUSE_HOOK: Cell<HHOOK> = const { Cell::new(ptr::null_mut()) };
    static SHIFT_MOUSE_OWNER: Cell<*const TextService> = const { Cell::new(ptr::null()) };
}

unsafe extern "system" fn shift_mouse_proc(code: i32, w_param: WPARAM, l_param: LPARAM) -> LRESULT {
    let hook = SHIFT_MOUSE_HOOK.with(|h| h.get());
    if code >= 0 {
        let owner = SHIFT_MOUSE_OWNER.with(|o| o.get());
        if !owner.is_null() {
            match w_param as UINT {
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
                | WM_NCLBUTTONDOWN | WM_NCRBUTTONDOWN | WM_NCMBUTTONDOWN | WM_NCXBUTTONDOWN
                | WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                    (*owner).cancel_pending_shift();
                }
                _ => {}
            }
        }
    }
    CallNextHookEx(hook, code, w_param, l_param)
}

unsafe extern "system" fn draw_timer_proc(_: HWND, _: UINT, id_event: usize, _: DWORD) {
    let svc = DRAW_TIMERS.with(|d| {
        let mut timers = d.borrow_mut();
        timers
            .iter()
            .position(|&(id, _)| id == id_event)
            .map(|idx| timers.swap_remove(idx).1)
    });
    let Some(svc) = svc else {
        return;
    };
    KillTimer(ptr::null_mut(), id_event);
    if let Some(guard) = ServiceRefGuard::try_acquire(svc) {
        let s = guard.get();
        if s.draw_timer.get() == id_event {
            s.draw_timer.set(0);
        }
        if s.is_activated() {
            s.release_held();
        } else {
            s.stop_draw_timer();
        }
    }
}

fn special_vk(vk: u32, extended: bool, scan: u32) -> u32 {
    match vk {
        VK_BACK => 0xff08,
        VK_TAB => 0xff09,
        VK_RETURN => {
            if extended {
                0xff8d
            } else {
                0xff0d
            }
        }
        VK_ESCAPE => 0xff1b,
        VK_SPACE => 0x20,
        VK_DELETE => 0xffff,
        VK_HOME => 0xff50,
        VK_LEFT => 0xff51,
        VK_UP => 0xff52,
        VK_RIGHT => 0xff53,
        VK_DOWN => 0xff54,
        VK_PRIOR => 0xff55,
        VK_NEXT => 0xff56,
        VK_END => 0xff57,
        VK_INSERT => 0xff63,
        VK_SHIFT => {
            // SAFETY: `MapVirtualKeyW` translates a scan code to a virtual key without pointer args.
            if unsafe { MapVirtualKeyW(scan, MAPVK_VSC_TO_VK_EX) } == VK_RSHIFT {
                0xffe2
            } else {
                0xffe1
            }
        }
        VK_LSHIFT => 0xffe1,
        VK_RSHIFT => 0xffe2,
        VK_CONTROL => {
            if extended {
                0xffe4
            } else {
                0xffe3
            }
        }
        VK_LCONTROL => 0xffe3,
        VK_RCONTROL => 0xffe4,
        VK_MENU => {
            if extended {
                0xffea
            } else {
                0xffe9
            }
        }
        VK_LMENU => 0xffe9,
        VK_RMENU => 0xffea,
        VK_CAPITAL => 0xffe5,
        VK_LWIN => 0xffeb,
        VK_RWIN => 0xffec,
        VK_MULTIPLY => 0xffaa,
        VK_ADD => 0xffab,
        VK_SUBTRACT => 0xffad,
        VK_DECIMAL => 0xffae,
        VK_DIVIDE => 0xffaf,
        v if (VK_NUMPAD0..=VK_NUMPAD9).contains(&v) => 0xffb0 + (v - VK_NUMPAD0),
        v if (VK_F1..=VK_F24).contains(&v) => 0xffbe + (v - VK_F1),
        _ => 0,
    }
}

fn own_mod(sym: u32) -> u32 {
    match sym {
        0xffe1 | 0xffe2 => modifier::SHIFT,
        0xffe3 | 0xffe4 => modifier::CTRL,
        0xffe9 | 0xffea => modifier::ALT,
        0xffeb | 0xffec => modifier::SUPER,
        _ => 0,
    }
}

fn any_mouse_or_win_held(state: &[u8; 256]) -> bool {
    const VKS: [usize; 7] = [
        VK_LBUTTON,
        VK_RBUTTON,
        VK_MBUTTON,
        VK_XBUTTON1,
        VK_XBUTTON2,
        VK_LWIN as usize,
        VK_RWIN as usize,
    ];
    for vk in VKS {
        // SAFETY: `GetAsyncKeyState` queries global physical key state with no pointer args.
        if (state[vk] & 0x80) != 0 || unsafe { GetAsyncKeyState(vk as i32) } < 0 {
            return true;
        }
    }
    false
}

impl TextService {
    pub fn cancel_pending_shift(&self) {
        self.shift_interrupted.set(true);
    }

    // --- Shift WH_MOUSE hook ---

    pub(super) unsafe fn arm_shift_hook(&self) {
        let self_ptr = self as *const Self;
        if SHIFT_MOUSE_OWNER.with(|o| o.get()) == self_ptr
            && !SHIFT_MOUSE_HOOK.with(|h| h.get()).is_null()
        {
            return;
        }
        let existing = SHIFT_MOUSE_HOOK.with(|h| h.replace(ptr::null_mut()));
        if !existing.is_null() {
            UnhookWindowsHookEx(existing);
            SHIFT_MOUSE_OWNER.with(|o| o.set(ptr::null()));
        }
        SHIFT_MOUSE_OWNER.with(|o| o.set(self_ptr));
        let hook = SetWindowsHookExW(
            WH_MOUSE,
            shift_mouse_proc,
            ptr::null_mut(),
            GetCurrentThreadId(),
        );
        SHIFT_MOUSE_HOOK.with(|h| h.set(hook));
        if hook.is_null() {
            SHIFT_MOUSE_OWNER.with(|o| o.set(ptr::null()));
        }
    }

    pub(super) unsafe fn disarm_shift_hook(&self) {
        let self_ptr = self as *const Self;
        if SHIFT_MOUSE_OWNER.with(|o| o.get()) != self_ptr {
            return;
        }
        let hook = SHIFT_MOUSE_HOOK.with(|h| h.replace(ptr::null_mut()));
        if !hook.is_null() {
            UnhookWindowsHookEx(hook);
        }
        SHIFT_MOUSE_OWNER.with(|o| o.set(ptr::null()));
    }

    // --- Key Translation ---

    unsafe fn translate_key(&self, w_param: WPARAM, l_param: LPARAM, release: bool) -> Option<Key> {
        let vk = w_param as u32;
        let scan = ((l_param >> 16) & 0xff) as u32;
        let extended = ((l_param >> 24) & 1) != 0;
        let repeat = !release && ((l_param >> 30) & 1) != 0;
        if vk == VK_PROCESSKEY || vk == VK_PACKET {
            return None;
        }
        if repeat && matches!(vk, VK_CAPITAL | VK_SHIFT | VK_LSHIFT | VK_RSHIFT) {
            return None;
        }
        let mut state = [0u8; 256];
        if GetKeyboardState(state.as_mut_ptr()) == 0 {
            return None;
        }
        let mut mods = 0u32;
        if (state[VK_SHIFT as usize] & 0x80) != 0 {
            mods |= modifier::SHIFT;
        }
        if (state[VK_CONTROL as usize] & 0x80) != 0 {
            mods |= modifier::CTRL;
        }
        if (state[VK_MENU as usize] & 0x80) != 0 {
            mods |= modifier::ALT;
        }
        if ((state[VK_LWIN as usize] | state[VK_RWIN as usize]) & 0x80) != 0 {
            self.disarm_shift_hook();
            self.shift_interrupted.set(true);
            return None;
        }
        if (state[VK_CAPITAL as usize] & 1) != 0 {
            mods |= modifier::LOCK;
        }
        if vk == VK_CAPITAL && !release && (mods & (modifier::CTRL | modifier::ALT)) == 0 {
            mods ^= modifier::LOCK;
        }

        let mut sym = special_vk(vk, extended, scan);
        if sym == 0 && (mods & modifier::ALT) != 0 && matches!(vk, VK_KANJI | 0xf3 | 0xf4) {
            sym = b'`' as u32;
        }
        if sym == 0 {
            state[VK_CONTROL as usize] = 0;
            state[VK_LCONTROL as usize] = 0;
            state[VK_RCONTROL as usize] = 0;
            state[VK_MENU as usize] = 0;
            state[VK_LMENU as usize] = 0;
            state[VK_RMENU as usize] = 0;
            let mut ch = [0u16; 4];
            if ToUnicodeEx(
                vk,
                scan,
                state.as_ptr(),
                ch.as_mut_ptr(),
                4,
                0x4,
                GetKeyboardLayout(0),
            ) != 1
            {
                if !release {
                    self.disarm_shift_hook();
                    self.shift_interrupted.set(true);
                }
                return None;
            }
            sym = if ch[0] < 0x100 {
                ch[0] as u32
            } else {
                0x0100_0000 | ch[0] as u32
            };
        }
        let own = own_mod(sym);
        if own != 0 {
            mods = if release { mods | own } else { mods & !own };
        }
        if sym == 0xffe1 || sym == 0xffe2 {
            if !release {
                self.shift_interrupted.set(false);
                self.shift_focus.set(GetFocus());
                if any_mouse_or_win_held(&state)
                    || (mods & (modifier::CTRL | modifier::ALT | modifier::SUPER)) != 0
                {
                    self.disarm_shift_hook();
                    mods |= modifier::NO_TAP;
                } else {
                    self.arm_shift_hook();
                }
            } else {
                self.disarm_shift_hook();
                let sf = self.shift_focus.get();
                let disqualified = any_mouse_or_win_held(&state)
                    || self.shift_interrupted.get()
                    || (!sf.is_null() && GetFocus() != sf);
                self.shift_interrupted.set(false);
                self.shift_focus.set(ptr::null_mut());
                if disqualified {
                    mods |= modifier::NO_TAP;
                }
            }
        } else if !release {
            self.disarm_shift_hook();
        }
        Some(Key::new(sym, mods, release))
    }

    pub(super) unsafe fn typed_char(w_param: WPARAM, l_param: LPARAM) -> Option<u16> {
        let mut state = [0u8; 256];
        let mut ch = [0u16; 4];
        if GetKeyboardState(state.as_mut_ptr()) == 0 {
            return None;
        }
        let n = ToUnicodeEx(
            w_param as u32,
            ((l_param >> 16) & 0xff) as u32,
            state.as_ptr(),
            ch.as_mut_ptr(),
            4,
            0x4,
            GetKeyboardLayout(0),
        );
        if n == 1 && ch[0] >= 0x20 && ch[0] != 0x7f {
            Some(ch[0])
        } else {
            None
        }
    }

    // --- DrawQueue & Held Key Replay ---

    pub(super) unsafe fn send_held(&self) -> bool {
        let keys = self.draw_queue.borrow_mut().drawn();
        self.stop_draw_timer();
        if keys.is_empty() {
            return false;
        }
        let (mut commit, mut deleting) = {
            let mut r = self.reply.borrow_mut();
            (
                std::mem::take(&mut r.commit),
                std::mem::replace(&mut r.delete_before, 0),
            )
        };
        let mut i = 0usize;
        let mut answered = true;
        while i < keys.len() {
            let q = &keys[i].0;
            if DrawQueue::<Held>::acts_on_list(&q.key)
                && self.list_waiting.get()
                && self.box_wait() == 0
            {
                self.show_waited();
            }
            answered = self.send(q);
            if !answered {
                break;
            }
            let taken = {
                let mut r = self.reply.borrow_mut();
                commit.push_str(&std::mem::take(&mut r.commit));
                if r.delete_before != 0 {
                    deleting = std::mem::replace(&mut r.delete_before, 0);
                }
                r.taken
            };
            if !taken && !q.key.release {
                break;
            }
            i += 1;
        }
        if i < keys.len() {
            if !answered {
                let mut r = self.reply.borrow_mut();
                for seg in &r.preedit.segments {
                    commit.push_str(&seg.text);
                }
                r.preedit = Preedit::default();
                r.page = Default::default();
                r.aux.clear();
                r.icon = not_ready_icon(self.lang.get(), Readiness::Unavailable);
            }
            for (j, (req, held)) in keys.iter().enumerate().skip(i) {
                if req.key.release {
                    continue;
                }
                let mut h = *held;
                h.own = !answered || j > i;
                let mut held_vec = self.held.borrow_mut();
                if held_vec.is_empty() {
                    self.held_for.set(GetFocus());
                }
                held_vec.push(h);
            }
            self.settling.set(true);
            self.settle_own.set(true);
        }
        {
            let mut r = self.reply.borrow_mut();
            r.commit = commit;
            r.delete_before = deleting;
        }
        true
    }

    unsafe fn release_held(&self) {
        let ctx = self.draw_context.get();
        if ctx.is_null() || !self.is_activated() {
            self.stop_draw_timer();
            return;
        }
        IUnknown::add_ref(ctx as *mut c_void);
        if self.send_held() && self.is_activated() {
            self.apply(ctx);
        }
        com_release(ctx);
    }

    pub(super) unsafe fn forget_held(&self) {
        self.draw_gen.set(self.draw_gen.get().wrapping_add(1));
        self.drop_held();
    }

    pub(super) unsafe fn drop_held(&self) {
        *self.draw_queue.borrow_mut() = DrawQueue::default();
        self.stop_draw_timer();
    }

    /// Kills `draw_timer`, removes any `DRAW_TIMERS` entry, and takes `draw_context` without releasing it yet.
    pub(super) unsafe fn detach_draw_timer(&self) -> *mut ITfContext {
        let id = self.draw_timer.replace(0);
        let self_ptr = self as *const Self;
        DRAW_TIMERS.with(|d| {
            d.borrow_mut()
                .retain(|&(tid, ptr)| (id == 0 || tid != id) && ptr != self_ptr);
        });
        if id != 0 {
            KillTimer(ptr::null_mut(), id);
        }
        self.draw_context.replace(ptr::null_mut())
    }

    unsafe fn stop_draw_timer(&self) {
        com_release(self.detach_draw_timer());
    }

    unsafe fn held_key(w_param: WPARAM, l_param: LPARAM) -> Held {
        let mut h = Held {
            w_param,
            l_param,
            state: [0u8; 256],
            own: false,
        };
        GetKeyboardState(h.state.as_mut_ptr());
        h
    }

    fn box_wait(&self) -> u32 {
        // SAFETY: `GetTickCount64` is a stateless Win32 monotonic clock query.
        let waited = unsafe { GetTickCount64() }.saturating_sub(self.list_wait_since.get());
        let wait = LIST_WAIT.as_millis() as u64;
        if self.list_waiting.get() && waited < wait {
            (wait - waited) as u32
        } else {
            0
        }
    }

    pub(super) unsafe fn hold(&self, w_param: WPARAM, l_param: LPARAM, own: bool) {
        let mut h = Self::held_key(w_param, l_param);
        h.own = own;
        let mut held_vec = self.held.borrow_mut();
        if held_vec.is_empty() {
            self.held_for.set(GetFocus());
        }
        held_vec.push(h);
    }

    pub(super) unsafe fn replay(&self) {
        if self.replay_window.get().is_null() {
            let wc = WndClassExW {
                cb_size: std::mem::size_of::<WndClassExW>() as UINT,
                lpfn_wnd_proc: Some(Self::replay_proc),
                h_instance: dll_instance(),
                lpsz_class_name: K_REPLAY_WINDOW_CLASS_W.as_ptr(),
                ..WndClassExW::default()
            };
            RegisterClassExW(&wc);
            let empty_w = [0u16; 1];
            let rw = CreateWindowExW(
                0,
                K_REPLAY_WINDOW_CLASS_W.as_ptr(),
                empty_w.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                ptr::null_mut(),
                dll_instance(),
                ptr::null_mut(),
            );
            if !rw.is_null() {
                SetWindowLongPtrW(rw, GWLP_USERDATA, self as *const Self as isize);
                self.replay_window.set(rw);
            }
        }
        let newly_held = std::mem::take(&mut *self.held.borrow_mut());
        if !newly_held.is_empty() {
            let mut rep = self.replayed.borrow_mut();
            rep.splice(0..0, newly_held);
        }
        let rw = self.replay_window.get();
        let has_replayed = !self.replayed.borrow().is_empty();
        if !rw.is_null() && has_replayed && !self.replaying.replace(true) {
            GetKeyboardState(self.real_state.borrow_mut().as_mut_ptr());
            PostMessageW(rw, K_REPLAY_NEXT, 0, 0);
        }
    }

    pub(super) unsafe fn end_replay(&self) {
        self.replay_own.set(false);
        if self.replaying.replace(false) {
            let rw = self.replay_window.get();
            if !rw.is_null() {
                KillTimer(rw, 1);
            }
            let mut st = self.real_state.borrow_mut();
            const MOD_VKS: [u32; 11] = [
                VK_SHIFT,
                VK_LSHIFT,
                VK_RSHIFT,
                VK_CONTROL,
                VK_LCONTROL,
                VK_RCONTROL,
                VK_MENU,
                VK_LMENU,
                VK_RMENU,
                VK_LWIN,
                VK_RWIN,
            ];
            for vk in MOD_VKS {
                let idx = vk as usize;
                st[idx] = (st[idx] & 1)
                    | if GetAsyncKeyState(vk as i32) < 0 {
                        0x80
                    } else {
                        0
                    };
            }
            SetKeyboardState(st.as_ptr());
        }
        self.replayed.borrow_mut().clear();
    }

    unsafe extern "system" fn replay_proc(
        hwnd: HWND,
        msg: UINT,
        w_param: WPARAM,
        l_param: LPARAM,
    ) -> LRESULT {
        let self_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const TextService;
        if self_ptr.is_null() || (msg != K_REPLAY_NEXT && msg != K_REPLAY_AFTER && msg != WM_TIMER)
        {
            return DefWindowProcW(hwnd, msg, w_param, l_param);
        }
        let Some(guard) = ServiceRefGuard::try_acquire(self_ptr) else {
            return 0;
        };
        let this = guard.get();
        if !this.is_activated() {
            this.end_replay();
            return 0;
        }
        if msg == WM_TIMER {
            this.end_replay();
        } else if msg == K_REPLAY_AFTER {
            PostMessageW(hwnd, K_REPLAY_NEXT, 0, 0);
        } else {
            let next_held = {
                let mut rep = this.replayed.borrow_mut();
                if rep.is_empty() || GetFocus() != this.held_for.get() {
                    None
                } else {
                    Some(rep.remove(0))
                }
            };
            let Some(h) = next_held else {
                this.end_replay();
                return 0;
            };
            SetTimer(hwnd, 1, 1000, None);
            SetKeyboardState(h.state.as_ptr());
            if h.own {
                let ctx = this.context.get();
                if ctx.is_null() {
                    PostMessageW(hwnd, K_REPLAY_NEXT, 0, 0);
                    return 0;
                }
                IUnknown::add_ref(ctx as *mut c_void);
                let generation = this.draw_gen.get();
                let mut eaten: BOOL = 0;
                this.replay_own.set(true);
                let down_lparam = (h.l_param as usize & !0xc000_0000usize) as LPARAM;
                this.key_event(ctx, h.w_param, down_lparam, false, false, &mut eaten);
                this.replay_own.set(false);
                let still = this.is_activated()
                    && this.draw_gen.get() == generation
                    && this.context.get() == ctx
                    && GetFocus() == this.held_for.get();
                if still && eaten != 0 {
                    let mut up: BOOL = 0;
                    this.replay_own.set(true);
                    let up_lparam = (h.l_param as usize | 0xc000_0000usize) as LPARAM;
                    this.key_event(ctx, h.w_param, up_lparam, true, false, &mut up);
                    this.replay_own.set(false);
                }
                com_release(ctx);
                if !still || !this.is_activated() {
                    this.end_replay();
                    return 0;
                }
                if eaten != 0 {
                    PostMessageW(hwnd, K_REPLAY_NEXT, 0, 0);
                    return 0;
                }
            }
            let sys = (h.state[VK_MENU as usize] & 0x80) != 0
                && (h.state[VK_CONTROL as usize] & 0x80) == 0;
            let down_l = (h.l_param as usize & !0xc000_0000usize) as LPARAM;
            let up_l = (h.l_param as usize | 0xc000_0000usize) as LPARAM;
            PostMessageW(
                this.held_for.get(),
                if sys { WM_SYSKEYDOWN } else { WM_KEYDOWN },
                h.w_param,
                down_l,
            );
            PostMessageW(
                this.held_for.get(),
                if sys { WM_SYSKEYUP } else { WM_KEYUP },
                h.w_param,
                up_l,
            );
            PostMessageW(hwnd, K_REPLAY_AFTER, 0, 0);
        }
        0
    }

    // --- Core Key Handling ---

    pub(super) unsafe fn key_event(
        &self,
        context: *mut ITfContext,
        w_param: WPARAM,
        l_param: LPARAM,
        release: bool,
        test: bool,
        eaten: *mut BOOL,
    ) {
        *eaten = 0;
        let tested = self.tested.get();
        if !test && tested.pending && tested.w_param == w_param && tested.release == release {
            self.tested.set(Tested::default());
            *eaten = if tested.eaten { 1 } else { 0 };
            return;
        }
        self.tested.set(Tested::default());
        if (self.replaying.get() && !self.replay_own.get()) || context.is_null() {
            return;
        }
        if self.bypassed(context) {
            self.drop_composition();
            return;
        }
        let f = self.query_field(context, None);
        if matches!(f, InputField::Password | InputField::Unknown) {
            if f == InputField::Password
                && (!self.composition.get().is_null() || self.reply_is_composing())
            {
                self.drop_composition();
            }
            return;
        }
        self.follow_layout();
        let Some(k) = self.translate_key(w_param, l_param, release) else {
            return;
        };
        let mut q = Request::new(Op::Key);
        q.lang = self.lang.get();
        q.learning = f == InputField::Text;
        q.key = k;

        if types_text(&q.key) {
            if let Some(win) = self.window_rc() {
                if win.noticing() {
                    win.hide();
                }
            }
        }
        if let Some(win) = self.window_rc() {
            if win.has_expanded_key() {
                if self.settling.get()
                    || self.list_waiting.get()
                    || !self.draw_queue.borrow().keys.is_empty()
                {
                    if !release && !is_modifier(q.key.sym) {
                        win.collapse(true);
                    }
                } else {
                    let res = win.handle_expanded_key(&q.key);
                    if res.kind != ExpandedKeyKind::PassThrough {
                        match res.kind {
                            ExpandedKeyKind::FetchPage => {
                                self.fetch_expanded(
                                    win.expanded_page_start(),
                                    win.expanded_fetch_count(),
                                );
                            }
                            ExpandedKeyKind::SelectGlobal => {
                                win.collapse(false);
                                self.select_at(res.global_index);
                            }
                            ExpandedKeyKind::Collapse => {
                                win.collapse(false);
                                self.collapse_expanded(res.global_index);
                            }
                            ExpandedKeyKind::Swallow
                            | ExpandedKeyKind::Redraw
                            | ExpandedKeyKind::PassThrough => {}
                        }
                        *eaten = 1;
                        if test {
                            self.tested.set(Tested {
                                w_param,
                                release,
                                eaten: true,
                                pending: true,
                            });
                        }
                        return;
                    }
                }
            }
        }

        if q.key.sym == 0xff08
            && (q.key.mods & modifier::CTRL) != 0
            && !release
            && self.lang.get() == Lang::Japanese
        {
            let comm_len = self.committed.borrow().len();
            if comm_len > 0 {
                let max_u = K_MAX_SURROUNDING_UNITS.max(comm_len as LONG);
                if let Some(before) = self.text_before(context, max_u, true) {
                    q.before = before;
                    q.has_before = true;
                }
            }
        } else if self.composition.get().is_null()
            && !release
            && !is_modifier(q.key.sym)
            && (q.key.mods & (modifier::CTRL | modifier::ALT | modifier::SUPER)) == 0
            && matches!(self.lang.get(), Lang::Chinese | Lang::Wubi | Lang::Japanese)
            && !is_latin_icon(&self.reply.borrow().icon)
            && !(matches!(self.lang.get(), Lang::Chinese | Lang::Wubi)
                && (q.key.mods & modifier::LOCK) != 0)
        {
            if let Some(before) = self.text_before(context, K_MAX_SURROUNDING_UNITS, false) {
                q.before = before;
                q.has_before = true;
            }
        }

        if self.settling.get() {
            if release || (0xffe1..=0xffee).contains(&q.key.sym) {
                return;
            }
            self.hold(w_param, l_param, self.settle_own.get());
            if self.rejected.get() {
                self.apply(context);
            }
            *eaten = 1;
            if test {
                self.tested.set(Tested {
                    w_param,
                    release,
                    eaten: true,
                    pending: true,
                });
            }
            return;
        }

        let now = GetTickCount64() as u32;
        let held_by_draw =
            self.draw_queue
                .borrow_mut()
                .holds(q.clone(), Self::held_key(w_param, l_param), now);
        if held_by_draw {
            if self.draw_timer.get() == 0 {
                IUnknown::add_ref(context as *mut c_void);
                let old_ctx = self.draw_context.replace(context);
                let since = self.draw_queue.borrow().since;
                let wait = DrawQueue::<Held>::WAIT_MS
                    .saturating_sub(now.wrapping_sub(since))
                    .max(1);
                let id = SetTimer(ptr::null_mut(), 0, wait, Some(draw_timer_proc));
                if id != 0 {
                    let self_ptr = self as *const Self;
                    self.draw_timer.set(id);
                    DRAW_TIMERS.with(|d| {
                        let mut timers = d.borrow_mut();
                        timers.retain(|&(_, p)| p != self_ptr);
                        timers.push((id, self_ptr));
                    });
                    com_release(old_ctx);
                } else {
                    self.stop_draw_timer();
                    com_release(old_ctx);
                    if !self.is_activated() {
                        self.drop_held();
                        return;
                    }
                    // Could not arm fallback timer: flush held keys immediately so
                    // already-eaten keys are never stranded in `draw_queue`.
                    if self.send_held() && self.is_activated() {
                        self.apply(context);
                    }
                }
            }
            *eaten = 1;
            if test {
                self.tested.set(Tested {
                    w_param,
                    release,
                    eaten: true,
                    pending: true,
                });
            }
            return;
        }
        if !self.draw_queue.borrow().keys.is_empty() && DrawQueue::<Held>::modifier_key(&q.key) {
            return;
        }

        let mut earlier = String::new();
        let mut earlier_delete = 0i32;
        if self.send_held() {
            if self.settling.get() {
                let held = !release && !DrawQueue::<Held>::modifier_key(&q.key);
                if held {
                    self.hold(w_param, l_param, true);
                }
                self.apply(context);
                *eaten = if held { 1 } else { 0 };
                if test {
                    self.tested.set(Tested {
                        w_param,
                        release,
                        eaten: held,
                        pending: true,
                    });
                }
                return;
            }
            let mut r = self.reply.borrow_mut();
            earlier = std::mem::take(&mut r.commit);
            earlier_delete = std::mem::replace(&mut r.delete_before, 0);
        }

        if DrawQueue::<Held>::acts_on_list(&q.key)
            && self.list_waiting.get()
            && self.box_wait() == 0
        {
            self.show_waited();
        }
        let answered = self.send(&q);
        {
            let mut r = self.reply.borrow_mut();
            if !earlier.is_empty() {
                r.commit.insert_str(0, &earlier);
            }
            if r.delete_before == 0 {
                r.delete_before = earlier_delete;
            }
        }
        if !answered {
            let took = self.unavailable(context, &q.key, w_param, l_param);
            *eaten = if took { 1 } else { 0 };
            if test {
                self.tested.set(Tested {
                    w_param,
                    release,
                    eaten: took,
                    pending: true,
                });
            }
            return;
        }
        let taken = self.reply.borrow().taken;
        *eaten = if taken { 1 } else { 0 };
        if test {
            self.tested.set(Tested {
                w_param,
                release,
                eaten: taken,
                pending: true,
            });
        }
        self.apply(context);
    }
}
