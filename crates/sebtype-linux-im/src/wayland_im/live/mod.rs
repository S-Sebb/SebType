//! Live Wayland connection, `sd-event` display loop, KWin window management, and popup integration.

mod display_source;
mod listeners;

use std::cell::RefCell;
use std::ffi::{c_char, c_void, CString};
use std::fmt::Write as _;
use std::ptr;
use std::rc::{Rc, Weak};

use sebtype_core::{is_chinese, modifier};

use crate::app::{PanelUpdate, SebTypeApp};
use crate::ffi::libc_sys;
use crate::ffi::systemd::{
    self, sd_event, sd_event_add_time, sd_event_now, sd_event_source, sd_event_source_set_enabled,
    sd_event_source_set_time, SD_EVENT_OFF, SD_EVENT_ONESHOT,
};
use crate::ffi::wayland::{
    self as wl, org_kde_plasma_window, org_kde_plasma_window_listener,
    org_kde_plasma_window_management, wp_fractional_scale_manager_v1, wp_viewporter,
    zwp_input_method_context_v1, zwp_input_method_v1, zwp_input_panel_v1,
};
use crate::ffi::xkb;
use crate::ui::popup_controller::{PopupBackend, PopupController};
use crate::ui::wayland_popup::WaylandPopup;
use crate::ui::x11_popup::CaretRect;
use crate::wayland_im::state::{WaylandContextSink, WaylandImSession};
use crate::wayland_im::wayland;

pub use display_source::WaylandDisplaySource;

pub(super) struct TrackedWindow {
    pub(super) owner: *const WaylandIm,
    pub(super) id: u64,
    pub(super) from_observer: bool,
    pub(super) proxy: *mut org_kde_plasma_window,
}

pub(super) struct TrackedOutput {
    pub(super) owner: *const WaylandIm,
    pub(super) global_name: u32,
    pub(super) proxy: *mut wl::wl_output,
    pub(super) mode_width: i32,
    pub(super) mode_height: i32,
    pub(super) transform: i32,
    pub(super) scale: i32,
}

pub(super) struct WaylandImState {
    pub(super) display: *mut wl::wl_display,
    pub(super) registry: *mut wl::wl_registry,
    pub(super) observer_display: *mut wl::wl_display,
    pub(super) observer_registry: *mut wl::wl_registry,
    pub(super) compositor: *mut wl::wl_compositor,
    pub(super) compositor_name: Option<u32>,
    pub(super) shm: *mut wl::wl_shm,
    pub(super) shm_name: Option<u32>,
    pub(super) seat: *mut wl::wl_seat,
    pub(super) seat_name: Option<u32>,
    pub(super) seat_has_pointer: bool,
    pub(super) input_method: *mut zwp_input_method_v1,
    pub(super) input_method_name: Option<u32>,
    pub(super) input_panel: *mut zwp_input_panel_v1,
    pub(super) input_panel_name: Option<u32>,
    pub(super) viewporter: *mut wp_viewporter,
    pub(super) viewporter_name: Option<u32>,
    pub(super) fractional_scale_mgr: *mut wp_fractional_scale_manager_v1,
    pub(super) fractional_scale_mgr_name: Option<u32>,
    pub(super) primary_pwm: *mut org_kde_plasma_window_management,
    pub(super) primary_pwm_name: Option<u32>,
    pub(super) observer_pwm: *mut org_kde_plasma_window_management,
    pub(super) ctx: *mut zwp_input_method_context_v1,
    pub(super) grab: *mut wl::wl_keyboard,
    pub(super) grab_version: u32,

    pub(super) xkb_ctx: *mut xkb::xkb_context,
    pub(super) xkb_keymap: *mut xkb::xkb_keymap,
    pub(super) xkb_state: *mut xkb::xkb_state,
    pub(super) shift_idx: xkb::xkb_mod_index_t,
    pub(super) lock_idx: xkb::xkb_mod_index_t,
    pub(super) ctrl_idx: xkb::xkb_mod_index_t,
    pub(super) alt_idx: xkb::xkb_mod_index_t,
    pub(super) super_idx: xkb::xkb_mod_index_t,

