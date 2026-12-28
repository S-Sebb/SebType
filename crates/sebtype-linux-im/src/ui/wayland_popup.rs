// SebType Apache-2.0 Wayland overlay popup surface (zwp_input_panel_surface_v1 + wl_shm + fractional scale).
// Written from scratch for SebType. Apache-2.0, SebType.
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr;
use std::rc::Rc;

use crate::ffi::libc_sys;
use crate::ffi::wayland::{
    self as wl, wl_buffer, wl_buffer_listener, wl_compositor, wl_display, wl_fixed_t, wl_output,
    wl_pointer, wl_pointer_listener, wl_proxy, wl_seat, wl_shm, wl_surface, wl_surface_listener,
    wp_fractional_scale_manager_v1, wp_fractional_scale_v1, wp_fractional_scale_v1_listener,
    wp_viewport, wp_viewporter, zwp_input_panel_surface_v1, zwp_input_panel_v1,
};
use crate::ui::candidate_renderer::RenderedBuffer;

const AXIS_STEP_THRESHOLD: f64 = 15.0;
const POPUP_MARGIN_LOGICAL: f32 = 24.0;
const MIN_MAX_WIDTH_LOGICAL: f32 = 240.0;
const DEFAULT_MONITOR_WIDTH_PX: f32 = 1920.0;
const MAX_BUFFER_SLOTS: usize = 4;

struct BufferSlot {
    buffer: *mut wl_buffer,
    data: *mut c_void,
    byte_size: usize,
    width: i32,
    height: i32,
    stride: i32,
    busy: bool,
}

impl Default for BufferSlot {
    fn default() -> Self {
        Self {
            buffer: ptr::null_mut(),
            data: ptr::null_mut(),
            byte_size: 0,
            width: 0,
            height: 0,
            stride: 0,
            busy: false,
        }
    }
}

struct WaylandPopupState {
    display: *mut wl_display,
    shm: *mut wl_shm,
    seat: *mut wl_seat,

    surface: *mut wl_surface,
    panel_surface: *mut zwp_input_panel_surface_v1,
    viewport: *mut wp_viewport,
    fractional_scale: *mut wp_fractional_scale_v1,
    pointer: *mut wl_pointer,

    buffers: Vec<BufferSlot>,
    next_slot: usize,
    pending_frame: Option<RenderedBuffer>,
    mapped: bool,
    has_fractional_scale: bool,
    scale: f32,

    pointer_on_surface: bool,
    pointer_x: f32,
    pointer_y: f32,
    axis_accum: f64,
    axis120_accum: i32,
    got_axis120_this_frame: bool,

    output_widths: HashMap<usize, f32>,
    entered_outputs: Vec<usize>,

    on_click: Option<Rc<dyn Fn(f32, f32)>>,
    on_scroll: Option<Rc<dyn Fn(bool)>>,
    on_scale_changed: Option<Rc<dyn Fn(f32)>>,
}

pub struct WaylandPopup {
    state: RefCell<WaylandPopupState>,
}

static BUFFER_LISTENER: wl_buffer_listener = wl_buffer_listener {
    release: WaylandPopup::on_buffer_release,
};

static SURFACE_LISTENER: wl_surface_listener = wl_surface_listener {
    enter: WaylandPopup::on_surface_enter,
    leave: WaylandPopup::on_surface_leave,
    preferred_buffer_scale: WaylandPopup::on_surface_preferred_scale,
    preferred_buffer_transform: WaylandPopup::on_surface_preferred_transform,
};

static FRACTIONAL_SCALE_LISTENER: wp_fractional_scale_v1_listener =
    wp_fractional_scale_v1_listener {
        preferred_scale: WaylandPopup::on_fractional_scale,
    };

static POINTER_LISTENER: wl_pointer_listener = wl_pointer_listener {
    enter: WaylandPopup::on_pointer_enter,
    leave: WaylandPopup::on_pointer_leave,
    motion: WaylandPopup::on_pointer_motion,
    button: WaylandPopup::on_pointer_button,
    axis: WaylandPopup::on_pointer_axis,
    frame: WaylandPopup::on_pointer_frame,
    axis_source: WaylandPopup::on_pointer_axis_source,
    axis_stop: WaylandPopup::on_pointer_axis_stop,
    axis_discrete: WaylandPopup::on_pointer_axis_discrete,
    axis_value120: WaylandPopup::on_pointer_axis_value120,
    axis_relative_direction: WaylandPopup::on_pointer_axis_relative_dir,
    warp: WaylandPopup::on_pointer_warp,
};

