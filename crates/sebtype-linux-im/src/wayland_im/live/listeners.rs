//! Wayland C-ABI listener callbacks for registry, outputs, `zwp_input_method_v1`,
//! `wl_keyboard`, and `org_kde_plasma_window_management`.

use std::ffi::{c_char, c_int, c_void, CStr};
use std::ptr;
use std::rc::Rc;

use crate::ffi::libc_sys;
use crate::ffi::systemd::sd_event_source;
use crate::ffi::wayland::{
    self as wl, org_kde_plasma_window, org_kde_plasma_window_management,
    org_kde_plasma_window_management_listener, wp_fractional_scale_manager_v1, wp_viewporter,
    zwp_input_method_context_v1, zwp_input_method_context_v1_listener, zwp_input_method_v1,
    zwp_input_method_v1_listener, zwp_input_panel_v1,
};
use crate::ffi::xkb;
use crate::ui::wayland_popup::WaylandPopup;
use crate::wayland_im::live::{TrackedOutput, TrackedWindow, WaylandIm};
use crate::wayland_im::state::WaylandContextSink;

impl WaylandIm {
    unsafe extern "C" fn noop_show_desktop(
        _: *mut c_void,
        _: *mut org_kde_plasma_window_management,
        _: u32,
    ) {
    }
    unsafe extern "C" fn noop_stacking(
        _: *mut c_void,
        _: *mut org_kde_plasma_window_management,
        _: *mut wl::wl_array,
    ) {
    }
    unsafe extern "C" fn noop_stacking_uuid(
        _: *mut c_void,
        _: *mut org_kde_plasma_window_management,
        _: *const c_char,
    ) {
    }
    unsafe extern "C" fn noop_stacking2(_: *mut c_void, _: *mut org_kde_plasma_window_management) {}

