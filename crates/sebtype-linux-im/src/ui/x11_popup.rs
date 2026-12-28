// SebType Apache-2.0 X11 32-bit ARGB override-redirect popup (for IBus/XIM on XWayland).
// Written from scratch for SebType. Apache-2.0, SebType.

const CARET_GAP_PX: i32 = 4;
const MONITOR_MARGIN_LOGICAL: f32 = 24.0;
const MIN_MAX_WIDTH_LOGICAL: f32 = 240.0;
/// `xcb_put_image_request_t` is 24 bytes (+4 bytes for BIG-REQUESTS, rounded up to 32).
pub const XCB_PUT_IMAGE_HEADER_BYTES: usize = 32;

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq)]
pub struct CaretRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub valid: bool,
}

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq)]
pub struct MonitorRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl MonitorRect {
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }
}

pub fn parse_xft_dpi(resource_manager: &str) -> f32 {
    for line in resource_manager.lines() {
        let t = line.trim();
        if !t.starts_with("Xft.dpi") {
            continue;
        }
        let Some((k, v)) = t.split_once(':') else {
            continue;
        };
        if k.trim() != "Xft.dpi" {
            continue;
        }
        if let Ok(dpi) = v.trim().parse::<f32>() {
            if (48.0..=480.0).contains(&dpi) {
                return dpi;
            }
        }
    }
    96.0
}

pub fn place_popup_rect(
    caret: CaretRect,
    popup_w: i32,
    popup_h: i32,
    monitors: &[MonitorRect],
    screen_w: i32,
    screen_h: i32,
) -> (i32, i32) {
    let mut mon = MonitorRect {
        left: 0,
        top: 0,
        right: screen_w.max(1),
        bottom: screen_h.max(1),
    };
    if !monitors.is_empty() {
        mon = monitors[0];
        if caret.valid {
            for &m in monitors {
                if m.contains(caret.x, caret.y) {
                    mon = m;
                    break;
                }
            }
        }
    }

    let mut x = if caret.valid { caret.x } else { mon.left + 24 };
    let mut y = if caret.valid {
        caret.y + caret.h.max(0) + CARET_GAP_PX
    } else {
        mon.top + 24
    };

    if caret.valid && y + popup_h > mon.bottom {
        let above_y = caret.y - popup_h - CARET_GAP_PX;
        if above_y >= mon.top {
            y = above_y;
        }
    }

    let max_x = mon.left.max(mon.right - popup_w);
    let max_y = mon.top.max(mon.bottom - popup_h);
    x = x.clamp(mon.left, max_x);
    y = y.clamp(mon.top, max_y);
    (x, y)
}

pub fn monitor_logical_width_for_caret(
    caret: CaretRect,
    monitors: &[MonitorRect],
    screen_w: i32,
    scale: f32,
) -> f32 {
    let mut phys_w = screen_w.max(1);
    if !monitors.is_empty() {
        let mut chosen = monitors[0];
        if caret.valid {
            for &m in monitors {
                if m.contains(caret.x, caret.y) {
                    chosen = m;
                    break;
                }
            }
        }
        phys_w = (chosen.right - chosen.left).max(1);
    }
    let logical_w = (phys_w as f32) / scale.max(0.5);
    (logical_w - MONITOR_MARGIN_LOGICAL).max(MIN_MAX_WIDTH_LOGICAL)
}

/// Splits a `phys_w x phys_h` 32-bpp image into `(y_offset, strip_height)` horizontal bands
/// so every `xcb_put_image` request fits within `max_request_len_units * 4` bytes including
/// request header overhead.
pub fn put_image_row_bands(
    phys_w: usize,
    phys_h: usize,
    max_request_len_units: u32,
) -> Vec<(usize, usize)> {
    if phys_w == 0 || phys_h == 0 || phys_w > u16::MAX as usize || max_request_len_units == 0 {
        return Vec::new();
    }
    let Some(row_bytes) = phys_w.checked_mul(4) else {
        return Vec::new();
    };
    let max_req_bytes = (max_request_len_units as usize).saturating_mul(4);
    let max_payload = max_req_bytes
        .saturating_sub(XCB_PUT_IMAGE_HEADER_BYTES)
        .min(u32::MAX as usize);
    let rows_per_band = (max_payload / row_bytes).min(u16::MAX as usize);
    if rows_per_band == 0 {
        return Vec::new();
    }
    let max_y = phys_h.min((i16::MAX as usize) + 1);
    let mut bands = Vec::new();
    let mut y = 0usize;
    while y < max_y {
        let h = (max_y - y).min(rows_per_band);
        bands.push((y, h));
        y += h;
    }
    bands
}