impl WaylandPopup {
    pub(crate) fn new(
        display: *mut wl_display,
        compositor: *mut wl_compositor,
        shm: *mut wl_shm,
        input_panel: *mut zwp_input_panel_v1,
        viewporter: *mut wp_viewporter,
        fractional_scale_mgr: *mut wp_fractional_scale_manager_v1,
    ) -> Rc<Self> {
        let popup = Rc::new(Self {
            state: RefCell::new(WaylandPopupState {
                display,
                shm,
                seat: ptr::null_mut(),
                surface: ptr::null_mut(),
                panel_surface: ptr::null_mut(),
                viewport: ptr::null_mut(),
                fractional_scale: ptr::null_mut(),
                pointer: ptr::null_mut(),
                buffers: Vec::with_capacity(2),
                next_slot: 0,
                pending_frame: None,
                mapped: false,
                has_fractional_scale: false,
                scale: 1.0,
                pointer_on_surface: false,
                pointer_x: 0.0,
                pointer_y: 0.0,
                axis_accum: 0.0,
                axis120_accum: 0,
                got_axis120_this_frame: false,
                output_widths: HashMap::new(),
                entered_outputs: Vec::new(),
                on_click: None,
                on_scroll: None,
                on_scale_changed: None,
            }),
        });

        if display.is_null() || compositor.is_null() || shm.is_null() || input_panel.is_null() {
            return popup;
        }

        let userdata = Rc::as_ptr(&popup) as *mut c_void;
        {
            let mut st = popup.state.borrow_mut();

            // SAFETY: All Wayland globals passed to `new` are live; `Drop` destroys every created
            // proxy before `popup` is freed.
            unsafe {
                let surface = wl::wl_compositor_create_surface(compositor);
                if surface.is_null() {
                    drop(st);
                    return popup;
                }
                st.surface = surface;
                wl::wl_proxy_add_listener(
                    surface as *mut wl_proxy,
                    (&raw const SURFACE_LISTENER) as *const *const c_void,
                    userdata,
                );

                let panel_surface =
                    wl::zwp_input_panel_v1_get_input_panel_surface(input_panel, surface);
                if !panel_surface.is_null() {
                    wl::zwp_input_panel_surface_v1_set_overlay_panel(panel_surface);
                    st.panel_surface = panel_surface;
                }
            }
        }
        popup.attach_scaling_managers(viewporter, fractional_scale_mgr);
        popup
    }

    pub(crate) fn attach_scaling_managers(
        self: &Rc<Self>,
        viewporter: *mut wp_viewporter,
        fractional_scale_mgr: *mut wp_fractional_scale_manager_v1,
    ) {
        let mut st = self.state.borrow_mut();
        if st.surface.is_null() {
            return;
        }
        let surface = st.surface;
        let userdata = Rc::as_ptr(self) as *mut c_void;
        let mut attached = false;
        // SAFETY: Any non-null manager passed here is live; `detach_scaling_managers` and `Drop`
        // destroy every created proxy before `self` or the manager is freed.
        unsafe {
            if !viewporter.is_null() && st.viewport.is_null() {
                let vp = wl::wp_viewporter_get_viewport(viewporter, surface);
                if !vp.is_null() {
                    st.viewport = vp;
                    attached = true;
                }
            }
            if !fractional_scale_mgr.is_null() && st.fractional_scale.is_null() {
                let fs = wl::wp_fractional_scale_manager_v1_get_fractional_scale(
                    fractional_scale_mgr,
                    surface,
                );
                if !fs.is_null() {
                    wl::wl_proxy_add_listener(
                        fs as *mut wl_proxy,
                        (&raw const FRACTIONAL_SCALE_LISTENER) as *const *const c_void,
                        userdata,
                    );
                    st.fractional_scale = fs;
                    attached = true;
                }
            }
            if attached && !st.display.is_null() {
                wl::wl_display_flush(st.display);
            }
        }
    }