    pub(super) unsafe extern "C" fn on_primary_global(
        data: *mut c_void,
        reg: *mut wl::wl_registry,
        name: u32,
        iface: *const c_char,
        version: u32,
    ) {
        // SAFETY: `data` is the live `WaylandIm` pointer registered with `PRIMARY_REG_LISTENER`,
        // `reg` is our primary registry, and `iface` is a NUL-terminated global interface name.
        unsafe {
            let this = &*(data as *const Self);
            let iface_str = CStr::from_ptr(iface).to_bytes();

            static SEAT_LISTENER: wl::wl_seat_listener = wl::wl_seat_listener {
                capabilities: WaylandIm::on_seat_capabilities,
                name: WaylandIm::on_seat_name,
            };
            static IM_LISTENER: zwp_input_method_v1_listener = zwp_input_method_v1_listener {
                activate: WaylandIm::on_im_activate,
                deactivate: WaylandIm::on_im_deactivate,
            };
            static OUT_LISTENER: wl::wl_output_listener = wl::wl_output_listener {
                geometry: WaylandIm::on_output_geometry,
                mode: WaylandIm::on_output_mode,
                done: WaylandIm::on_output_done,
                scale: WaylandIm::on_output_scale,
                name: WaylandIm::on_output_name,
                description: WaylandIm::on_output_description,
            };
            static PWM_LISTENER: org_kde_plasma_window_management_listener =
                org_kde_plasma_window_management_listener {
                    show_desktop_changed: WaylandIm::noop_show_desktop,
                    window: WaylandIm::on_pwm_window,
                    stacking_order_changed: WaylandIm::noop_stacking,
                    stacking_order_uuid_changed: WaylandIm::noop_stacking_uuid,
                    window_with_uuid: WaylandIm::on_pwm_window_with_uuid,
                    stacking_order_changed_2: WaylandIm::noop_stacking2,
                };

            let mut try_recreate_popup = false;
            let mut attach_scaling: Option<(
                Rc<WaylandPopup>,
                *mut wp_viewporter,
                *mut wp_fractional_scale_manager_v1,
            )> = None;
            {
                let mut st = this.state.borrow_mut();
                match iface_str {
                    b"wl_compositor" if st.compositor.is_null() => {
                        let comp = wl::wl_registry_bind(
                            reg,
                            name,
                            &raw const wl::wl_compositor_interface,
                            version.min(6),
                        ) as *mut wl::wl_compositor;
                        if !comp.is_null() {
                            st.compositor = comp;
                            st.compositor_name = Some(name);
                            try_recreate_popup = true;
                        }
                    }
                    b"wl_shm" if st.shm.is_null() => {
                        let shm =
                            wl::wl_registry_bind(reg, name, &raw const wl::wl_shm_interface, 1)
                                as *mut wl::wl_shm;
                        if !shm.is_null() {
                            st.shm = shm;
                            st.shm_name = Some(name);
                            try_recreate_popup = true;
                        }
                    }
                    b"wl_seat" if st.seat.is_null() => {
                        let seat = wl::wl_registry_bind(
                            reg,
                            name,
                            &raw const wl::wl_seat_interface,
                            version.min(8),
                        ) as *mut wl::wl_seat;
                        if !seat.is_null() {
                            wl::wl_proxy_add_listener(
                                seat as *mut wl::wl_proxy,
                                (&SEAT_LISTENER as *const wl::wl_seat_listener)
                                    as *const *const c_void,
                                data,
                            );
                            st.seat = seat;
                            st.seat_name = Some(name);
                            st.seat_has_pointer = false;
                        }
                    }
                    b"zwp_input_method_v1" if st.input_method.is_null() => {
                        let im = wl::wl_registry_bind(
                            reg,
                            name,
                            &raw const wl::ZWP_INPUT_METHOD_V1_INTERFACE,
                            1,
                        ) as *mut zwp_input_method_v1;
                        if !im.is_null() {
                            wl::wl_proxy_add_listener(
                                im as *mut wl::wl_proxy,
                                (&IM_LISTENER as *const zwp_input_method_v1_listener)
                                    as *const *const c_void,
                                data,
                            );
                            st.input_method = im;
                            st.input_method_name = Some(name);
                        }
                    }
                    b"zwp_input_panel_v1" if st.input_panel.is_null() => {
                        let panel = wl::wl_registry_bind(
                            reg,
                            name,
                            &raw const wl::ZWP_INPUT_PANEL_V1_INTERFACE,
                            1,
                        ) as *mut zwp_input_panel_v1;
                        if !panel.is_null() {
                            st.input_panel = panel;
                            st.input_panel_name = Some(name);
                            try_recreate_popup = true;
                        }
                    }
                    b"wp_viewporter" if st.viewporter.is_null() => {
                        let vp = wl::wl_registry_bind(
                            reg,
                            name,
                            &raw const wl::WP_VIEWPORTER_INTERFACE,
                            1,
                        ) as *mut wp_viewporter;
                        if !vp.is_null() {
                            st.viewporter = vp;
                            st.viewporter_name = Some(name);
                            if let Some(p) = &st.popup {
                                attach_scaling = Some((Rc::clone(p), vp, st.fractional_scale_mgr));
                            }
                        }
                    }
                    b"wp_fractional_scale_manager_v1" if st.fractional_scale_mgr.is_null() => {
                        let fs = wl::wl_registry_bind(
                            reg,
                            name,
                            &raw const wl::WP_FRACTIONAL_SCALE_MANAGER_V1_INTERFACE,
                            1,
                        ) as *mut wp_fractional_scale_manager_v1;
                        if !fs.is_null() {
                            st.fractional_scale_mgr = fs;
                            st.fractional_scale_mgr_name = Some(name);
                            if let Some(p) = &st.popup {
                                attach_scaling = Some((Rc::clone(p), st.viewporter, fs));
                            }
                        }
                    }
                    b"wl_output" => {
                        let proxy = wl::wl_registry_bind(
                            reg,
                            name,
                            &raw const wl::wl_output_interface,
                            version.min(4),
                        ) as *mut wl::wl_output;
                        if !proxy.is_null() {
                            let mut out = Box::new(TrackedOutput {
                                owner: this as *const Self,
                                global_name: name,
                                proxy,
                                mode_width: 0,
                                mode_height: 0,
                                transform: wl::WL_OUTPUT_TRANSFORM_NORMAL,
                                scale: 1,
                            });
                            let out_ptr = (&mut *out as *mut TrackedOutput) as *mut c_void;
                            wl::wl_proxy_add_listener(
                                proxy as *mut wl::wl_proxy,
                                (&OUT_LISTENER as *const wl::wl_output_listener)
                                    as *const *const c_void,
                                out_ptr,
                            );
                            st.outputs.push(out);
                        }
                    }
                    b"org_kde_plasma_window_management" if st.primary_pwm.is_null() => {
                        let pwm = wl::wl_registry_bind(
                            reg,
                            name,
                            &raw const wl::ORG_KDE_PLASMA_WINDOW_MANAGEMENT_INTERFACE,
                            version.min(16),
                        )
                            as *mut org_kde_plasma_window_management;
                        if !pwm.is_null() {
                            wl::wl_proxy_add_listener(
                                pwm as *mut wl::wl_proxy,
                                (&PWM_LISTENER as *const org_kde_plasma_window_management_listener)
                                    as *const *const c_void,
                                data,
                            );
                            st.primary_pwm = pwm;
                            st.primary_pwm_name = Some(name);
                        }
                    }
                    _ => {}
                }
            }
            if let Some((popup, vp, fs)) = attach_scaling {
                popup.attach_scaling_managers(vp, fs);
            }
            if try_recreate_popup && this.primary_loop.attached() {
                this.maybe_create_popup();
            }
        }
    }