#[cfg(has_system_libs)]
pub mod live {
    use super::*;
    use std::cell::RefCell;
    use std::ffi::{c_char, c_int, c_void};
    use std::ptr;
    use std::rc::Rc;

    use crate::ffi::libc_sys;
    use crate::ffi::systemd::{
        self, sd_event, sd_event_add_defer, sd_event_add_io, sd_event_source,
        sd_event_source_set_enabled, SD_EVENT_ONESHOT,
    };
    use crate::ffi::xcb;
    use crate::ui::candidate_renderer::RenderedBuffer;

    struct X11PopupState {
        conn: *mut xcb::xcb_connection_t,
        screen: *mut xcb::xcb_screen_t,
        io_source: *mut sd_event_source,
        drain_defer: *mut sd_event_source,

        depth: u8,
        visual: xcb::xcb_visualid_t,
        colormap: xcb::xcb_colormap_t,
        window: xcb::xcb_window_t,
        gc: xcb::xcb_gcontext_t,

        has_randr: bool,
        randr_event_base: u8,
        max_request_len_units: u32,
        cached_monitors: Vec<MonitorRect>,
        monitors_dirty: bool,

        mapped: bool,
        scale: f32,
        cur_w: i32,
        cur_h: i32,
        last_buffer: RenderedBuffer,

        on_click: Option<Rc<dyn Fn(f32, f32)>>,
        on_scroll: Option<Rc<dyn Fn(bool)>>,
    }

    pub struct X11Popup {
        event: *mut sd_event,
        state: RefCell<X11PopupState>,
    }

    impl X11Popup {
        pub fn new(event: *mut sd_event) -> Rc<Self> {
            Rc::new(Self {
                event,
                state: RefCell::new(X11PopupState {
                    conn: ptr::null_mut(),
                    screen: ptr::null_mut(),
                    io_source: ptr::null_mut(),
                    drain_defer: ptr::null_mut(),
                    depth: 32,
                    visual: xcb::XCB_NONE,
                    colormap: xcb::XCB_NONE,
                    window: xcb::XCB_NONE,
                    gc: xcb::XCB_NONE,
                    has_randr: false,
                    randr_event_base: 0,
                    max_request_len_units: 0,
                    cached_monitors: Vec::new(),
                    monitors_dirty: true,
                    mapped: false,
                    scale: 1.0,
                    cur_w: 1,
                    cur_h: 1,
                    last_buffer: RenderedBuffer::default(),
                    on_click: None,
                    on_scroll: None,
                }),
            })
        }

        pub fn connected(&self) -> bool {
            let st = self.state.borrow();
            !st.conn.is_null() && st.window != xcb::XCB_NONE
        }

        pub fn is_mapped(&self) -> bool {
            self.state.borrow().mapped
        }

        pub fn scale(&self) -> f32 {
            self.state.borrow().scale
        }

        pub fn set_click_callback(&self, cb: Rc<dyn Fn(f32, f32)>) {
            self.state.borrow_mut().on_click = Some(cb);
        }

        pub fn set_scroll_callback(&self, cb: Rc<dyn Fn(bool)>) {
            self.state.borrow_mut().on_scroll = Some(cb);
        }