    pub(super) repeat_timer: *mut sd_event_source,
    pub(super) next_window_id: u64,
    pub(super) focus_tracker: wayland::WindowFocusTracker,
    // Stable heap addresses required for Wayland proxy listener userdata pointers.
    #[allow(clippy::vec_box)]
    pub(super) windows: Vec<Box<TrackedWindow>>,
    #[allow(clippy::vec_box)]
    pub(super) outputs: Vec<Box<TrackedOutput>>,
    pub(super) popup: Option<Rc<WaylandPopup>>,
}

pub struct WaylandIm {
    pub(super) app: Rc<SebTypeApp>,
    pub(super) event: *mut sd_event,
    pub(super) popup_controller: Option<Rc<PopupController>>,
    pub(super) session: Rc<WaylandImSession>,
    pub(super) primary_loop: WaylandDisplaySource,
    pub(super) observer_loop: WaylandDisplaySource,
    pub(super) state: RefCell<WaylandImState>,
}

impl WaylandIm {
    pub fn new(
        app: Rc<SebTypeApp>,
        event: *mut sd_event,
        popup_controller: Option<Rc<PopupController>>,
    ) -> Rc<Self> {
        let session = WaylandImSession::new(Rc::clone(&app), Weak::<Self>::new(), None);
        let me = Rc::new(Self {
            app,
            event,
            popup_controller,
            session,
            primary_loop: WaylandDisplaySource::new(),
            observer_loop: WaylandDisplaySource::new(),
            state: RefCell::new(WaylandImState {
                display: ptr::null_mut(),
                registry: ptr::null_mut(),
                observer_display: ptr::null_mut(),
                observer_registry: ptr::null_mut(),
                compositor: ptr::null_mut(),
                compositor_name: None,
                shm: ptr::null_mut(),
                shm_name: None,
                seat: ptr::null_mut(),
                seat_name: None,
                seat_has_pointer: false,
                input_method: ptr::null_mut(),
                input_method_name: None,
                input_panel: ptr::null_mut(),
                input_panel_name: None,
                viewporter: ptr::null_mut(),
                viewporter_name: None,
                fractional_scale_mgr: ptr::null_mut(),
                fractional_scale_mgr_name: None,
                primary_pwm: ptr::null_mut(),
                primary_pwm_name: None,
                observer_pwm: ptr::null_mut(),
                ctx: ptr::null_mut(),
                grab: ptr::null_mut(),
                grab_version: 1,
                xkb_ctx: ptr::null_mut(),
                xkb_keymap: ptr::null_mut(),
                xkb_state: ptr::null_mut(),
                shift_idx: xkb::XKB_MOD_INVALID,
                lock_idx: xkb::XKB_MOD_INVALID,
                ctrl_idx: xkb::XKB_MOD_INVALID,
                alt_idx: xkb::XKB_MOD_INVALID,
                super_idx: xkb::XKB_MOD_INVALID,
                repeat_timer: ptr::null_mut(),
                next_window_id: 1,
                focus_tracker: wayland::WindowFocusTracker::new(),
                windows: Vec::new(),
                outputs: Vec::new(),
                popup: None,
            }),
        });
        let weak_sink: Weak<dyn WaylandContextSink> =
            Rc::downgrade(&me) as Weak<dyn WaylandContextSink>;
        me.session.set_sink(weak_sink);
        me
    }

    pub fn connected(&self) -> bool {
        !self.state.borrow().display.is_null()
    }

    pub fn has_input_method(&self) -> bool {
        !self.state.borrow().input_method.is_null()
    }

    pub fn has_window_management(&self) -> bool {
        let st = self.state.borrow();
        !st.primary_pwm.is_null() || !st.observer_pwm.is_null()
    }