    pub(super) unsafe extern "C" fn on_primary_global_remove(
        data: *mut c_void,
        _: *mut wl::wl_registry,
        name: u32,
    ) {
        // SAFETY: `data` is the live `WaylandIm` pointer; removed proxies are released once.
        unsafe {
            let this = &*(data as *const Self);

            let removed_output = {
                let mut st = this.state.borrow_mut();
                st.outputs
                    .iter()
                    .position(|o| o.global_name == name)
                    .map(|pos| (st.outputs.remove(pos), st.popup.clone()))
            };
            if let Some((out, popup)) = removed_output {
                if let Some(p) = popup {
                    p.remove_output(out.proxy);
                }
                if !out.proxy.is_null() {
                    if wl::wl_proxy_get_version(out.proxy as *mut wl::wl_proxy)
                        >= wl::WL_OUTPUT_RELEASE_SINCE_VERSION
                    {
                        wl::wl_output_release(out.proxy);
                    } else {
                        wl::wl_proxy_destroy(out.proxy as *mut wl::wl_proxy);
                    }
                }
                return;
            }

            let mut drop_popup = false;
            let mut detach_seat_popup: Option<Rc<WaylandPopup>> = None;
            let mut detach_scaling_popup: Option<Rc<WaylandPopup>> = None;
            let mut detach_viewporter = false;
            let mut detach_fractional_scale = false;
            let mut cleanup_im = false;
            let mut sync_active_app = false;
            let mut destroy_proxy: Option<*mut wl::wl_proxy> = None;
            let mut destroy_viewporter: *mut wp_viewporter = ptr::null_mut();
            let mut destroy_fs_mgr: *mut wp_fractional_scale_manager_v1 = ptr::null_mut();

            {
                let mut st = this.state.borrow_mut();
                if st.compositor_name == Some(name) {
                    st.compositor_name = None;
                    destroy_proxy =
                        (!st.compositor.is_null()).then_some(st.compositor as *mut wl::wl_proxy);
                    st.compositor = ptr::null_mut();
                    drop_popup = st.popup.take().is_some();
                } else if st.shm_name == Some(name) {
                    st.shm_name = None;
                    destroy_proxy = (!st.shm.is_null()).then_some(st.shm as *mut wl::wl_proxy);
                    st.shm = ptr::null_mut();
                    drop_popup = st.popup.take().is_some();
                } else if st.seat_name == Some(name) {
                    st.seat_name = None;
                    st.seat_has_pointer = false;
                    destroy_proxy = (!st.seat.is_null()).then_some(st.seat as *mut wl::wl_proxy);
                    st.seat = ptr::null_mut();
                    detach_seat_popup = st.popup.clone();
                } else if st.input_method_name == Some(name) {
                    st.input_method_name = None;
                    destroy_proxy = (!st.input_method.is_null())
                        .then_some(st.input_method as *mut wl::wl_proxy);
                    st.input_method = ptr::null_mut();
                    cleanup_im = true;
                } else if st.input_panel_name == Some(name) {
                    st.input_panel_name = None;
                    destroy_proxy =
                        (!st.input_panel.is_null()).then_some(st.input_panel as *mut wl::wl_proxy);
                    st.input_panel = ptr::null_mut();
                    drop_popup = st.popup.take().is_some();
                } else if st.viewporter_name == Some(name) {
                    st.viewporter_name = None;
                    destroy_viewporter = st.viewporter;
                    st.viewporter = ptr::null_mut();
                    detach_scaling_popup = st.popup.clone();
                    detach_viewporter = true;
                } else if st.fractional_scale_mgr_name == Some(name) {
                    st.fractional_scale_mgr_name = None;
                    destroy_fs_mgr = st.fractional_scale_mgr;
                    st.fractional_scale_mgr = ptr::null_mut();
                    detach_scaling_popup = st.popup.clone();
                    detach_fractional_scale = true;
                } else if st.primary_pwm_name == Some(name) {
                    st.primary_pwm_name = None;
                    destroy_proxy =
                        (!st.primary_pwm.is_null()).then_some(st.primary_pwm as *mut wl::wl_proxy);
                    st.primary_pwm = ptr::null_mut();
                    let state = &mut *st;
                    for w in &mut state.windows {
                        if !w.from_observer {
                            if !w.proxy.is_null() {
                                wl::org_kde_plasma_window_destroy(w.proxy);
                                w.proxy = ptr::null_mut();
                            }
                            state.focus_tracker.remove_window(w.id);
                            sync_active_app = true;
                        }
                    }
                    state.windows.retain(|w| w.from_observer);
                }
            }

            if drop_popup {
                if let Some(pc) = &this.popup_controller {
                    pc.set_wayland_popup(None);
                }
            }
            if let Some(p) = detach_seat_popup {
                p.set_seat_pointer_capable(ptr::null_mut(), false);
            }
            if let Some(p) = detach_scaling_popup {
                p.detach_scaling_managers(detach_viewporter, detach_fractional_scale);
            }
            if cleanup_im {
                this.cleanup_context(false);
            }
            if sync_active_app {
                this.sync_session_active_app();
            }
            if !destroy_viewporter.is_null() {
                wl::wp_viewporter_destroy(destroy_viewporter);
            }
            if !destroy_fs_mgr.is_null() {
                wl::wp_fractional_scale_manager_v1_destroy(destroy_fs_mgr);
            }
            if let Some(proxy) = destroy_proxy {
                wl::wl_proxy_destroy(proxy);
            }
        }
    }