        pub fn start(self: &Rc<Self>) -> bool {
            if self.event.is_null() {
                return false;
            }
            if !std::env::var("DISPLAY")
                .map(|v| !v.is_empty())
                .unwrap_or(false)
            {
                return false;
            }
            let mut screen_num: c_int = 0;
            // SAFETY: Connects to `$DISPLAY` and resolves the default XCB screen; errored or
            // screenless connections are disconnected immediately.
            let (conn, screen) = unsafe {
                let conn = xcb::xcb_connect(ptr::null(), &mut screen_num);
                if conn.is_null() || xcb::xcb_connection_has_error(conn) != 0 {
                    if !conn.is_null() {
                        xcb::xcb_disconnect(conn);
                    }
                    return false;
                }
                let setup = xcb::xcb_get_setup(conn);
                let mut iter = xcb::xcb_setup_roots_iterator(setup);
                for _ in 0..screen_num {
                    if iter.rem <= 0 {
                        break;
                    }
                    xcb::xcb_screen_next(&mut iter);
                }
                if iter.data.is_null() {
                    xcb::xcb_disconnect(conn);
                    return false;
                }
                (conn, iter.data)
            };

            let mut visual = xcb::XCB_NONE;
            let mut depth = 32u8;
            // SAFETY: `screen` is a valid screen descriptor owned by `conn`.
            unsafe {
                let mut d_it = xcb::xcb_screen_allowed_depths_iterator(screen);
                while d_it.rem > 0 {
                    if (*d_it.data).depth == 32 {
                        let mut v_it = xcb::xcb_depth_visuals_iterator(d_it.data);
                        while v_it.rem > 0 {
                            if (*v_it.data).class == xcb::XCB_VISUAL_CLASS_TRUE_COLOR {
                                visual = (*v_it.data).visual_id;
                                break;
                            }
                            xcb::xcb_visualtype_next(&mut v_it);
                        }
                        if visual != xcb::XCB_NONE {
                            break;
                        }
                    }
                    xcb::xcb_depth_next(&mut d_it);
                }
                if visual == xcb::XCB_NONE {
                    depth = (*screen).root_depth;
                    visual = (*screen).root_visual;
                }
            }

            // SAFETY: `conn` and `screen` are live XCB handles; allocating X11 resource IDs.
            let (root, colormap, window, gc) = unsafe {
                (
                    (*screen).root,
                    xcb::xcb_generate_id(conn),
                    xcb::xcb_generate_id(conn),
                    xcb::xcb_generate_id(conn),
                )
            };
            let mask = xcb::XCB_CW_BACK_PIXEL
                | xcb::XCB_CW_BORDER_PIXEL
                | xcb::XCB_CW_OVERRIDE_REDIRECT
                | xcb::XCB_CW_EVENT_MASK
                | xcb::XCB_CW_COLORMAP;
            let values: [u32; 5] = [
                0,
                0,
                1,
                xcb::XCB_EVENT_MASK_BUTTON_PRESS
                    | xcb::XCB_EVENT_MASK_BUTTON_RELEASE
                    | xcb::XCB_EVENT_MASK_EXPOSURE,
                colormap,
            ];
            // SAFETY: Creates the override-redirect popup window, colormap, GC, caches the
            // connection's maximum request length (before `setup_window_hints`/`refresh_scale`
            // drain queued events), and subscribes to RandR monitor change notifications on `conn`.
            let (has_randr, randr_base, max_request_len_units) = unsafe {
                xcb::xcb_create_colormap(
                    conn,
                    xcb::XCB_COLORMAP_ALLOC_NONE,
                    colormap,
                    root,
                    visual,
                );
                xcb::xcb_create_window(
                    conn,
                    depth,
                    window,
                    root,
                    0,
                    0,
                    1,
                    1,
                    0,
                    xcb::XCB_WINDOW_CLASS_INPUT_OUTPUT,
                    visual,
                    mask,
                    values.as_ptr() as *const c_void,
                );
                xcb::xcb_create_gc(conn, gc, window, 0, ptr::null());
                let max_req_units = xcb::xcb_get_maximum_request_length(conn);

                let ext = xcb::xcb_get_extension_data(conn, &raw mut xcb::xcb_randr_id);
                if !ext.is_null() && (*ext).present != 0 {
                    xcb::xcb_randr_select_input(
                        conn,
                        root,
                        xcb::XCB_RANDR_NOTIFY_MASK_SCREEN_CHANGE
                            | xcb::XCB_RANDR_NOTIFY_MASK_CRTC_CHANGE
                            | xcb::XCB_RANDR_NOTIFY_MASK_OUTPUT_CHANGE,
                    );
                    (true, (*ext).first_event, max_req_units)
                } else {
                    (false, 0, max_req_units)
                }
            };

            {
                let mut st = self.state.borrow_mut();
                st.conn = conn;
                st.screen = screen;
                st.depth = depth;
                st.visual = visual;
                st.colormap = colormap;
                st.window = window;
                st.gc = gc;
                st.has_randr = has_randr;
                st.randr_event_base = randr_base;
                st.max_request_len_units = max_request_len_units;
                st.monitors_dirty = true;
            }

            self.setup_window_hints();
            self.refresh_scale();
            let _ = self.ensure_monitors();
            // SAFETY: `conn` is live; `fd` stays valid until `stop()` unrefs `io_source`.
            let fd = unsafe {
                xcb::xcb_flush(conn);
                xcb::xcb_get_file_descriptor(conn)
            };
            if fd >= 0 {
                let mut io_src = ptr::null_mut();
                // SAFETY: `self.event` is live and `stop()` unrefs `io_source` before drop.
                unsafe {
                    sd_event_add_io(
                        self.event,
                        &mut io_src,
                        fd,
                        libc_sys::EPOLLIN | libc_sys::EPOLLHUP | libc_sys::EPOLLERR,
                        Some(Self::on_xcb_io),
                        Rc::as_ptr(self) as *mut c_void,
                    );
                }
                self.state.borrow_mut().io_source = io_src;
            }
            true
        }