    pub(crate) fn detach_scaling_managers(
        &self,
        detach_viewporter: bool,
        detach_fractional_scale: bool,
    ) {
        let mut st = self.state.borrow_mut();
        // SAFETY: `st.viewport` and `st.fractional_scale` are owned Wayland proxies destroyed once.
        unsafe {
            if detach_viewporter && !st.viewport.is_null() {
                wl::wp_viewport_destroy(st.viewport);
                st.viewport = ptr::null_mut();
            }
            if detach_fractional_scale && !st.fractional_scale.is_null() {
                wl::wp_fractional_scale_v1_destroy(st.fractional_scale);
                st.fractional_scale = ptr::null_mut();
                st.has_fractional_scale = false;
            }
        }
    }

    pub fn set_seat_pointer_capable(self: &Rc<Self>, seat: *mut wl_seat, has_pointer: bool) {
        if !has_pointer || seat.is_null() {
            self.state.borrow_mut().seat = seat;
            self.destroy_pointer();
            return;
        }
        if !self.is_ready() {
            return;
        }
        let needs_rebind = {
            let st = self.state.borrow();
            !st.pointer.is_null() && st.seat != seat
        };
        if needs_rebind {
            self.destroy_pointer();
        }
        self.state.borrow_mut().seat = seat;
        self.bind_pointer(Rc::as_ptr(self) as *mut c_void);
    }

    pub fn is_ready(&self) -> bool {
        let st = self.state.borrow();
        !st.surface.is_null() && !st.panel_surface.is_null()
    }

    pub fn is_mapped(&self) -> bool {
        self.state.borrow().mapped
    }

    pub fn scale(&self) -> f32 {
        self.state.borrow().scale
    }

    pub fn set_output_logical_width(&self, output: *mut wl_output, logical_width: f32) {
        if output.is_null() || logical_width <= 0.0 {
            return;
        }
        self.state
            .borrow_mut()
            .output_widths
            .insert(output as usize, logical_width);
    }

    pub fn remove_output(&self, output: *mut wl_output) {
        let key = output as usize;
        let mut st = self.state.borrow_mut();
        st.output_widths.remove(&key);
        st.entered_outputs.retain(|&o| o != key);
    }

    pub fn max_logical_width(&self) -> f32 {
        let st = self.state.borrow();
        let mut best = 0.0f32;
        for &out in &st.entered_outputs {
            if let Some(&w) = st.output_widths.get(&out) {
                if w > 0.0 {
                    best = if best == 0.0 { w } else { best.min(w) };
                }
            }
        }
        if best == 0.0 {
            for &w in st.output_widths.values() {
                if w > 0.0 {
                    best = if best == 0.0 { w } else { best.min(w) };
                }
            }
        }
        if best == 0.0 {
            best = DEFAULT_MONITOR_WIDTH_PX / st.scale.max(1.0);
        }
        (best - POPUP_MARGIN_LOGICAL).max(MIN_MAX_WIDTH_LOGICAL)
    }

    pub fn set_click_callback(&self, cb: Option<Rc<dyn Fn(f32, f32)>>) {
        self.state.borrow_mut().on_click = cb;
    }

    pub fn set_scroll_callback(&self, cb: Option<Rc<dyn Fn(bool)>>) {
        self.state.borrow_mut().on_scroll = cb;
    }

    pub fn set_scale_callback(&self, cb: Option<Rc<dyn Fn(f32)>>) {
        self.state.borrow_mut().on_scale_changed = cb;
    }