    unsafe extern "C" fn on_seat_capabilities(
        data: *mut c_void,
        seat: *mut wl::wl_seat,
        caps: u32,
    ) {
        // SAFETY: `data` is the live `WaylandIm` pointer that owns `seat` and destroys it in `stop()`.
        let this = unsafe { &*(data as *const Self) };
        let has_pointer = (caps & wl::WL_SEAT_CAPABILITY_POINTER) != 0;
        let popup = {
            let mut st = this.state.borrow_mut();
            if st.seat != seat {
                return;
            }
            st.seat_has_pointer = has_pointer;
            st.popup.clone()
        };
        if let Some(p) = popup {
            p.set_seat_pointer_capable(seat, has_pointer);
        }
    }

    unsafe extern "C" fn on_seat_name(_: *mut c_void, _: *mut wl::wl_seat, _: *const c_char) {}

    unsafe extern "C" fn on_output_geometry(
        data: *mut c_void,
        _: *mut wl::wl_output,
        _: i32,
        _: i32,
        _: i32,
        _: i32,
        _: i32,
        _: *const c_char,
        _: *const c_char,
        transform: i32,
    ) {
        // SAFETY: `data` is the heap-boxed `TrackedOutput` whose proxy is destroyed before drop.
        unsafe {
            let out = &mut *(data as *mut TrackedOutput);
            out.transform = transform;
            (*out.owner).update_output_width(out);
        }
    }

    unsafe extern "C" fn on_output_mode(
        data: *mut c_void,
        _: *mut wl::wl_output,
        flags: u32,
        width: i32,
        height: i32,
        _: i32,
    ) {
        // SAFETY: `data` is the heap-boxed `TrackedOutput` whose proxy is destroyed before drop.
        unsafe {
            let out = &mut *(data as *mut TrackedOutput);
            if (flags & wl::WL_OUTPUT_MODE_CURRENT) != 0 {
                out.mode_width = width;
                out.mode_height = height;
                (*out.owner).update_output_width(out);
            }
        }
    }

    unsafe extern "C" fn on_output_done(data: *mut c_void, _: *mut wl::wl_output) {
        // SAFETY: `data` is the heap-boxed `TrackedOutput` whose proxy is destroyed before drop.
        unsafe {
            let out = &*(data as *const TrackedOutput);
            (*out.owner).update_output_width(out);
        }
    }

    unsafe extern "C" fn on_output_scale(data: *mut c_void, _: *mut wl::wl_output, factor: i32) {
        // SAFETY: `data` is the heap-boxed `TrackedOutput` whose proxy is destroyed before drop.
        unsafe {
            let out = &mut *(data as *mut TrackedOutput);
            out.scale = factor.max(1);
            (*out.owner).update_output_width(out);
        }
    }

    unsafe extern "C" fn on_output_name(_: *mut c_void, _: *mut wl::wl_output, _: *const c_char) {}
    unsafe extern "C" fn on_output_description(
        _: *mut c_void,
        _: *mut wl::wl_output,
        _: *const c_char,
    ) {
    }