        pub fn stop(&self) {
            let mut st = self.state.borrow_mut();
            // SAFETY: All event sources and XCB resources are owned by `self` and torn down once.
            unsafe {
                systemd::unref_event_source(&mut st.drain_defer);
                systemd::unref_event_source(&mut st.io_source);
                if !st.conn.is_null() {
                    if st.gc != xcb::XCB_NONE {
                        xcb::xcb_free_gc(st.conn, st.gc);
                        st.gc = xcb::XCB_NONE;
                    }
                    if st.window != xcb::XCB_NONE {
                        xcb::xcb_destroy_window(st.conn, st.window);
                        st.window = xcb::XCB_NONE;
                    }
                    if st.colormap != xcb::XCB_NONE {
                        xcb::xcb_free_colormap(st.conn, st.colormap);
                        st.colormap = xcb::XCB_NONE;
                    }
                    xcb::xcb_flush(st.conn);
                    xcb::xcb_disconnect(st.conn);
                    st.conn = ptr::null_mut();
                }
            }
            st.screen = ptr::null_mut();
            st.has_randr = false;
            st.randr_event_base = 0;
            st.max_request_len_units = 0;
            st.cached_monitors.clear();
            st.monitors_dirty = true;
            st.mapped = false;
            st.last_buffer = RenderedBuffer::default();
        }

        fn intern_atom(&self, name: &[u8]) -> xcb::xcb_atom_t {
            let conn = self.state.borrow().conn;
            if conn.is_null() || name.is_empty() {
                return xcb::XCB_ATOM_NONE;
            }
            // SAFETY: `conn` is live; the XCB reply is freed via `libc_sys::free`.
            let atom = unsafe {
                let cookie = xcb::xcb_intern_atom(
                    conn,
                    0,
                    name.len() as u16,
                    name.as_ptr() as *const c_char,
                );
                let reply = xcb::xcb_intern_atom_reply(conn, cookie, ptr::null_mut());
                if reply.is_null() {
                    return xcb::XCB_ATOM_NONE;
                }
                let a = (*reply).atom;
                libc_sys::free(reply as *mut c_void);
                a
            };
            self.schedule_drain_queued_events();
            atom
        }

        fn setup_window_hints(&self) {
            let wm_type = self.intern_atom(b"_NET_WM_WINDOW_TYPE");
            let type_popup = self.intern_atom(b"_NET_WM_WINDOW_TYPE_POPUP_MENU");
            let wm_state = self.intern_atom(b"_NET_WM_STATE");
            let states = [
                self.intern_atom(b"_NET_WM_STATE_ABOVE"),
                self.intern_atom(b"_NET_WM_STATE_SKIP_TASKBAR"),
                self.intern_atom(b"_NET_WM_STATE_SKIP_PAGER"),
            ];
            let (conn, window) = {
                let st = self.state.borrow();
                (st.conn, st.window)
            };
            if conn.is_null() || window == xcb::XCB_NONE {
                return;
            }
            // SAFETY: `conn` is live and `window` is our owned popup window.
            unsafe {
                if wm_type != xcb::XCB_ATOM_NONE && type_popup != xcb::XCB_ATOM_NONE {
                    xcb::xcb_change_property(
                        conn,
                        xcb::XCB_PROP_MODE_REPLACE,
                        window,
                        wm_type,
                        xcb::XCB_ATOM_ATOM,
                        32,
                        1,
                        (&type_popup as *const u32) as *const c_void,
                    );
                }
                if wm_state != xcb::XCB_ATOM_NONE {
                    xcb::xcb_change_property(
                        conn,
                        xcb::XCB_PROP_MODE_REPLACE,
                        window,
                        wm_state,
                        xcb::XCB_ATOM_ATOM,
                        32,
                        3,
                        states.as_ptr() as *const c_void,
                    );
                }
                let wm_class = b"sebtype-im\0SebType\0";
                xcb::xcb_change_property(
                    conn,
                    xcb::XCB_PROP_MODE_REPLACE,
                    window,
                    xcb::XCB_ATOM_WM_CLASS,
                    xcb::XCB_ATOM_STRING,
                    8,
                    wm_class.len() as u32,
                    wm_class.as_ptr() as *const c_void,
                );
            }
        }