    pub fn start(self: &Rc<Self>) -> bool {
        if self.event.is_null() || self.app.options().headless {
            return false;
        }
        let had_wl_socket = std::env::var("WAYLAND_SOCKET")
            .map(|v| !v.is_empty())
            .unwrap_or(false);
        let had_wl_display = std::env::var("WAYLAND_DISPLAY")
            .map(|v| !v.is_empty())
            .unwrap_or(false);
        if !had_wl_socket && !had_wl_display {
            return false;
        }

        // SAFETY: `xkb_context_new` returns a fresh owned `xkb_context*` or null on failure.
        let xkb_ctx = unsafe { xkb::xkb_context_new(xkb::XKB_CONTEXT_NO_FLAGS) };
        if xkb_ctx.is_null() {
            eprintln!("sebtype-im: xkb_context_new failed");
            return false;
        }
        self.state.borrow_mut().xkb_ctx = xkb_ctx;

        // SAFETY: Passing null connects to the default Wayland display from environment.
        let display = unsafe { wl::wl_display_connect(ptr::null()) };
        if display.is_null() {
            eprintln!("sebtype-im: wl_display_connect failed; running without Wayland IM");
            self.cleanup_xkb();
            return false;
        }
        // SAFETY: `display` is a valid connected `wl_display*`.
        let registry = unsafe { wl::wl_display_get_registry(display) };
        {
            let mut st = self.state.borrow_mut();
            st.display = display;
            st.registry = registry;
        }

        static PRIMARY_REG_LISTENER: wl::wl_registry_listener = wl::wl_registry_listener {
            global: WaylandIm::on_primary_global,
            global_remove: WaylandIm::on_primary_global_remove,
        };
        // SAFETY: `registry` is valid, `PRIMARY_REG_LISTENER` is `'static`, and `stop()` destroys
        // `registry` before `self` is dropped.
        unsafe {
            wl::wl_proxy_add_listener(
                registry as *mut wl::wl_proxy,
                (&PRIMARY_REG_LISTENER as *const wl::wl_registry_listener) as *const *const c_void,
                Rc::as_ptr(self) as *mut c_void,
            );
            wl::wl_display_roundtrip(display);
        }

        let weak_disc = Rc::downgrade(self);
        if !self.primary_loop.attach(
            self.event,
            display,
            Rc::new(move || {
                if let Some(s) = weak_disc.upgrade() {
                    s.handle_primary_disconnect();
                }
            }),
        ) {
            self.stop();
            return false;
        }

        if self.state.borrow().primary_pwm.is_null() && had_wl_socket && had_wl_display {
            self.start_observer_display();
        }

        self.maybe_create_popup();

        let weak_dbg = Rc::downgrade(self);
        self.app
            .add_debug_info_contributor(Rc::new(move |out: &mut String| {
                if let Some(s) = weak_dbg.upgrade() {
                    let _ = writeln!(
                        out,
                        "wayland_connected={}",
                        if s.connected() { "true" } else { "false" }
                    );
                    let _ = writeln!(
                        out,
                        "wayland_input_method={}",
                        if s.has_input_method() {
                            "true"
                        } else {
                            "false"
                        }
                    );
                    let _ = writeln!(
                        out,
                        "wayland_window_mgmt={}",
                        if s.has_window_management() {
                            "true"
                        } else {
                            "false"
                        }
                    );
                    let _ = writeln!(
                        out,
                        "wayland_active={}",
                        if s.session.is_active() {
                            "true"
                        } else {
                            "false"
                        }
                    );
                    let _ = writeln!(out, "wayland_app_id={}", s.session.active_app_id());
                }
            }));

        true
    }