    pub(super) unsafe extern "C" fn on_observer_global(
        data: *mut c_void,
        reg: *mut wl::wl_registry,
        name: u32,
        iface: *const c_char,
        version: u32,
    ) {
        // SAFETY: `data` is the live `WaylandIm` pointer, `reg` is the observer registry, and
        // `iface` is a NUL-terminated global interface name.
        unsafe {
            let this = &*(data as *const Self);
            if CStr::from_ptr(iface).to_bytes() == b"org_kde_plasma_window_management" {
                let mut st = this.state.borrow_mut();
                if st.observer_pwm.is_null() {
                    let pwm = wl::wl_registry_bind(
                        reg,
                        name,
                        &raw const wl::ORG_KDE_PLASMA_WINDOW_MANAGEMENT_INTERFACE,
                        version.min(16),
                    ) as *mut org_kde_plasma_window_management;
                    static PWM_LISTENER: org_kde_plasma_window_management_listener =
                        org_kde_plasma_window_management_listener {
                            show_desktop_changed: WaylandIm::noop_show_desktop,
                            window: WaylandIm::on_pwm_window,
                            stacking_order_changed: WaylandIm::noop_stacking,
                            stacking_order_uuid_changed: WaylandIm::noop_stacking_uuid,
                            window_with_uuid: WaylandIm::on_pwm_window_with_uuid,
                            stacking_order_changed_2: WaylandIm::noop_stacking2,
                        };
                    wl::wl_proxy_add_listener(
                        pwm as *mut wl::wl_proxy,
                        (&PWM_LISTENER as *const org_kde_plasma_window_management_listener)
                            as *const *const c_void,
                        data,
                    );
                    st.observer_pwm = pwm;
                }
            }
        }
    }

    pub(super) unsafe extern "C" fn on_observer_global_remove(
        _: *mut c_void,
        _: *mut wl::wl_registry,
        _: u32,
    ) {
    }

    unsafe extern "C" fn on_im_activate(
        data: *mut c_void,
        _: *mut zwp_input_method_v1,
        ctx: *mut zwp_input_method_context_v1,
    ) {
        // SAFETY: `data` is the live `WaylandIm` pointer and `ctx` is a newly created
        // `zwp_input_method_context_v1*` delivered by the compositor.
        unsafe {
            let this = &*(data as *const Self);
            this.cleanup_context(true);
            this.state.borrow_mut().ctx = ctx;

            static CTX_LISTENER: zwp_input_method_context_v1_listener =
                zwp_input_method_context_v1_listener {
                    surrounding_text: WaylandIm::on_ctx_surrounding_text,
                    reset: WaylandIm::on_ctx_reset,
                    content_type: WaylandIm::on_ctx_content_type,
                    invoke_action: WaylandIm::on_ctx_invoke_action,
                    commit_state: WaylandIm::on_ctx_commit_state,
                    preferred_language: WaylandIm::on_ctx_preferred_language,
                };
            wl::wl_proxy_add_listener(
                ctx as *mut wl::wl_proxy,
                (&CTX_LISTENER as *const zwp_input_method_context_v1_listener)
                    as *const *const c_void,
                data,
            );

            let mut mods_map = *b"Shift\0Control\0Mod1\0Mod4\0";
            let mut mods_arr = wl::wl_array {
                size: mods_map.len(),
                alloc: mods_map.len(),
                data: mods_map.as_mut_ptr() as *mut c_void,
            };
            wl::zwp_input_method_context_v1_modifiers_map(ctx, &mut mods_arr);

            let grab = wl::zwp_input_method_context_v1_grab_keyboard(ctx);
            if !grab.is_null() {
                let grab_ver = wl::wl_proxy_get_version(grab as *mut wl::wl_proxy);
                {
                    let mut st = this.state.borrow_mut();
                    st.grab = grab;
                    st.grab_version = grab_ver;
                }
                if grab_ver < wl::WL_KEYBOARD_REPEAT_INFO_SINCE_VERSION {
                    this.session.set_repeat_info(25, 600);
                } else {
                    this.session.set_repeat_info(0, 600);
                }
                static KB_LISTENER: wl::wl_keyboard_listener = wl::wl_keyboard_listener {
                    keymap: WaylandIm::on_kb_keymap,
                    enter: WaylandIm::on_kb_enter,
                    leave: WaylandIm::on_kb_leave,
                    key: WaylandIm::on_kb_key,
                    modifiers: WaylandIm::on_kb_modifiers,
                    repeat_info: WaylandIm::on_kb_repeat_info,
                };
                wl::wl_proxy_add_listener(
                    grab as *mut wl::wl_proxy,
                    (&KB_LISTENER as *const wl::wl_keyboard_listener) as *const *const c_void,
                    data,
                );
            }

            let display = this.state.borrow().display;
            if !display.is_null() {
                while wl::wl_display_flush(display) < 0 {
                    if libc_sys::last_errno() == libc_sys::EINTR {
                        continue;
                    }
                    break;
                }
            }

            let synced = this.sync_observer_display()
                && this.state.borrow().focus_tracker.has_active_window();
            this.session.on_activate(synced);
        }
    }