        pub fn refresh_scale(&self) {
            let (conn, screen) = {
                let st = self.state.borrow();
                (st.conn, st.screen)
            };
            if conn.is_null() || screen.is_null() {
                return;
            }
            // SAFETY: `conn` and `screen` are live; `reply` is freed before returning.
            let dpi_opt = unsafe {
                let root = (*screen).root;
                let cookie = xcb::xcb_get_property(
                    conn,
                    0,
                    root,
                    xcb::XCB_ATOM_RESOURCE_MANAGER,
                    xcb::XCB_ATOM_STRING,
                    0,
                    16384,
                );
                let reply = xcb::xcb_get_property_reply(conn, cookie, ptr::null_mut());
                if reply.is_null() {
                    return;
                }
                let len = xcb::xcb_get_property_value_length(reply);
                let d = if len > 0 {
                    let p = xcb::xcb_get_property_value(reply) as *const u8;
                    let s = String::from_utf8_lossy(std::slice::from_raw_parts(p, len as usize));
                    Some(parse_xft_dpi(&s))
                } else {
                    None
                };
                libc_sys::free(reply as *mut c_void);
                d
            };
            if let Some(dpi) = dpi_opt {
                self.state.borrow_mut().scale = (dpi / 96.0).clamp(1.0, 4.0);
            }
            self.schedule_drain_queued_events();
        }

        fn ensure_monitors(&self) -> Vec<MonitorRect> {
            let (dirty, conn, screen, has_randr) = {
                let st = self.state.borrow();
                if !st.monitors_dirty {
                    return st.cached_monitors.clone();
                }
                (st.monitors_dirty, st.conn, st.screen, st.has_randr)
            };
            let _ = dirty;
            let mut mons = Vec::new();
            if !conn.is_null() && !screen.is_null() && has_randr {
                // SAFETY: `conn` and `screen` are live; every RandR reply is freed via `libc_sys::free`.
                unsafe {
                    let root = (*screen).root;
                    let res_cookie = xcb::xcb_randr_get_screen_resources_current(conn, root);
                    let res = xcb::xcb_randr_get_screen_resources_current_reply(
                        conn,
                        res_cookie,
                        ptr::null_mut(),
                    );
                    if !res.is_null() {
                        let n_crtc = xcb::xcb_randr_get_screen_resources_current_crtcs_length(res);
                        let crtcs = xcb::xcb_randr_get_screen_resources_current_crtcs(res);
                        let ts = (*res).config_timestamp;
                        for i in 0..n_crtc {
                            let c_cookie =
                                xcb::xcb_randr_get_crtc_info(conn, *crtcs.add(i as usize), ts);
                            let ci =
                                xcb::xcb_randr_get_crtc_info_reply(conn, c_cookie, ptr::null_mut());
                            if !ci.is_null() {
                                if (*ci).width > 0 && (*ci).height > 0 {
                                    mons.push(MonitorRect {
                                        left: (*ci).x as i32,
                                        top: (*ci).y as i32,
                                        right: ((*ci).x as i32) + ((*ci).width as i32),
                                        bottom: ((*ci).y as i32) + ((*ci).height as i32),
                                    });
                                }
                                libc_sys::free(ci as *mut c_void);
                            }
                        }
                        libc_sys::free(res as *mut c_void);
                    }
                }
                self.schedule_drain_queued_events();
            }
            let mut st = self.state.borrow_mut();
            st.cached_monitors = mons.clone();
            st.monitors_dirty = false;
            mons
        }