    pub fn stop(&self) {
        self.cleanup_context(false);

        let had_popup = self.state.borrow_mut().popup.take().is_some();
        if had_popup {
            if let Some(pc) = &self.popup_controller {
                pc.set_wayland_popup(None);
            }
        }

        // SAFETY: `repeat_timer` is an owned `sd_event_source*` or null.
        unsafe {
            systemd::unref_event_source(&mut self.state.borrow_mut().repeat_timer);
        }

        self.stop_observer_display();

        {
            let mut st = self.state.borrow_mut();
            for w in st.windows.drain(..) {
                if !w.proxy.is_null() {
                    // SAFETY: `w.proxy` is an owned `org_kde_plasma_window*`.
                    unsafe { wl::org_kde_plasma_window_destroy(w.proxy) };
                }
            }
            for o in st.outputs.drain(..) {
                if !o.proxy.is_null() {
                    // SAFETY: `o.proxy` is an owned `wl_output*` released according to its version.
                    unsafe {
                        if wl::wl_proxy_get_version(o.proxy as *mut wl::wl_proxy)
                            >= wl::WL_OUTPUT_RELEASE_SINCE_VERSION
                        {
                            wl::wl_output_release(o.proxy);
                        } else {
                            wl::wl_proxy_destroy(o.proxy as *mut wl::wl_proxy);
                        }
                    }
                }
            }
        }

        self.primary_loop.detach();

        {
            let mut st = self.state.borrow_mut();
            // SAFETY: Each non-null Wayland proxy/display pointer is owned by `self` and destroyed
            // once in reverse dependency order before disconnecting `st.display`.
            unsafe {
                if !st.primary_pwm.is_null() {
                    wl::wl_proxy_destroy(st.primary_pwm as *mut wl::wl_proxy);
                    st.primary_pwm = ptr::null_mut();
                }
                st.primary_pwm_name = None;
                if !st.fractional_scale_mgr.is_null() {
                    wl::wp_fractional_scale_manager_v1_destroy(st.fractional_scale_mgr);
                    st.fractional_scale_mgr = ptr::null_mut();
                }
                st.fractional_scale_mgr_name = None;
                if !st.viewporter.is_null() {
                    wl::wp_viewporter_destroy(st.viewporter);
                    st.viewporter = ptr::null_mut();
                }
                st.viewporter_name = None;
                if !st.input_panel.is_null() {
                    wl::wl_proxy_destroy(st.input_panel as *mut wl::wl_proxy);
                    st.input_panel = ptr::null_mut();
                }
                st.input_panel_name = None;
                if !st.input_method.is_null() {
                    wl::wl_proxy_destroy(st.input_method as *mut wl::wl_proxy);
                    st.input_method = ptr::null_mut();
                }
                st.input_method_name = None;
                if !st.seat.is_null() {
                    wl::wl_proxy_destroy(st.seat as *mut wl::wl_proxy);
                    st.seat = ptr::null_mut();
                }
                st.seat_name = None;
                st.seat_has_pointer = false;
                if !st.shm.is_null() {
                    wl::wl_proxy_destroy(st.shm as *mut wl::wl_proxy);
                    st.shm = ptr::null_mut();
                }
                st.shm_name = None;
                if !st.compositor.is_null() {
                    wl::wl_proxy_destroy(st.compositor as *mut wl::wl_proxy);
                    st.compositor = ptr::null_mut();
                }
                st.compositor_name = None;
                if !st.registry.is_null() {
                    wl::wl_proxy_destroy(st.registry as *mut wl::wl_proxy);
                    st.registry = ptr::null_mut();
                }
                if !st.display.is_null() {
                    wl::wl_display_disconnect(st.display);
                    st.display = ptr::null_mut();
                }
            }
        }
        self.cleanup_xkb();
    }

    fn cleanup_xkb(&self) {
        let mut st = self.state.borrow_mut();
        // SAFETY: Each non-null libxkbcommon pointer is owned by `self` and unreffed once.
        unsafe {
            if !st.xkb_state.is_null() {
                xkb::xkb_state_unref(st.xkb_state);
                st.xkb_state = ptr::null_mut();
            }
            if !st.xkb_keymap.is_null() {
                xkb::xkb_keymap_unref(st.xkb_keymap);
                st.xkb_keymap = ptr::null_mut();
            }
            if !st.xkb_ctx.is_null() {
                xkb::xkb_context_unref(st.xkb_ctx);
                st.xkb_ctx = ptr::null_mut();
            }
        }
    }

    pub(super) fn cleanup_context(&self, allow_commit: bool) {
        if !allow_commit {
            let (grab, ctx) = {
                let mut st = self.state.borrow_mut();
                let g = st.grab;
                let c = st.ctx;
                st.grab = ptr::null_mut();
                st.ctx = ptr::null_mut();
                (g, c)
            };
            // SAFETY: `grab` and `ctx` are owned Wayland proxies taken out of `self.state`.
            unsafe {
                if !grab.is_null() {
                    wl::wl_proxy_destroy(grab as *mut wl::wl_proxy);
                }
                if !ctx.is_null() {
                    wl::zwp_input_method_context_v1_destroy(ctx);
                }
            }
            self.session.on_deactivate();
            return;
        }
        self.session.on_deactivate();
        let (display, grab, ctx) = {
            let mut st = self.state.borrow_mut();
            let d = st.display;
            let g = st.grab;
            let c = st.ctx;
            st.grab = ptr::null_mut();
            st.ctx = ptr::null_mut();
            (d, g, c)
        };
        // SAFETY: `display` is live if non-null; `grab` and `ctx` are owned Wayland proxies.
        unsafe {
            if !display.is_null() && wl::wl_display_get_error(display) == 0 {
                wl::wl_display_flush(display);
            }
            if !grab.is_null() {
                wl::wl_proxy_destroy(grab as *mut wl::wl_proxy);
            }
            if !ctx.is_null() {
                wl::zwp_input_method_context_v1_destroy(ctx);
            }
        }
    }