    unsafe extern "C" fn on_im_deactivate(
        data: *mut c_void,
        _: *mut zwp_input_method_v1,
        ctx: *mut zwp_input_method_context_v1,
    ) {
        // SAFETY: `data` is the live `WaylandIm` pointer and `ctx` is a valid context proxy.
        unsafe {
            let this = &*(data as *const Self);
            if this.state.borrow().ctx == ctx {
                this.cleanup_context(true);
            } else if !ctx.is_null() {
                wl::zwp_input_method_context_v1_destroy(ctx);
            }
        }
    }

    unsafe extern "C" fn on_ctx_surrounding_text(
        data: *mut c_void,
        ctx: *mut zwp_input_method_context_v1,
        text: *const c_char,
        cursor: u32,
        anchor: u32,
    ) {
        // SAFETY: `data` is the live `WaylandIm` pointer and `text` is null or NUL-terminated.
        unsafe {
            let this = &*(data as *const Self);
            if this.state.borrow().ctx != ctx {
                return;
            }
            let raw = if text.is_null() {
                None
            } else {
                Some(CStr::from_ptr(text).to_bytes())
            };
            this.session.on_surrounding_text_bytes(raw, cursor, anchor);
        }
    }

    unsafe extern "C" fn on_ctx_reset(data: *mut c_void, ctx: *mut zwp_input_method_context_v1) {
        // SAFETY: `data` is the live `WaylandIm` pointer.
        let this = unsafe { &*(data as *const Self) };
        if this.state.borrow().ctx != ctx {
            return;
        }
        this.session.on_reset();
    }

    unsafe extern "C" fn on_ctx_content_type(
        data: *mut c_void,
        ctx: *mut zwp_input_method_context_v1,
        hint: u32,
        purpose: u32,
    ) {
        // SAFETY: `data` is the live `WaylandIm` pointer.
        let this = unsafe { &*(data as *const Self) };
        if this.state.borrow().ctx != ctx {
            return;
        }
        this.session.on_content_type(hint, purpose);
    }

    unsafe extern "C" fn on_ctx_invoke_action(
        _: *mut c_void,
        _: *mut zwp_input_method_context_v1,
        _: u32,
        _: u32,
    ) {
    }

    unsafe extern "C" fn on_ctx_commit_state(
        data: *mut c_void,
        ctx: *mut zwp_input_method_context_v1,
        serial: u32,
    ) {
        // SAFETY: `data` is the live `WaylandIm` pointer.
        let this = unsafe { &*(data as *const Self) };
        if this.state.borrow().ctx != ctx {
            return;
        }
        this.session.on_commit_state(serial);
    }

    unsafe extern "C" fn on_ctx_preferred_language(
        _: *mut c_void,
        _: *mut zwp_input_method_context_v1,
        _: *const c_char,
    ) {
    }