    fn ensure_slot(
        shm: *mut wl_shm,
        userdata: *mut c_void,
        slot: &mut BufferSlot,
        width: i32,
        height: i32,
    ) -> bool {
        if width <= 0 || height <= 0 {
            return false;
        }
        if !slot.buffer.is_null() && slot.width == width && slot.height == height {
            return true;
        }
        Self::destroy_slot(slot);

        let Some(stride_usize) = (width as usize).checked_mul(4) else {
            return false;
        };
        let Ok(stride) = i32::try_from(stride_usize) else {
            return false;
        };
        let Some(byte_size) = stride_usize.checked_mul(height as usize) else {
            return false;
        };
        let Ok(pool_size) = i32::try_from(byte_size) else {
            return false;
        };
        // SAFETY: Allocates an anonymous shm `memfd`, maps it read-write for `byte_size` bytes,
        // and creates a `wl_buffer` backed by it; `destroy_slot` destroys the buffer and unmaps.
        unsafe {
            let fd = libc_sys::memfd_create(c"sebtype-popup".as_ptr(), libc_sys::MFD_CLOEXEC);
            if fd < 0 {
                return false;
            }
            if libc_sys::ftruncate(fd, byte_size as libc_sys::off_t) < 0 {
                libc_sys::close(fd);
                return false;
            }
            let mapped = libc_sys::mmap(
                ptr::null_mut(),
                byte_size,
                libc_sys::PROT_READ | libc_sys::PROT_WRITE,
                libc_sys::MAP_SHARED,
                fd,
                0,
            );
            if mapped == libc_sys::MAP_FAILED {
                libc_sys::close(fd);
                return false;
            }

            let pool = wl::wl_shm_create_pool(shm, fd, pool_size);
            libc_sys::close(fd);
            if pool.is_null() {
                libc_sys::munmap(mapped, byte_size);
                return false;
            }

            let buf = wl::wl_shm_pool_create_buffer(
                pool,
                0,
                width,
                height,
                stride,
                wl::WL_SHM_FORMAT_ARGB8888,
            );
            wl::wl_shm_pool_destroy(pool);
            if buf.is_null() {
                libc_sys::munmap(mapped, byte_size);
                return false;
            }

            slot.busy = false;
            wl::wl_proxy_add_listener(
                buf as *mut wl_proxy,
                (&raw const BUFFER_LISTENER) as *const *const c_void,
                userdata,
            );

            slot.buffer = buf;
            slot.data = mapped;
            slot.byte_size = byte_size;
            slot.width = width;
            slot.height = height;
            slot.stride = stride;
        }
        true
    }

    fn destroy_slot(slot: &mut BufferSlot) {
        // SAFETY: `slot.buffer` and `slot.data` (length `slot.byte_size`) are owned by `slot`.
        unsafe {
            if !slot.buffer.is_null() {
                wl::wl_buffer_destroy(slot.buffer);
                slot.buffer = ptr::null_mut();
            }
            if !slot.data.is_null() {
                libc_sys::munmap(slot.data, slot.byte_size);
                slot.data = ptr::null_mut();
            }
        }
        slot.byte_size = 0;
        slot.width = 0;
        slot.height = 0;
        slot.stride = 0;
        slot.busy = false;
    }

    pub fn present(&self, buffer: &RenderedBuffer) -> bool {
        if !self.is_ready() || buffer.is_empty() {
            return false;
        }
        let phys_w = buffer.phys_width();
        let phys_h = buffer.phys_height();
        let userdata = (self as *const Self) as *mut c_void;
        let mut st = self.state.borrow_mut();
        let len = st.buffers.len();
        let start = if len > 0 { st.next_slot % len } else { 0 };
        // Prefer an idle slot with matching dimensions to avoid SHM reallocation, then any idle
        // slot, and finally grow up to MAX_BUFFER_SLOTS so a busy wl_buffer is never destroyed or
        // unmapped while still held by the compositor. If all slots are busy, retain only the
        // latest skipped frame so `on_buffer_release` presents it as soon as a slot frees up.
        let chosen = (0..len)
            .map(|off| (start + off) % len)
            .find(|&i| {
                let s = &st.buffers[i];
                !s.busy && !s.buffer.is_null() && s.width == phys_w && s.height == phys_h
            })
            .or_else(|| {
                (0..len)
                    .map(|off| (start + off) % len)
                    .find(|&i| !st.buffers[i].busy)
            });
        let idx = match chosen {
            Some(i) => i,
            None if len < MAX_BUFFER_SLOTS => {
                st.buffers.push(BufferSlot::default());
                len
            }
            None => {
                st.pending_frame = Some(buffer.clone());
                return false;
            }
        };
        let shm = st.shm;
        debug_assert!(!st.buffers[idx].busy);
        if !Self::ensure_slot(shm, userdata, &mut st.buffers[idx], phys_w, phys_h) {
            return false;
        }
        st.pending_frame = None;

        let copy_bytes = st.buffers[idx].stride.min(buffer.stride()) as usize;
        let dst_stride = st.buffers[idx].stride as usize;
        let src_stride = buffer.stride() as usize;
        let src_bytes = buffer.argb32();
        let dst = st.buffers[idx].data as *mut u8;
        // SAFETY: `dst` points to a `byte_size` shm mapping where `byte_size >= height * dst_stride`,
        // `copy_bytes <= dst_stride`, and `src_row` does not overlap `dst`.
        unsafe {
            for y in 0..(phys_h as usize) {
                let src_row = &src_bytes[y * src_stride..y * src_stride + copy_bytes];
                ptr::copy_nonoverlapping(src_row.as_ptr(), dst.add(y * dst_stride), copy_bytes);
            }
        }

        st.buffers[idx].busy = true;
        st.next_slot = (idx + 1) % st.buffers.len();

        let wl_buf = st.buffers[idx].buffer;
        let surface = st.surface;
        let viewport = st.viewport;
        let display = st.display;

        // SAFETY: `surface`, `wl_buf`, `display`, and optional `viewport` are live Wayland proxies.
        unsafe {
            wl::wl_surface_attach(surface, wl_buf, 0, 0);
            if !viewport.is_null() {
                wl::wl_surface_set_buffer_scale(surface, 1);
                wl::wp_viewport_set_destination(
                    viewport,
                    buffer.logical_width(),
                    buffer.logical_height(),
                );
            } else {
                wl::wl_surface_set_buffer_scale(surface, (buffer.scale().round() as i32).max(1));
            }
            wl::wl_surface_damage_buffer(surface, 0, 0, buffer.phys_width(), buffer.phys_height());
            wl::wl_surface_commit(surface);
            wl::wl_display_flush(display);
        }
        st.mapped = true;
        true
    }