        pub fn monitor_logical_width(&self, caret: CaretRect) -> f32 {
            let (connected, screen, scale) = {
                let st = self.state.borrow();
                (
                    !st.conn.is_null() && st.window != xcb::XCB_NONE,
                    st.screen,
                    st.scale,
                )
            };
            if !connected || screen.is_null() {
                return 1200.0;
            }
            let monitors = self.ensure_monitors();
            // SAFETY: `screen` is a non-null screen descriptor owned by live `conn`.
            let screen_w = unsafe { (*screen).width_in_pixels as i32 };
            monitor_logical_width_for_caret(caret, &monitors, screen_w, scale)
        }

        pub fn present(&self, buffer: &RenderedBuffer, caret: CaretRect) -> bool {
            if !self.connected() || buffer.is_empty() {
                return false;
            }
            let conn = self.state.borrow().conn;
            // SAFETY: `self.connected()` guarantees `conn` is non-null.
            if unsafe { xcb::xcb_connection_has_error(conn) != 0 } {
                self.stop();
                return false;
            }

            let (screen, window) = {
                let mut st = self.state.borrow_mut();
                st.last_buffer = buffer.clone();
                st.cur_w = buffer.phys_width();
                st.cur_h = buffer.phys_height();
                (st.screen, st.window)
            };

            let monitors = self.ensure_monitors();
            // SAFETY: `screen` is a non-null screen descriptor owned by live `conn`.
            let (screen_w, screen_h) = unsafe {
                (
                    (*screen).width_in_pixels as i32,
                    (*screen).height_in_pixels as i32,
                )
            };
            let (x, y) = place_popup_rect(
                caret,
                buffer.phys_width(),
                buffer.phys_height(),
                &monitors,
                screen_w,
                screen_h,
            );

            let cfg_vals: [u32; 5] = [
                x as u32,
                y as u32,
                buffer.phys_width() as u32,
                buffer.phys_height() as u32,
                xcb::XCB_STACK_MODE_ABOVE,
            ];
            // SAFETY: `conn` is live and `window` is our owned popup window.
            unsafe {
                xcb::xcb_configure_window(
                    conn,
                    window,
                    xcb::XCB_CONFIG_WINDOW_X
                        | xcb::XCB_CONFIG_WINDOW_Y
                        | xcb::XCB_CONFIG_WINDOW_WIDTH
                        | xcb::XCB_CONFIG_WINDOW_HEIGHT
                        | xcb::XCB_CONFIG_WINDOW_STACK_MODE,
                    cfg_vals.as_ptr() as *const c_void,
                );
            }
            let was_mapped = {
                let mut st = self.state.borrow_mut();
                let m = st.mapped;
                st.mapped = true;
                m
            };
            if !was_mapped {
                // SAFETY: `conn` is live and `window` is our owned popup window.
                unsafe { xcb::xcb_map_window(conn, window) };
            }
            self.blit_last_buffer();
            // SAFETY: `conn` is live.
            unsafe { xcb::xcb_flush(conn) };
            true
        }

        pub fn reposition(&self, caret: CaretRect) {
            let (connected, mapped, conn, screen, window, cur_w, cur_h) = {
                let st = self.state.borrow();
                (
                    !st.conn.is_null() && st.window != xcb::XCB_NONE,
                    st.mapped,
                    st.conn,
                    st.screen,
                    st.window,
                    st.cur_w,
                    st.cur_h,
                )
            };
            if !connected || !mapped {
                return;
            }
            let monitors = self.ensure_monitors();
            // SAFETY: `screen` is a non-null screen descriptor owned by live `conn`.
            let (screen_w, screen_h) = unsafe {
                (
                    (*screen).width_in_pixels as i32,
                    (*screen).height_in_pixels as i32,
                )
            };
            let (x, y) = place_popup_rect(caret, cur_w, cur_h, &monitors, screen_w, screen_h);
            let cfg_vals: [u32; 2] = [x as u32, y as u32];
            // SAFETY: `conn` is live and `window` is our owned popup window.
            unsafe {
                xcb::xcb_configure_window(
                    conn,
                    window,
                    xcb::XCB_CONFIG_WINDOW_X | xcb::XCB_CONFIG_WINDOW_Y,
                    cfg_vals.as_ptr() as *const c_void,
                );
                xcb::xcb_flush(conn);
            }
        }