    unsafe extern "C" fn on_kb_keymap(
        data: *mut c_void,
        _: *mut wl::wl_keyboard,
        format: u32,
        fd: i32,
        size: u32,
    ) {
        // SAFETY: `data` is the live `WaylandIm` pointer and `fd` is an owned keymap fd from the
        // compositor, always closed here; the `mmap` region is unmapped right after XKB parsing.
        unsafe {
            let this = &*(data as *const Self);
            if fd < 0 {
                return;
            }
            let xkb_ctx = this.state.borrow().xkb_ctx;
            if format != wl::WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1 || size == 0 || xkb_ctx.is_null() {
                libc_sys::close(fd);
                return;
            }
            let mapped = libc_sys::mmap(
                ptr::null_mut(),
                size as usize,
                libc_sys::PROT_READ,
                libc_sys::MAP_PRIVATE,
                fd,
                0,
            );
            libc_sys::close(fd);
            if mapped == libc_sys::MAP_FAILED {
                return;
            }
            let km = xkb::xkb_keymap_new_from_string(
                xkb_ctx,
                mapped as *const c_char,
                xkb::XKB_KEYMAP_FORMAT_TEXT_V1,
                xkb::XKB_KEYMAP_COMPILE_NO_FLAGS,
            );
            libc_sys::munmap(mapped, size as usize);
            if km.is_null() {
                return;
            }
            let st_xkb = xkb::xkb_state_new(km);
            if st_xkb.is_null() {
                xkb::xkb_keymap_unref(km);
                return;
            }
            let mut st = this.state.borrow_mut();
            if !st.xkb_state.is_null() {
                xkb::xkb_state_unref(st.xkb_state);
            }
            if !st.xkb_keymap.is_null() {
                xkb::xkb_keymap_unref(st.xkb_keymap);
            }
            st.xkb_keymap = km;
            st.xkb_state = st_xkb;
            st.shift_idx = xkb::xkb_keymap_mod_get_index(
                km,
                xkb::XKB_MOD_NAME_SHIFT.as_ptr() as *const c_char,
            );
            st.lock_idx =
                xkb::xkb_keymap_mod_get_index(km, xkb::XKB_MOD_NAME_CAPS.as_ptr() as *const c_char);
            st.ctrl_idx =
                xkb::xkb_keymap_mod_get_index(km, xkb::XKB_MOD_NAME_CTRL.as_ptr() as *const c_char);
            st.alt_idx =
                xkb::xkb_keymap_mod_get_index(km, xkb::XKB_MOD_NAME_ALT.as_ptr() as *const c_char);
            st.super_idx =
                xkb::xkb_keymap_mod_get_index(km, xkb::XKB_MOD_NAME_LOGO.as_ptr() as *const c_char);
        }
    }

    unsafe extern "C" fn on_kb_enter(
        _: *mut c_void,
        _: *mut wl::wl_keyboard,
        _: u32,
        _: *mut wl::wl_surface,
        _: *mut wl::wl_array,
    ) {
    }
    unsafe extern "C" fn on_kb_leave(
        _: *mut c_void,
        _: *mut wl::wl_keyboard,
        _: u32,
        _: *mut wl::wl_surface,
    ) {
    }

    unsafe extern "C" fn on_kb_key(
        data: *mut c_void,
        _: *mut wl::wl_keyboard,
        _: u32,
        time: u32,
        key: u32,
        state: u32,
    ) {
        // SAFETY: `data` is the live `WaylandIm` pointer; `xkb_st` and `xkb_km` are valid while alive.
        unsafe {
            let this = &*(data as *const Self);
            let (has_ctx, xkb_st, xkb_km) = {
                let st = this.state.borrow();
                (!st.ctx.is_null(), st.xkb_state, st.xkb_keymap)
            };
            if !has_ctx {
                return;
            }
            if xkb_st.is_null() || xkb_km.is_null() {
                this.send_forward_key(this.session.serial(), time, key, state);
                return;
            }
            let xkb_code = key + 8;
            let sym = xkb::xkb_state_key_get_one_sym(xkb_st, xkb_code);
            let mods = this.current_xkb_mods();
            let repeats = xkb::xkb_keymap_key_repeats(xkb_km, xkb_code) != 0;
            this.session.on_key(time, key, sym, mods, state, repeats);
        }
    }

    unsafe extern "C" fn on_kb_modifiers(
        data: *mut c_void,
        _: *mut wl::wl_keyboard,
        _: u32,
        mods_depressed: u32,
        mods_latched: u32,
        mods_locked: u32,
        group: u32,
    ) {
        // SAFETY: `data` is the live `WaylandIm` pointer; `st.xkb_state` is valid if non-null.
        unsafe {
            let this = &*(data as *const Self);
            let caps_locked = {
                let st = this.state.borrow();
                if !st.xkb_state.is_null() {
                    xkb::xkb_state_update_mask(
                        st.xkb_state,
                        mods_depressed,
                        mods_latched,
                        mods_locked,
                        0,
                        0,
                        group,
                    );
                    st.lock_idx != xkb::XKB_MOD_INVALID
                        && xkb::xkb_state_mod_index_is_active(
                            st.xkb_state,
                            st.lock_idx,
                            xkb::XKB_STATE_MODS_LOCKED,
                        ) > 0
                } else {
                    false
                }
            };
            this.session.on_modifiers(
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                caps_locked,
            );
        }
    }