    /// Unmaps the surface (attach nullptr + commit) while keeping surface & fractional scale alive (KDE Bug #527079).
    pub fn hide(&self) {
        let mut st = self.state.borrow_mut();
        st.pending_frame = None;
        if !st.mapped || st.surface.is_null() || st.display.is_null() {
            return;
        }
        // SAFETY: `st.surface` and `st.display` are live Wayland handles.
        unsafe {
            wl::wl_surface_attach(st.surface, ptr::null_mut(), 0, 0);
            wl::wl_surface_commit(st.surface);
            wl::wl_display_flush(st.display);
        }
        st.mapped = false;
        st.pointer_on_surface = false;
        st.axis_accum = 0.0;
        st.axis120_accum = 0;
    }

    fn bind_pointer(&self, userdata: *mut c_void) {
        let mut st = self.state.borrow_mut();
        if !st.pointer.is_null() || st.seat.is_null() {
            return;
        }
        // SAFETY: `st.seat` is live and `destroy_pointer` releases `st.pointer` on drop.
        unsafe {
            let p = wl::wl_seat_get_pointer(st.seat);
            if p.is_null() {
                return;
            }
            wl::wl_proxy_add_listener(
                p as *mut wl_proxy,
                (&raw const POINTER_LISTENER) as *const *const c_void,
                userdata,
            );
            st.pointer = p;
        }
    }

    fn destroy_pointer(&self) {
        let mut st = self.state.borrow_mut();
        if st.pointer.is_null() {
            return;
        }
        let p = st.pointer;
        st.pointer = ptr::null_mut();
        st.pointer_on_surface = false;
        // SAFETY: `p` is an owned `wl_pointer*` released according to its protocol version.
        unsafe {
            if wl::wl_proxy_get_version(p as *mut wl_proxy) >= wl::WL_POINTER_RELEASE_SINCE_VERSION
            {
                wl::wl_pointer_release(p);
            } else {
                wl::wl_proxy_destroy(p as *mut wl_proxy);
            }
        }
    }

    unsafe extern "C" fn on_buffer_release(data: *mut c_void, buf: *mut wl_buffer) {
        let this = &*(data as *const Self);
        let pending = {
            let mut st = this.state.borrow_mut();
            if let Some(slot) = st.buffers.iter_mut().find(|s| s.buffer == buf) {
                slot.busy = false;
            }
            st.pending_frame.take()
        };
        if let Some(frame) = pending {
            this.present(&frame);
        }
    }

    unsafe extern "C" fn on_surface_enter(
        data: *mut c_void,
        _surf: *mut wl_surface,
        out: *mut wl_output,
    ) {
        if out.is_null() {
            return;
        }
        let this = &*(data as *const Self);
        let key = out as usize;
        let mut st = this.state.borrow_mut();
        if !st.entered_outputs.contains(&key) {
            st.entered_outputs.push(key);
        }
    }

    unsafe extern "C" fn on_surface_leave(
        data: *mut c_void,
        _surf: *mut wl_surface,
        out: *mut wl_output,
    ) {
        let this = &*(data as *const Self);
        let key = out as usize;
        this.state
            .borrow_mut()
            .entered_outputs
            .retain(|&o| o != key);
    }