        fn blit_last_buffer(&self) {
            let st = self.state.borrow();
            if st.conn.is_null() || st.window == xcb::XCB_NONE || st.last_buffer.is_empty() {
                return;
            }
            let phys_w = st.last_buffer.phys_width();
            let phys_h = st.last_buffer.phys_height();
            if phys_w <= 0 || phys_h <= 0 || phys_w > u16::MAX as i32 {
                return;
            }
            let phys_w_usize = phys_w as usize;
            let phys_h_usize = phys_h as usize;
            let stride = st.last_buffer.stride() as usize;
            let row_bytes = phys_w_usize * 4;
            if stride < row_bytes {
                return;
            }
            let bands = put_image_row_bands(phys_w_usize, phys_h_usize, st.max_request_len_units);
            if bands.is_empty() {
                return;
            }
            let src = st.last_buffer.argb32();
            if src.len() < phys_h_usize * stride {
                return;
            }
            if stride == row_bytes {
                for &(y, strip_h) in &bands {
                    let strip_bytes = strip_h * row_bytes;
                    // SAFETY: `src` is a validated `RenderedBuffer` slice of at least
                    // `phys_h * stride` bytes and `y + strip_h <= phys_h`.
                    unsafe {
                        xcb::xcb_put_image(
                            st.conn,
                            xcb::XCB_IMAGE_FORMAT_Z_PIXMAP,
                            st.window,
                            st.gc,
                            phys_w as u16,
                            strip_h as u16,
                            0,
                            y as i16,
                            0,
                            st.depth,
                            strip_bytes as u32,
                            src.as_ptr().add(y * stride),
                        );
                    }
                }
            } else {
                let max_strip_h = bands.iter().map(|&(_, h)| h).max().unwrap_or(0);
                let mut packed = vec![0u8; max_strip_h * row_bytes];
                for &(y, strip_h) in &bands {
                    let strip_bytes = strip_h * row_bytes;
                    for row in 0..strip_h {
                        let src_off = (y + row) * stride;
                        let dst_off = row * row_bytes;
                        packed[dst_off..dst_off + row_bytes]
                            .copy_from_slice(&src[src_off..src_off + row_bytes]);
                    }
                    // SAFETY: `packed` holds `strip_bytes` contiguous pixel bytes for this strip.
                    unsafe {
                        xcb::xcb_put_image(
                            st.conn,
                            xcb::XCB_IMAGE_FORMAT_Z_PIXMAP,
                            st.window,
                            st.gc,
                            phys_w as u16,
                            strip_h as u16,
                            0,
                            y as i16,
                            0,
                            st.depth,
                            strip_bytes as u32,
                            packed.as_ptr(),
                        );
                    }
                }
            }
        }

        pub fn hide(&self) {
            let (conn, window) = {
                let mut st = self.state.borrow_mut();
                if st.conn.is_null() || st.window == xcb::XCB_NONE || !st.mapped {
                    return;
                }
                st.mapped = false;
                (st.conn, st.window)
            };
            // SAFETY: `conn` is live and `window` is our owned popup window.
            unsafe {
                xcb::xcb_unmap_window(conn, window);
                xcb::xcb_flush(conn);
            }
        }