    fn handle_primary_disconnect(&self) {
        self.primary_loop.detach();
        self.cleanup_context(false);
        let had_popup = self.state.borrow_mut().popup.take().is_some();
        if had_popup {
            if let Some(pc) = &self.popup_controller {
                pc.set_wayland_popup(None);
            }
        }
        if self.app.options().kwin_managed {
            self.app.request_quit();
        }
    }

    fn start_observer_display(self: &Rc<Self>) {
        let Ok(wl_display) = std::env::var("WAYLAND_DISPLAY") else {
            return;
        };
        if wl_display.is_empty() {
            return;
        }
        let Ok(c_name) = CString::new(wl_display) else {
            return;
        };
        // SAFETY: `c_name` is a valid NUL-terminated Wayland socket name.
        let obs_dpy = unsafe { wl::wl_display_connect(c_name.as_ptr()) };
        if obs_dpy.is_null() {
            return;
        }
        // SAFETY: `obs_dpy` is a valid connected `wl_display*`.
        let obs_reg = unsafe { wl::wl_display_get_registry(obs_dpy) };
        {
            let mut st = self.state.borrow_mut();
            st.observer_display = obs_dpy;
            st.observer_registry = obs_reg;
        }
        static OBS_REG_LISTENER: wl::wl_registry_listener = wl::wl_registry_listener {
            global: WaylandIm::on_observer_global,
            global_remove: WaylandIm::on_observer_global_remove,
        };
        // SAFETY: `obs_reg` is valid, `OBS_REG_LISTENER` is `'static`, and `stop_observer_display`
        // destroys it before `self` drops.
        unsafe {
            wl::wl_proxy_add_listener(
                obs_reg as *mut wl::wl_proxy,
                (&OBS_REG_LISTENER as *const wl::wl_registry_listener) as *const *const c_void,
                Rc::as_ptr(self) as *mut c_void,
            );
            wl::wl_display_roundtrip(obs_dpy);
        }
        if self.state.borrow().observer_pwm.is_null() {
            self.stop_observer_display();
            return;
        }
        let weak_obs = Rc::downgrade(self);
        if !self.observer_loop.attach(
            self.event,
            obs_dpy,
            Rc::new(move || {
                if let Some(s) = weak_obs.upgrade() {
                    s.stop_observer_display();
                }
            }),
        ) {
            self.stop_observer_display();
        }
    }

    fn stop_observer_display(&self) {
        self.observer_loop.detach();
        {
            let mut st = self.state.borrow_mut();
            for w in &mut st.windows {
                if w.from_observer && !w.proxy.is_null() {
                    // SAFETY: `w.proxy` is an owned `org_kde_plasma_window*`.
                    unsafe { wl::org_kde_plasma_window_destroy(w.proxy) };
                    w.proxy = ptr::null_mut();
                }
            }
            st.windows.retain(|w| !w.from_observer);
            st.focus_tracker.remove_observer_windows();
        }
        self.sync_session_active_app();
        let mut st = self.state.borrow_mut();
        // SAFETY: Observer proxies and display are owned by `self` and destroyed in order.
        unsafe {
            if !st.observer_pwm.is_null() {
                wl::wl_proxy_destroy(st.observer_pwm as *mut wl::wl_proxy);
                st.observer_pwm = ptr::null_mut();
            }
            if !st.observer_registry.is_null() {
                wl::wl_proxy_destroy(st.observer_registry as *mut wl::wl_proxy);
                st.observer_registry = ptr::null_mut();
            }
            if !st.observer_display.is_null() {
                wl::wl_display_disconnect(st.observer_display);
                st.observer_display = ptr::null_mut();
            }
        }
    }