    unsafe extern "C" fn on_surface_preferred_scale(
        data: *mut c_void,
        _surf: *mut wl_surface,
        factor: i32,
    ) {
        let this = &*(data as *const Self);
        if factor <= 0 {
            return;
        }
        let cb_opt = {
            let mut st = this.state.borrow_mut();
            if st.has_fractional_scale {
                return;
            }
            let next = (factor as f32).clamp(1.0, 4.0);
            if (next - st.scale).abs() > 1e-3 {
                st.scale = next;
                if st.mapped {
                    st.on_scale_changed.clone().map(|cb| (cb, next))
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some((cb, s)) = cb_opt {
            cb(s);
        }
    }

    unsafe extern "C" fn on_surface_preferred_transform(
        _data: *mut c_void,
        _surf: *mut wl_surface,
        _transform: u32,
    ) {
    }

    unsafe extern "C" fn on_fractional_scale(
        data: *mut c_void,
        _fs: *mut wp_fractional_scale_v1,
        scale120: u32,
    ) {
        if scale120 == 0 {
            return;
        }
        let this = &*(data as *const Self);
        let cb_opt = {
            let mut st = this.state.borrow_mut();
            st.has_fractional_scale = true;
            let next = ((scale120 as f32) / 120.0).clamp(0.5, 4.0);
            if (next - st.scale).abs() > 1e-3 {
                st.scale = next;
                if st.mapped {
                    st.on_scale_changed.clone().map(|cb| (cb, next))
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some((cb, s)) = cb_opt {
            cb(s);
        }
    }

    unsafe extern "C" fn on_pointer_enter(
        data: *mut c_void,
        _ptr: *mut wl_pointer,
        _serial: u32,
        surf: *mut wl_surface,
        sx: wl_fixed_t,
        sy: wl_fixed_t,
    ) {
        let this = &*(data as *const Self);
        let mut st = this.state.borrow_mut();
        st.pointer_on_surface = surf == st.surface;
        if st.pointer_on_surface {
            st.pointer_x = wl::wl_fixed_to_double(sx) as f32;
            st.pointer_y = wl::wl_fixed_to_double(sy) as f32;
        }
    }

    unsafe extern "C" fn on_pointer_leave(
        data: *mut c_void,
        _ptr: *mut wl_pointer,
        _serial: u32,
        surf: *mut wl_surface,
    ) {
        let this = &*(data as *const Self);
        let mut st = this.state.borrow_mut();
        if surf == st.surface {
            st.pointer_on_surface = false;
            st.axis_accum = 0.0;
            st.axis120_accum = 0;
        }
    }

    unsafe extern "C" fn on_pointer_motion(
        data: *mut c_void,
        _ptr: *mut wl_pointer,
        _time: u32,
        sx: wl_fixed_t,
        sy: wl_fixed_t,
    ) {
        let this = &*(data as *const Self);
        let mut st = this.state.borrow_mut();
        if !st.pointer_on_surface {
            return;
        }
        st.pointer_x = wl::wl_fixed_to_double(sx) as f32;
        st.pointer_y = wl::wl_fixed_to_double(sy) as f32;
    }

    unsafe extern "C" fn on_pointer_button(
        data: *mut c_void,
        _ptr: *mut wl_pointer,
        _serial: u32,
        _time: u32,
        button: u32,
        state: u32,
    ) {
        let this = &*(data as *const Self);
        let click = {
            let st = this.state.borrow();
            if st.pointer_on_surface
                && st.mapped
                && button == libc_sys::BTN_LEFT
                && state == wl::WL_POINTER_BUTTON_STATE_RELEASED
            {
                st.on_click
                    .clone()
                    .map(|cb| (cb, st.pointer_x, st.pointer_y))
            } else {
                None
            }
        };
        if let Some((cb, x, y)) = click {
            cb(x, y);
        }
    }

    unsafe extern "C" fn on_pointer_axis(
        data: *mut c_void,
        _ptr: *mut wl_pointer,
        _time: u32,
        axis: u32,
        value: wl_fixed_t,
    ) {
        let this = &*(data as *const Self);
        let (cb_opt, steps) = {
            let mut st = this.state.borrow_mut();
            if !st.pointer_on_surface
                || !st.mapped
                || axis != wl::WL_POINTER_AXIS_VERTICAL_SCROLL
                || st.got_axis120_this_frame
            {
                return;
            }
            st.axis_accum += wl::wl_fixed_to_double(value);
            let mut steps = Vec::new();
            while st.axis_accum >= AXIS_STEP_THRESHOLD {
                st.axis_accum -= AXIS_STEP_THRESHOLD;
                steps.push(true);
            }
            while st.axis_accum <= -AXIS_STEP_THRESHOLD {
                st.axis_accum += AXIS_STEP_THRESHOLD;
                steps.push(false);
            }
            (st.on_scroll.clone(), steps)
        };
        if let Some(cb) = cb_opt {
            for next_page in steps {
                cb(next_page);
            }
        }
    }

    unsafe extern "C" fn on_pointer_frame(data: *mut c_void, _ptr: *mut wl_pointer) {
        let this = &*(data as *const Self);
        this.state.borrow_mut().got_axis120_this_frame = false;
    }

    unsafe extern "C" fn on_pointer_axis_source(
        _data: *mut c_void,
        _ptr: *mut wl_pointer,
        _source: u32,
    ) {
    }

    unsafe extern "C" fn on_pointer_axis_stop(
        _data: *mut c_void,
        _ptr: *mut wl_pointer,
        _time: u32,
        _axis: u32,
    ) {
    }

    unsafe extern "C" fn on_pointer_axis_discrete(
        _data: *mut c_void,
        _ptr: *mut wl_pointer,
        _axis: u32,
        _discrete: i32,
    ) {
    }

    unsafe extern "C" fn on_pointer_axis_value120(
        data: *mut c_void,
        _ptr: *mut wl_pointer,
        axis: u32,
        value120: i32,
    ) {
        let this = &*(data as *const Self);
        let (cb_opt, steps) = {
            let mut st = this.state.borrow_mut();
            if !st.pointer_on_surface || !st.mapped || axis != wl::WL_POINTER_AXIS_VERTICAL_SCROLL {
                return;
            }
            st.got_axis120_this_frame = true;
            st.axis_accum = 0.0;
            st.axis120_accum += value120;
            let mut steps = Vec::new();
            while st.axis120_accum >= 120 {
                st.axis120_accum -= 120;
                steps.push(true);
            }
            while st.axis120_accum <= -120 {
                st.axis120_accum += 120;
                steps.push(false);
            }
            (st.on_scroll.clone(), steps)
        };
        if let Some(cb) = cb_opt {
            for next_page in steps {
                cb(next_page);
            }
        }
    }

    unsafe extern "C" fn on_pointer_axis_relative_dir(
        _data: *mut c_void,
        _ptr: *mut wl_pointer,
        _axis: u32,
        _dir: u32,
    ) {
    }

    unsafe extern "C" fn on_pointer_warp(
        data: *mut c_void,
        _ptr: *mut wl_pointer,
        sx: wl_fixed_t,
        sy: wl_fixed_t,
    ) {
        let this = &*(data as *const Self);
        let mut st = this.state.borrow_mut();
        if !st.pointer_on_surface {
            return;
        }
        st.pointer_x = wl::wl_fixed_to_double(sx) as f32;
        st.pointer_y = wl::wl_fixed_to_double(sy) as f32;
    }
}

impl Drop for WaylandPopup {
    fn drop(&mut self) {
        self.hide();
        self.destroy_pointer();
        let mut st = self.state.borrow_mut();
        st.pending_frame = None;
        for slot in &mut st.buffers {
            Self::destroy_slot(slot);
        }
        st.buffers.clear();
        // SAFETY: Each non-null Wayland proxy is owned by `self` and destroyed once in reverse order.
        unsafe {
            if !st.fractional_scale.is_null() {
                wl::wp_fractional_scale_v1_destroy(st.fractional_scale);
                st.fractional_scale = ptr::null_mut();
            }
            if !st.viewport.is_null() {
                wl::wp_viewport_destroy(st.viewport);
                st.viewport = ptr::null_mut();
            }
            if !st.panel_surface.is_null() {
                wl::wl_proxy_destroy(st.panel_surface as *mut wl_proxy);
                st.panel_surface = ptr::null_mut();
            }
            if !st.surface.is_null() {
                wl::wl_surface_destroy(st.surface);
                st.surface = ptr::null_mut();
            }
        }
    }
}