    unsafe extern "C" fn on_kb_repeat_info(
        data: *mut c_void,
        _: *mut wl::wl_keyboard,
        rate: i32,
        delay: i32,
    ) {
        // SAFETY: `data` is the live `WaylandIm` pointer.
        let this = unsafe { &*(data as *const Self) };
        this.session.set_repeat_info(rate, delay);
    }

    unsafe extern "C" fn on_pwm_window(
        data: *mut c_void,
        mgr: *mut org_kde_plasma_window_management,
        id: u32,
    ) {
        // SAFETY: `data` is the live `WaylandIm` pointer and `mgr` is a valid bound proxy.
        unsafe {
            let this = &*(data as *const Self);
            if wl::wl_proxy_get_version(mgr as *mut wl::wl_proxy) >= 13 {
                return;
            }
            let win = wl::org_kde_plasma_window_management_get_window(mgr, id);
            if !win.is_null() {
                let from_obs = mgr == this.state.borrow().observer_pwm;
                this.register_plasma_window(win, from_obs);
            }
        }
    }

    unsafe extern "C" fn on_pwm_window_with_uuid(
        data: *mut c_void,
        mgr: *mut org_kde_plasma_window_management,
        _: u32,
        uuid: *const c_char,
    ) {
        // SAFETY: `data` is the live `WaylandIm` pointer, `mgr` is valid, and `uuid` is C string.
        unsafe {
            let this = &*(data as *const Self);
            if uuid.is_null() || *uuid == 0 {
                return;
            }
            let win = wl::org_kde_plasma_window_management_get_window_by_uuid(mgr, uuid);
            if !win.is_null() {
                let from_obs = mgr == this.state.borrow().observer_pwm;
                this.register_plasma_window(win, from_obs);
            }
        }
    }

    pub(super) unsafe extern "C" fn on_win_app_id_changed(
        data: *mut c_void,
        _: *mut org_kde_plasma_window,
        app_id: *const c_char,
    ) {
        // SAFETY: `data` is a live heap-boxed `TrackedWindow` and `app_id` is null or C string.
        unsafe {
            let tw = &*(data as *const TrackedWindow);
            let owner = &*tw.owner;
            let s = if app_id.is_null() {
                ""
            } else {
                CStr::from_ptr(app_id).to_str().unwrap_or("")
            };
            owner.state.borrow_mut().focus_tracker.set_app_id(tw.id, s);
            owner.sync_session_active_app();
        }
    }

    pub(super) unsafe extern "C" fn on_win_resource_name_changed(
        data: *mut c_void,
        _: *mut org_kde_plasma_window,
        resource_name: *const c_char,
    ) {
        // SAFETY: `data` is a live heap-boxed `TrackedWindow` and `resource_name` is null or C string.
        unsafe {
            let tw = &*(data as *const TrackedWindow);
            let owner = &*tw.owner;
            let s = if resource_name.is_null() {
                ""
            } else {
                CStr::from_ptr(resource_name).to_str().unwrap_or("")
            };
            owner
                .state
                .borrow_mut()
                .focus_tracker
                .set_resource_name(tw.id, s);
            owner.sync_session_active_app();
        }
    }

    pub(super) unsafe extern "C" fn on_win_state_changed(
        data: *mut c_void,
        _: *mut org_kde_plasma_window,
        flags: u32,
    ) {
        // SAFETY: `data` is a live heap-boxed `TrackedWindow`.
        unsafe {
            let tw = &*(data as *const TrackedWindow);
            let owner = &*tw.owner;
            owner.state.borrow_mut().focus_tracker.set_state(
                tw.id,
                flags,
                wl::ORG_KDE_PLASMA_WINDOW_MANAGEMENT_STATE_ACTIVE,
            );
            owner.sync_session_active_app();
        }
    }

    pub(super) unsafe extern "C" fn on_win_unmapped(
        data: *mut c_void,
        _: *mut org_kde_plasma_window,
    ) {
        // SAFETY: `data` is a live heap-boxed `TrackedWindow`; `remove_plasma_window` destroys the
        // proxy before dropping the box.
        unsafe {
            let tw = data as *const TrackedWindow;
            let owner = &*(*tw).owner;
            owner.remove_plasma_window(tw);
        }
    }

    pub(super) unsafe extern "C" fn on_repeat_timeout(
        _: *mut sd_event_source,
        _: u64,
        userdata: *mut c_void,
    ) -> c_int {
        // SAFETY: `userdata` is the live `WaylandIm` pointer whose `stop()` unrefs `repeat_timer`.
        let this = unsafe { &*(userdata as *const Self) };
        this.session.on_repeat_timer_tick();
        0
    }
}