    pub(super) fn sync_observer_display(&self) -> bool {
        if self.state.borrow().observer_display.is_null() || !self.observer_loop.attached() {
            return false;
        }
        self.observer_loop.sync(15)
    }

    pub(super) fn maybe_create_popup(&self) {
        let (popup, seat, seat_has_pointer) = {
            let mut st = self.state.borrow_mut();
            if st.popup.is_some()
                || st.display.is_null()
                || st.compositor.is_null()
                || st.shm.is_null()
                || st.input_panel.is_null()
            {
                return;
            }
            let p = WaylandPopup::new(
                st.display,
                st.compositor,
                st.shm,
                st.input_panel,
                st.viewporter,
                st.fractional_scale_mgr,
            );
            for o in &st.outputs {
                let lw = wayland::output_logical_width(
                    o.mode_width,
                    o.mode_height,
                    o.transform,
                    o.scale,
                );
                if lw > 0.0 {
                    p.set_output_logical_width(o.proxy, lw);
                }
            }
            st.popup = Some(Rc::clone(&p));
            (p, st.seat, st.seat_has_pointer)
        };
        if seat_has_pointer && !seat.is_null() {
            popup.set_seat_pointer_capable(seat, true);
        }
        if let Some(pc) = &self.popup_controller {
            pc.set_wayland_popup(Some(popup));
        }
    }

    pub(super) fn sync_session_active_app(&self) {
        let active_opt = {
            let st = self.state.borrow();
            if st.focus_tracker.has_active_window() {
                Some(st.focus_tracker.active_app_id().to_string())
            } else {
                None
            }
        };
        if let Some(app_id) = active_opt {
            self.session.set_active_app_id(&app_id);
        } else {
            self.session.clear_active_app_scope();
        }
    }

    pub(super) fn update_output_width(&self, out: &TrackedOutput) {
        let popup = self.state.borrow().popup.clone();
        if let Some(p) = popup {
            let lw = wayland::output_logical_width(
                out.mode_width,
                out.mode_height,
                out.transform,
                out.scale,
            );
            if lw > 0.0 {
                p.set_output_logical_width(out.proxy, lw);
            }
        }
    }

    pub(super) fn register_plasma_window(
        &self,
        win: *mut org_kde_plasma_window,
        from_observer: bool,
    ) {
        let raw_ptr = {
            let mut st = self.state.borrow_mut();
            let id = st.next_window_id;
            st.next_window_id += 1;
            st.focus_tracker.add_window(id, from_observer);
            let mut tw = Box::new(TrackedWindow {
                owner: self as *const Self,
                id,
                from_observer,
                proxy: win,
            });
            let ptr = (&mut *tw as *mut TrackedWindow) as *mut c_void;
            st.windows.push(tw);
            ptr
        };

        unsafe extern "C" fn noop_title(
            _: *mut c_void,
            _: *mut org_kde_plasma_window,
            _: *const c_char,
        ) {
        }
        unsafe extern "C" fn noop_vdesk(_: *mut c_void, _: *mut org_kde_plasma_window, _: i32) {}
        unsafe extern "C" fn noop_empty(_: *mut c_void, _: *mut org_kde_plasma_window) {}
        unsafe extern "C" fn noop_parent(
            _: *mut c_void,
            _: *mut org_kde_plasma_window,
            _: *mut org_kde_plasma_window,
        ) {
        }
        unsafe extern "C" fn noop_geom(
            _: *mut c_void,
            _: *mut org_kde_plasma_window,
            _: i32,
            _: i32,
            _: u32,
            _: u32,
        ) {
        }
        unsafe extern "C" fn noop_pid(_: *mut c_void, _: *mut org_kde_plasma_window, _: u32) {}
        unsafe extern "C" fn noop_app_menu(
            _: *mut c_void,
            _: *mut org_kde_plasma_window,
            _: *const c_char,
            _: *const c_char,
        ) {
        }

        static WIN_LISTENER: org_kde_plasma_window_listener = org_kde_plasma_window_listener {
            title_changed: noop_title,
            app_id_changed: WaylandIm::on_win_app_id_changed,
            state_changed: WaylandIm::on_win_state_changed,
            virtual_desktop_changed: noop_vdesk,
            themed_icon_name_changed: noop_title,
            unmapped: WaylandIm::on_win_unmapped,
            initial_state: noop_empty,
            parent_window: noop_parent,
            geometry: noop_geom,
            icon_changed: noop_empty,
            pid_changed: noop_pid,
            virtual_desktop_entered: noop_title,
            virtual_desktop_left: noop_title,
            application_menu: noop_app_menu,
            activity_entered: noop_title,
            activity_left: noop_title,
            resource_name_changed: WaylandIm::on_win_resource_name_changed,
            client_geometry: noop_geom,
            mapped: noop_empty,
        };
        // SAFETY: `win` is valid, `WIN_LISTENER` is `'static`, and `raw_ptr` points to a heap-boxed
        // `TrackedWindow` whose proxy is destroyed before the box is removed.
        unsafe {
            wl::wl_proxy_add_listener(
                win as *mut wl::wl_proxy,
                (&WIN_LISTENER as *const org_kde_plasma_window_listener) as *const *const c_void,
                raw_ptr,
            );
        }
    }