        fn dispatch_event(&self, ev: *mut xcb::xcb_generic_event_t) {
            // SAFETY: `ev` is a non-null libxcb event polled from our connection.
            let ty = unsafe { (*ev).response_type & !0x80 };
            let (has_randr, randr_base) = {
                let st = self.state.borrow();
                (st.has_randr, st.randr_event_base)
            };
            if has_randr
                && (ty == randr_base + xcb::XCB_RANDR_SCREEN_CHANGE_NOTIFY
                    || ty == randr_base + xcb::XCB_RANDR_NOTIFY)
            {
                self.state.borrow_mut().monitors_dirty = true;
                return;
            }
            match ty {
                xcb::XCB_EXPOSE => {
                    // SAFETY: Event type `XCB_EXPOSE` matches `xcb_expose_event_t`.
                    let ex = unsafe { &*(ev as *const xcb::xcb_expose_event_t) };
                    let (mapped, conn) = {
                        let st = self.state.borrow();
                        (st.mapped, st.conn)
                    };
                    if ex.count == 0 && mapped {
                        self.blit_last_buffer();
                        // SAFETY: `conn` is live while mapped.
                        unsafe { xcb::xcb_flush(conn) };
                    }
                }
                xcb::XCB_BUTTON_PRESS => {
                    // SAFETY: Event type `XCB_BUTTON_PRESS` matches `xcb_button_press_event_t`.
                    let bp = unsafe { &*(ev as *const xcb::xcb_button_press_event_t) };
                    let cb = self.state.borrow().on_scroll.clone();
                    if let Some(cb) = cb {
                        if bp.detail == 4 {
                            cb(false);
                        } else if bp.detail == 5 {
                            cb(true);
                        }
                    }
                }
                xcb::XCB_BUTTON_RELEASE => {
                    // SAFETY: `XCB_BUTTON_RELEASE` shares wire layout with `xcb_button_press_event_t`.
                    let br = unsafe { &*(ev as *const xcb::xcb_button_press_event_t) };
                    let (cb, scale) = {
                        let st = self.state.borrow();
                        (st.on_click.clone(), st.scale)
                    };
                    if br.detail == 1 {
                        if let Some(cb) = cb {
                            cb((br.event_x as f32) / scale, (br.event_y as f32) / scale);
                        }
                    }
                }
                _ => {}
            }
        }

        fn schedule_drain_queued_events(&self) {
            let mut st = self.state.borrow_mut();
            if self.event.is_null() || st.conn.is_null() {
                return;
            }
            if st.drain_defer.is_null() {
                let mut src = ptr::null_mut();
                // SAFETY: `self.event` is live and `stop()` unrefs `drain_defer`.
                unsafe {
                    sd_event_add_defer(
                        self.event,
                        &mut src,
                        Some(Self::on_drain_defer),
                        (self as *const Self) as *mut c_void,
                    );
                }
                st.drain_defer = src;
            } else {
                // SAFETY: `st.drain_defer` is a live `sd_event_source*`.
                unsafe {
                    sd_event_source_set_enabled(st.drain_defer, SD_EVENT_ONESHOT);
                }
            }
        }

        fn drain_queued_events(&self) {
            loop {
                let conn = self.state.borrow().conn;
                if conn.is_null() {
                    break;
                }
                // SAFETY: `conn` is live; polled events are freed via `libc_sys::free`.
                let ev = unsafe { xcb::xcb_poll_for_queued_event(conn) };
                if ev.is_null() {
                    break;
                }
                self.dispatch_event(ev);
                // SAFETY: `ev` was allocated by libxcb with `malloc`.
                unsafe { libc_sys::free(ev as *mut c_void) };
            }
        }

        fn handle_xcb_events(&self) {
            loop {
                let conn = self.state.borrow().conn;
                if conn.is_null() {
                    break;
                }
                // SAFETY: `conn` is live; polled events are freed via `libc_sys::free`.
                let ev = unsafe { xcb::xcb_poll_for_event(conn) };
                if ev.is_null() {
                    break;
                }
                self.dispatch_event(ev);
                // SAFETY: `ev` was allocated by libxcb with `malloc`.
                unsafe { libc_sys::free(ev as *mut c_void) };
            }
            let conn = self.state.borrow().conn;
            // SAFETY: `conn` is checked non-null before checking error state.
            if !conn.is_null() && unsafe { xcb::xcb_connection_has_error(conn) != 0 } {
                self.stop();
            }
        }

        unsafe extern "C" fn on_xcb_io(
            _: *mut sd_event_source,
            _: c_int,
            revents: u32,
            userdata: *mut c_void,
        ) -> c_int {
            let this = &*(userdata as *const Self);
            if (revents & (libc_sys::EPOLLHUP | libc_sys::EPOLLERR)) != 0 {
                this.stop();
                return 0;
            }
            this.handle_xcb_events();
            0
        }

        unsafe extern "C" fn on_drain_defer(
            _: *mut sd_event_source,
            userdata: *mut c_void,
        ) -> c_int {
            let this = &*(userdata as *const Self);
            this.drain_queued_events();
            let conn = this.state.borrow().conn;
            if !conn.is_null() && xcb::xcb_connection_has_error(conn) != 0 {
                this.stop();
            }
            0
        }
    }

    impl Drop for X11Popup {
        fn drop(&mut self) {
            self.stop();
        }
    }
}

#[cfg(has_system_libs)]
pub use live::X11Popup;