    pub(super) fn remove_plasma_window(&self, tw_ptr: *const TrackedWindow) {
        let removed = {
            let mut st = self.state.borrow_mut();
            if let Some(pos) = st.windows.iter().position(|w| std::ptr::eq(&**w, tw_ptr)) {
                let w = st.windows.remove(pos);
                if !w.proxy.is_null() {
                    // SAFETY: `w.proxy` is owned by `w` and destroyed before `w` drops.
                    unsafe { wl::org_kde_plasma_window_destroy(w.proxy) };
                }
                st.focus_tracker.remove_window(w.id);
                true
            } else {
                false
            }
        };
        if removed {
            self.sync_session_active_app();
        }
    }

    pub(super) fn current_xkb_mods(&self) -> u32 {
        let st = self.state.borrow();
        if st.xkb_state.is_null() {
            return 0;
        }
        let active = |idx: xkb::xkb_mod_index_t, comp: u32| -> bool {
            // SAFETY: `st.xkb_state` is non-null and valid while `st` is borrowed.
            idx != xkb::XKB_MOD_INVALID
                && unsafe { xkb::xkb_state_mod_index_is_active(st.xkb_state, idx, comp) > 0 }
        };
        let mut mods = 0u32;
        if active(st.shift_idx, xkb::XKB_STATE_MODS_EFFECTIVE) {
            mods |= modifier::SHIFT;
        }
        if active(st.lock_idx, xkb::XKB_STATE_MODS_LOCKED) {
            mods |= modifier::LOCK;
        }
        if active(st.ctrl_idx, xkb::XKB_STATE_MODS_EFFECTIVE) {
            mods |= modifier::CTRL;
        }
        if active(st.alt_idx, xkb::XKB_STATE_MODS_EFFECTIVE) {
            mods |= modifier::ALT;
        }
        if active(st.super_idx, xkb::XKB_STATE_MODS_EFFECTIVE) {
            mods |= modifier::SUPER;
        }
        mods
    }
}

impl WaylandContextSink for WaylandIm {
    fn send_commit_string(&self, serial: u32, text: &str) {
        let ctx = self.state.borrow().ctx;
        if !ctx.is_null() {
            let c = CString::new(text).unwrap_or_default();
            // SAFETY: `ctx` is a live `zwp_input_method_context_v1*` and `c` is NUL-terminated.
            unsafe { wl::zwp_input_method_context_v1_commit_string(ctx, serial, c.as_ptr()) };
        }
    }

    fn send_preedit_styling(&self, index: u32, length: u32, style: u32) {
        let ctx = self.state.borrow().ctx;
        if !ctx.is_null() {
            // SAFETY: `ctx` is a live `zwp_input_method_context_v1*`.
            unsafe { wl::zwp_input_method_context_v1_preedit_styling(ctx, index, length, style) };
        }
    }

    fn send_preedit_cursor(&self, index: i32) {
        let ctx = self.state.borrow().ctx;
        if !ctx.is_null() {
            // SAFETY: `ctx` is a live `zwp_input_method_context_v1*`.
            unsafe { wl::zwp_input_method_context_v1_preedit_cursor(ctx, index) };
        }
    }

    fn send_preedit_string(&self, serial: u32, text: &str, commit_text: &str) {
        let ctx = self.state.borrow().ctx;
        if !ctx.is_null() {
            let ct = CString::new(text).unwrap_or_default();
            let cc = CString::new(commit_text).unwrap_or_default();
            // SAFETY: `ctx` is live and `ct`/`cc` are valid NUL-terminated C strings.
            unsafe {
                wl::zwp_input_method_context_v1_preedit_string(
                    ctx,
                    serial,
                    ct.as_ptr(),
                    cc.as_ptr(),
                );
            }
        }
    }

    fn send_delete_surrounding_text(&self, index: i32, length: u32) {
        let ctx = self.state.borrow().ctx;
        if !ctx.is_null() {
            // SAFETY: `ctx` is a live `zwp_input_method_context_v1*`.
            unsafe { wl::zwp_input_method_context_v1_delete_surrounding_text(ctx, index, length) };
        }
    }

    fn send_forward_key(&self, serial: u32, time: u32, key: u32, state: u32) {
        let ctx = self.state.borrow().ctx;
        if !ctx.is_null() {
            // SAFETY: `ctx` is a live `zwp_input_method_context_v1*`.
            unsafe { wl::zwp_input_method_context_v1_key(ctx, serial, time, key, state) };
        }
    }

    fn send_forward_modifiers(
        &self,
        serial: u32,
        mods_depressed: u32,
        mods_latched: u32,
        mods_locked: u32,
        group: u32,
    ) {
        let ctx = self.state.borrow().ctx;
        if !ctx.is_null() {
            // SAFETY: `ctx` is a live `zwp_input_method_context_v1*`.
            unsafe {
                wl::zwp_input_method_context_v1_modifiers(
                    ctx,
                    serial,
                    mods_depressed,
                    mods_latched,
                    mods_locked,
                    group,
                );
            }
        }
    }

    fn arm_repeat_timer(&self, delay_ms: u32) {
        if self.event.is_null() {
            return;
        }
        let mut now_us: u64 = 0;
        // SAFETY: `self.event` is a valid live `sd_event*`.
        unsafe {
            sd_event_now(self.event, libc_sys::CLOCK_MONOTONIC, &mut now_us);
        }
        let delay_us = (delay_ms as u64) * 1000;
        let mut st = self.state.borrow_mut();
        if st.repeat_timer.is_null() {
            let mut src = ptr::null_mut();
            // SAFETY: `self.event` is live and `stop()` unrefs `repeat_timer` before drop.
            unsafe {
                sd_event_add_time(
                    self.event,
                    &mut src,
                    libc_sys::CLOCK_MONOTONIC,
                    now_us + delay_us,
                    1000,
                    Some(Self::on_repeat_timeout),
                    (self as *const Self) as *mut c_void,
                );
            }
            st.repeat_timer = src;
        } else {
            // SAFETY: `st.repeat_timer` is a live `sd_event_source*`.
            unsafe {
                sd_event_source_set_time(st.repeat_timer, now_us + delay_us);
                sd_event_source_set_enabled(st.repeat_timer, SD_EVENT_ONESHOT);
            }
        }
    }

    fn disarm_repeat_timer(&self) {
        let timer = self.state.borrow().repeat_timer;
        if !timer.is_null() {
            // SAFETY: `timer` is a live `sd_event_source*`.
            unsafe {
                sd_event_source_set_enabled(timer, SD_EVENT_OFF);
            }
        }
    }

    fn on_popup_update(&self, update: &PanelUpdate) {
        let Some(pc) = &self.popup_controller else {
            return;
        };
        let (lang, trad, icon) = self.app.with_core_mut(|c| {
            let l = c.language();
            (l, is_chinese(l) && c.alternate(), c.icon())
        });
        pc.show_update(
            PopupBackend::Wayland,
            update,
            lang,
            self.app.ui_language(),
            trad,
            &icon,
            CaretRect::default(),
        );
    }

    fn on_popup_hide(&self, immediate: bool) {
        if let Some(pc) = &self.popup_controller {
            pc.hide(immediate);
        }
    }

    fn on_popup_hide_notice(&self) {
        if let Some(pc) = &self.popup_controller {
            pc.hide_notice();
        }
    }
}

impl Drop for WaylandIm {
    fn drop(&mut self) {
        self.stop();
    }
}
