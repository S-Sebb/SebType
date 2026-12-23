// Thin FFI bindings for libwayland-client + pure-Rust protocol interface tables
// (input-method-unstable-v1, viewporter, fractional-scale-v1, plasma-window-management).
// Apache-2.0, SebType.
// Low-level C Wayland protocol marshaling wrappers; callers pass valid wl_proxy handles.
#![allow(dead_code, non_camel_case_types, clippy::missing_safety_doc)]

use std::ffi::{c_char, c_int, c_void};
use std::mem::size_of;
use std::ptr;

pub type wl_fixed_t = i32;

pub fn wl_fixed_to_double(f: wl_fixed_t) -> f64 {
    (f as f64) / 256.0
}

#[repr(C)]
pub struct wl_display {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wl_proxy {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wl_registry {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wl_callback {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wl_compositor {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wl_shm {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wl_shm_pool {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wl_buffer {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wl_surface {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wl_seat {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wl_pointer {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wl_keyboard {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wl_output {
    _private: [u8; 0],
}
#[repr(C)]
pub struct zwp_input_method_v1 {
    _private: [u8; 0],
}
#[repr(C)]
pub struct zwp_input_method_context_v1 {
    _private: [u8; 0],
}
#[repr(C)]
pub struct zwp_input_panel_v1 {
    _private: [u8; 0],
}
#[repr(C)]
pub struct zwp_input_panel_surface_v1 {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wp_viewporter {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wp_viewport {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wp_fractional_scale_manager_v1 {
    _private: [u8; 0],
}
#[repr(C)]
pub struct wp_fractional_scale_v1 {
    _private: [u8; 0],
}
#[repr(C)]
pub struct org_kde_plasma_window_management {
    _private: [u8; 0],
}
#[repr(C)]
pub struct org_kde_plasma_window {
    _private: [u8; 0],
}

#[repr(C)]
pub struct wl_array {
    pub size: usize,
    pub alloc: usize,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct wl_message {
    pub name: *const c_char,
    pub signature: *const c_char,
    pub types: *const *const wl_interface,
}
// SAFETY: `wl_message` descriptors are immutable static metadata tables read by libwayland.
unsafe impl Sync for wl_message {}

#[repr(C)]
pub struct wl_interface {
    pub name: *const c_char,
    pub version: c_int,
    pub method_count: c_int,
    pub methods: *const wl_message,
    pub event_count: c_int,
    pub events: *const wl_message,
}
// SAFETY: `wl_interface` descriptors are immutable static metadata tables read by libwayland.
unsafe impl Sync for wl_interface {}

#[repr(transparent)]
pub struct InterfacePtr(pub *const wl_interface);
// SAFETY: `InterfacePtr` only wraps static `wl_interface` table pointers (or null).
unsafe impl Sync for InterfacePtr {}

const fn types_at(table: &'static [InterfacePtr], offset: usize) -> *const *const wl_interface {
    assert!(offset < table.len());
    // SAFETY: `offset < table.len()` is checked at compile time and `InterfacePtr` is `repr(transparent)`
    // over `*const wl_interface`.
    unsafe { (table.as_ptr() as *const *const wl_interface).add(offset) }
}

const _: () = {
    assert!(size_of::<wl_interface>() == 40);
    assert!(size_of::<wl_message>() == 24);
    assert!(size_of::<wl_array>() == 24);
};

pub const WL_MARSHAL_FLAG_DESTROY: u32 = 1;

pub const WL_SHM_FORMAT_ARGB8888: u32 = 0;
pub const WL_SEAT_CAPABILITY_POINTER: u32 = 1;
pub const WL_POINTER_RELEASE_SINCE_VERSION: u32 = 3;
pub const WL_POINTER_BUTTON_STATE_RELEASED: u32 = 0;
pub const WL_POINTER_AXIS_VERTICAL_SCROLL: u32 = 0;
pub const WL_KEYBOARD_REPEAT_INFO_SINCE_VERSION: u32 = 4;
pub const WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1: u32 = 1;
pub const WL_OUTPUT_RELEASE_SINCE_VERSION: u32 = 3;
pub const WL_OUTPUT_MODE_CURRENT: u32 = 1;
pub const WL_OUTPUT_TRANSFORM_NORMAL: i32 = 0;
pub const WL_OUTPUT_TRANSFORM_90: i32 = 1;
pub const WL_OUTPUT_TRANSFORM_180: i32 = 2;
pub const WL_OUTPUT_TRANSFORM_270: i32 = 3;
pub const WL_OUTPUT_TRANSFORM_FLIPPED_90: i32 = 5;
pub const WL_OUTPUT_TRANSFORM_FLIPPED_270: i32 = 7;

pub const ORG_KDE_PLASMA_WINDOW_MANAGEMENT_STATE_ACTIVE: u32 = 1 << 0;

extern "C" {
    pub static wl_callback_interface: wl_interface;
    pub static wl_registry_interface: wl_interface;
    pub static wl_compositor_interface: wl_interface;
    pub static wl_shm_interface: wl_interface;
    pub static wl_shm_pool_interface: wl_interface;
    pub static wl_buffer_interface: wl_interface;
    pub static wl_surface_interface: wl_interface;
    pub static wl_seat_interface: wl_interface;
    pub static wl_pointer_interface: wl_interface;
    pub static wl_keyboard_interface: wl_interface;
    pub static wl_output_interface: wl_interface;

    pub fn wl_display_connect(name: *const c_char) -> *mut wl_display;
    pub fn wl_display_connect_to_fd(fd: c_int) -> *mut wl_display;
    pub fn wl_display_disconnect(display: *mut wl_display);
    pub fn wl_display_get_fd(display: *mut wl_display) -> c_int;
    pub fn wl_display_get_error(display: *mut wl_display) -> c_int;
    pub fn wl_display_roundtrip(display: *mut wl_display) -> c_int;
    pub fn wl_display_dispatch_pending(display: *mut wl_display) -> c_int;
    pub fn wl_display_prepare_read(display: *mut wl_display) -> c_int;
    pub fn wl_display_cancel_read(display: *mut wl_display);
    pub fn wl_display_read_events(display: *mut wl_display) -> c_int;
    pub fn wl_display_flush(display: *mut wl_display) -> c_int;

    pub fn wl_proxy_marshal_flags(
        proxy: *mut wl_proxy,
        opcode: u32,
        interface: *const wl_interface,
        version: u32,
        flags: u32,
        ...
    ) -> *mut wl_proxy;
    pub fn wl_proxy_add_listener(
        proxy: *mut wl_proxy,
        implementation: *const *const c_void,
        data: *mut c_void,
    ) -> c_int;
    pub fn wl_proxy_destroy(proxy: *mut wl_proxy);
    pub fn wl_proxy_get_version(proxy: *mut wl_proxy) -> u32;
}

// --- Pure-Rust protocol interface tables (exact match to Fedora 44 wayland-scanner output) ---

// 1. input-method-unstable-v1
static INPUT_METHOD_V1_TYPES: [InterfacePtr; 12] = [
    InterfacePtr(ptr::null()),
    InterfacePtr(ptr::null()),
    InterfacePtr(ptr::null()),
    InterfacePtr(ptr::null()),
    InterfacePtr(ptr::null()),
    InterfacePtr(&raw const wl_keyboard_interface),
    InterfacePtr(&raw const ZWP_INPUT_METHOD_CONTEXT_V1_INTERFACE),
    InterfacePtr(&raw const ZWP_INPUT_METHOD_CONTEXT_V1_INTERFACE),
    InterfacePtr(&raw const ZWP_INPUT_PANEL_SURFACE_V1_INTERFACE),
    InterfacePtr(&raw const wl_surface_interface),
    InterfacePtr(&raw const wl_output_interface),
    InterfacePtr(ptr::null()),
];

const fn msg(
    name: &'static [u8],
    sig: &'static [u8],
    types: *const *const wl_interface,
) -> wl_message {
    wl_message {
        name: name.as_ptr() as *const c_char,
        signature: sig.as_ptr() as *const c_char,
        types,
    }
}

static ZWP_INPUT_METHOD_CONTEXT_V1_REQUESTS: [wl_message; 14] = [
    msg(
        b"destroy\0",
        b"\0",
        INPUT_METHOD_V1_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"commit_string\0",
        b"us\0",
        INPUT_METHOD_V1_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"preedit_string\0",
        b"uss\0",
        INPUT_METHOD_V1_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"preedit_styling\0",
        b"uuu\0",
        INPUT_METHOD_V1_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"preedit_cursor\0",
        b"i\0",
        INPUT_METHOD_V1_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"delete_surrounding_text\0",
        b"iu\0",
        INPUT_METHOD_V1_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"cursor_position\0",
        b"ii\0",
        INPUT_METHOD_V1_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"modifiers_map\0",
        b"a\0",
        INPUT_METHOD_V1_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"keysym\0",
        b"uuuuu\0",
        INPUT_METHOD_V1_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"grab_keyboard\0",
        b"n\0",
        types_at(&INPUT_METHOD_V1_TYPES, 5),
    ),
    msg(
        b"key\0",
        b"uuuu\0",
        INPUT_METHOD_V1_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"modifiers\0",
        b"uuuuu\0",
        INPUT_METHOD_V1_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"language\0",
        b"us\0",
        INPUT_METHOD_V1_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"text_direction\0",
        b"uu\0",
        INPUT_METHOD_V1_TYPES.as_ptr() as *const *const wl_interface,
    ),
];

static ZWP_INPUT_METHOD_CONTEXT_V1_EVENTS: [wl_message; 6] = [
    msg(
        b"surrounding_text\0",
        b"suu\0",
        INPUT_METHOD_V1_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"reset\0",
        b"\0",
        INPUT_METHOD_V1_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"content_type\0",
        b"uu\0",
        INPUT_METHOD_V1_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"invoke_action\0",
        b"uu\0",
        INPUT_METHOD_V1_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"commit_state\0",
        b"u\0",
        INPUT_METHOD_V1_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"preferred_language\0",
        b"s\0",
        INPUT_METHOD_V1_TYPES.as_ptr() as *const *const wl_interface,
    ),
];

pub static ZWP_INPUT_METHOD_CONTEXT_V1_INTERFACE: wl_interface = wl_interface {
    name: c"zwp_input_method_context_v1".as_ptr(),
    version: 1,
    method_count: 14,
    methods: ZWP_INPUT_METHOD_CONTEXT_V1_REQUESTS.as_ptr(),
    event_count: 6,
    events: ZWP_INPUT_METHOD_CONTEXT_V1_EVENTS.as_ptr(),
};

static ZWP_INPUT_METHOD_V1_EVENTS: [wl_message; 2] = [
    msg(b"activate\0", b"n\0", types_at(&INPUT_METHOD_V1_TYPES, 6)),
    msg(b"deactivate\0", b"o\0", types_at(&INPUT_METHOD_V1_TYPES, 7)),
];

pub static ZWP_INPUT_METHOD_V1_INTERFACE: wl_interface = wl_interface {
    name: c"zwp_input_method_v1".as_ptr(),
    version: 1,
    method_count: 0,
    methods: ptr::null(),
    event_count: 2,
    events: ZWP_INPUT_METHOD_V1_EVENTS.as_ptr(),
};

static ZWP_INPUT_PANEL_V1_REQUESTS: [wl_message; 1] = [msg(
    b"get_input_panel_surface\0",
    b"no\0",
    types_at(&INPUT_METHOD_V1_TYPES, 8),
)];

pub static ZWP_INPUT_PANEL_V1_INTERFACE: wl_interface = wl_interface {
    name: c"zwp_input_panel_v1".as_ptr(),
    version: 1,
    method_count: 1,
    methods: ZWP_INPUT_PANEL_V1_REQUESTS.as_ptr(),
    event_count: 0,
    events: ptr::null(),
};

static ZWP_INPUT_PANEL_SURFACE_V1_REQUESTS: [wl_message; 2] = [
    msg(
        b"set_toplevel\0",
        b"ou\0",
        types_at(&INPUT_METHOD_V1_TYPES, 10),
    ),
    msg(
        b"set_overlay_panel\0",
        b"\0",
        INPUT_METHOD_V1_TYPES.as_ptr() as *const *const wl_interface,
    ),
];

pub static ZWP_INPUT_PANEL_SURFACE_V1_INTERFACE: wl_interface = wl_interface {
    name: c"zwp_input_panel_surface_v1".as_ptr(),
    version: 1,
    method_count: 2,
    methods: ZWP_INPUT_PANEL_SURFACE_V1_REQUESTS.as_ptr(),
    event_count: 0,
    events: ptr::null(),
};

// 2. viewporter
static VIEWPORTER_TYPES: [InterfacePtr; 6] = [
    InterfacePtr(ptr::null()),
    InterfacePtr(ptr::null()),
    InterfacePtr(ptr::null()),
    InterfacePtr(ptr::null()),
    InterfacePtr(&raw const WP_VIEWPORT_INTERFACE),
    InterfacePtr(&raw const wl_surface_interface),
];

static WP_VIEWPORTER_REQUESTS: [wl_message; 2] = [
    msg(
        b"destroy\0",
        b"\0",
        VIEWPORTER_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(b"get_viewport\0", b"no\0", types_at(&VIEWPORTER_TYPES, 4)),
];

pub static WP_VIEWPORTER_INTERFACE: wl_interface = wl_interface {
    name: c"wp_viewporter".as_ptr(),
    version: 1,
    method_count: 2,
    methods: WP_VIEWPORTER_REQUESTS.as_ptr(),
    event_count: 0,
    events: ptr::null(),
};

static WP_VIEWPORT_REQUESTS: [wl_message; 3] = [
    msg(
        b"destroy\0",
        b"\0",
        VIEWPORTER_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"set_source\0",
        b"ffff\0",
        VIEWPORTER_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"set_destination\0",
        b"ii\0",
        VIEWPORTER_TYPES.as_ptr() as *const *const wl_interface,
    ),
];

pub static WP_VIEWPORT_INTERFACE: wl_interface = wl_interface {
    name: c"wp_viewport".as_ptr(),
    version: 1,
    method_count: 3,
    methods: WP_VIEWPORT_REQUESTS.as_ptr(),
    event_count: 0,
    events: ptr::null(),
};

// 3. fractional-scale-v1
static FRACTIONAL_SCALE_TYPES: [InterfacePtr; 3] = [
    InterfacePtr(ptr::null()),
    InterfacePtr(&raw const WP_FRACTIONAL_SCALE_V1_INTERFACE),
    InterfacePtr(&raw const wl_surface_interface),
];

static WP_FRACTIONAL_SCALE_MANAGER_V1_REQUESTS: [wl_message; 2] = [
    msg(
        b"destroy\0",
        b"\0",
        FRACTIONAL_SCALE_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"get_fractional_scale\0",
        b"no\0",
        types_at(&FRACTIONAL_SCALE_TYPES, 1),
    ),
];

pub static WP_FRACTIONAL_SCALE_MANAGER_V1_INTERFACE: wl_interface = wl_interface {
    name: c"wp_fractional_scale_manager_v1".as_ptr(),
    version: 1,
    method_count: 2,
    methods: WP_FRACTIONAL_SCALE_MANAGER_V1_REQUESTS.as_ptr(),
    event_count: 0,
    events: ptr::null(),
};

static WP_FRACTIONAL_SCALE_V1_REQUESTS: [wl_message; 1] = [msg(
    b"destroy\0",
    b"\0",
    FRACTIONAL_SCALE_TYPES.as_ptr() as *const *const wl_interface,
)];

static WP_FRACTIONAL_SCALE_V1_EVENTS: [wl_message; 1] = [msg(
    b"preferred_scale\0",
    b"u\0",
    FRACTIONAL_SCALE_TYPES.as_ptr() as *const *const wl_interface,
)];

pub static WP_FRACTIONAL_SCALE_V1_INTERFACE: wl_interface = wl_interface {
    name: c"wp_fractional_scale_v1".as_ptr(),
    version: 1,
    method_count: 1,
    methods: WP_FRACTIONAL_SCALE_V1_REQUESTS.as_ptr(),
    event_count: 1,
    events: WP_FRACTIONAL_SCALE_V1_EVENTS.as_ptr(),
};

// 4. org_kde_plasma_window_management
static PLASMA_WM_TYPES: [InterfacePtr; 18] = [
    InterfacePtr(ptr::null()),
    InterfacePtr(ptr::null()),
    InterfacePtr(ptr::null()),
    InterfacePtr(ptr::null()),
    InterfacePtr(&raw const ORG_KDE_PLASMA_WINDOW_INTERFACE),
    InterfacePtr(ptr::null()),
    InterfacePtr(&raw const ORG_KDE_PLASMA_WINDOW_INTERFACE),
    InterfacePtr(ptr::null()),
    InterfacePtr(&raw const ORG_KDE_PLASMA_STACKING_ORDER_INTERFACE),
    InterfacePtr(&raw const wl_surface_interface),
    InterfacePtr(ptr::null()),
    InterfacePtr(ptr::null()),
    InterfacePtr(ptr::null()),
    InterfacePtr(ptr::null()),
    InterfacePtr(&raw const wl_surface_interface),
    InterfacePtr(&raw const wl_output_interface),
    InterfacePtr(&raw const ORG_KDE_PLASMA_WINDOW_INTERFACE),
    InterfacePtr(ptr::null()),
];

static ORG_KDE_PLASMA_STACKING_ORDER_EVENTS: [wl_message; 2] = [
    msg(
        b"window\0",
        b"s\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"done\0",
        b"\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
];

static ORG_KDE_PLASMA_STACKING_ORDER_INTERFACE: wl_interface = wl_interface {
    name: c"org_kde_plasma_stacking_order".as_ptr(),
    version: 21,
    method_count: 0,
    methods: ptr::null(),
    event_count: 2,
    events: ORG_KDE_PLASMA_STACKING_ORDER_EVENTS.as_ptr(),
};

static ORG_KDE_PLASMA_WINDOW_MANAGEMENT_REQUESTS: [wl_message; 4] = [
    msg(
        b"show_desktop\0",
        b"u\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(b"get_window\0", b"nu\0", types_at(&PLASMA_WM_TYPES, 4)),
    msg(
        b"get_window_by_uuid\0",
        b"12ns\0",
        types_at(&PLASMA_WM_TYPES, 6),
    ),
    msg(
        b"get_stacking_order\0",
        b"17n\0",
        types_at(&PLASMA_WM_TYPES, 8),
    ),
];

static ORG_KDE_PLASMA_WINDOW_MANAGEMENT_EVENTS: [wl_message; 6] = [
    msg(
        b"show_desktop_changed\0",
        b"u\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"window\0",
        b"u\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"stacking_order_changed\0",
        b"11a\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"stacking_order_uuid_changed\0",
        b"12s\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"window_with_uuid\0",
        b"13us\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"stacking_order_changed_2\0",
        b"17\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
];

pub static ORG_KDE_PLASMA_WINDOW_MANAGEMENT_INTERFACE: wl_interface = wl_interface {
    name: c"org_kde_plasma_window_management".as_ptr(),
    version: 21,
    method_count: 4,
    methods: ORG_KDE_PLASMA_WINDOW_MANAGEMENT_REQUESTS.as_ptr(),
    event_count: 6,
    events: ORG_KDE_PLASMA_WINDOW_MANAGEMENT_EVENTS.as_ptr(),
};

static ORG_KDE_PLASMA_WINDOW_REQUESTS: [wl_message; 15] = [
    msg(
        b"set_state\0",
        b"uu\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"set_virtual_desktop\0",
        b"u\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"set_minimized_geometry\0",
        b"ouuuu\0",
        types_at(&PLASMA_WM_TYPES, 9),
    ),
    msg(
        b"unset_minimized_geometry\0",
        b"o\0",
        types_at(&PLASMA_WM_TYPES, 14),
    ),
    msg(
        b"close\0",
        b"\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"request_move\0",
        b"3\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"request_resize\0",
        b"3\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"destroy\0",
        b"4\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"get_icon\0",
        b"7h\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"request_enter_virtual_desktop\0",
        b"8s\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"request_enter_new_virtual_desktop\0",
        b"8\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"request_leave_virtual_desktop\0",
        b"8s\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"request_enter_activity\0",
        b"14s\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"request_leave_activity\0",
        b"14s\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"send_to_output\0",
        b"15o\0",
        types_at(&PLASMA_WM_TYPES, 15),
    ),
];

static ORG_KDE_PLASMA_WINDOW_EVENTS: [wl_message; 19] = [
    msg(
        b"title_changed\0",
        b"s\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"app_id_changed\0",
        b"s\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"state_changed\0",
        b"u\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"virtual_desktop_changed\0",
        b"i\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"themed_icon_name_changed\0",
        b"s\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"unmapped\0",
        b"\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"initial_state\0",
        b"4\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(b"parent_window\0", b"5?o\0", types_at(&PLASMA_WM_TYPES, 16)),
    msg(
        b"geometry\0",
        b"6iiuu\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"icon_changed\0",
        b"7\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"pid_changed\0",
        b"8u\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"virtual_desktop_entered\0",
        b"8s\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"virtual_desktop_left\0",
        b"8s\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"application_menu\0",
        b"10ss\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"activity_entered\0",
        b"14s\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"activity_left\0",
        b"14s\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"resource_name_changed\0",
        b"16s\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"client_geometry\0",
        b"18iiuu\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
    msg(
        b"mapped\0",
        b"21\0",
        PLASMA_WM_TYPES.as_ptr() as *const *const wl_interface,
    ),
];

pub static ORG_KDE_PLASMA_WINDOW_INTERFACE: wl_interface = wl_interface {
    name: c"org_kde_plasma_window".as_ptr(),
    version: 21,
    method_count: 15,
    methods: ORG_KDE_PLASMA_WINDOW_REQUESTS.as_ptr(),
    event_count: 19,
    events: ORG_KDE_PLASMA_WINDOW_EVENTS.as_ptr(),
};

// --- Listener structs ---

#[repr(C)]
pub struct wl_callback_listener {
    pub done: unsafe extern "C" fn(*mut c_void, *mut wl_callback, u32),
}

#[repr(C)]
pub struct wl_registry_listener {
    pub global: unsafe extern "C" fn(*mut c_void, *mut wl_registry, u32, *const c_char, u32),
    pub global_remove: unsafe extern "C" fn(*mut c_void, *mut wl_registry, u32),
}

#[repr(C)]
pub struct wl_buffer_listener {
    pub release: unsafe extern "C" fn(*mut c_void, *mut wl_buffer),
}

#[repr(C)]
pub struct wl_surface_listener {
    pub enter: unsafe extern "C" fn(*mut c_void, *mut wl_surface, *mut wl_output),
    pub leave: unsafe extern "C" fn(*mut c_void, *mut wl_surface, *mut wl_output),
    pub preferred_buffer_scale: unsafe extern "C" fn(*mut c_void, *mut wl_surface, i32),
    pub preferred_buffer_transform: unsafe extern "C" fn(*mut c_void, *mut wl_surface, u32),
}

#[repr(C)]
pub struct wl_seat_listener {
    pub capabilities: unsafe extern "C" fn(*mut c_void, *mut wl_seat, u32),
    pub name: unsafe extern "C" fn(*mut c_void, *mut wl_seat, *const c_char),
}

#[repr(C)]
pub struct wl_pointer_listener {
    pub enter: unsafe extern "C" fn(
        *mut c_void,
        *mut wl_pointer,
        u32,
        *mut wl_surface,
        wl_fixed_t,
        wl_fixed_t,
    ),
    pub leave: unsafe extern "C" fn(*mut c_void, *mut wl_pointer, u32, *mut wl_surface),
    pub motion: unsafe extern "C" fn(*mut c_void, *mut wl_pointer, u32, wl_fixed_t, wl_fixed_t),
    pub button: unsafe extern "C" fn(*mut c_void, *mut wl_pointer, u32, u32, u32, u32),
    pub axis: unsafe extern "C" fn(*mut c_void, *mut wl_pointer, u32, u32, wl_fixed_t),
    pub frame: unsafe extern "C" fn(*mut c_void, *mut wl_pointer),
    pub axis_source: unsafe extern "C" fn(*mut c_void, *mut wl_pointer, u32),
    pub axis_stop: unsafe extern "C" fn(*mut c_void, *mut wl_pointer, u32, u32),
    pub axis_discrete: unsafe extern "C" fn(*mut c_void, *mut wl_pointer, u32, i32),
    pub axis_value120: unsafe extern "C" fn(*mut c_void, *mut wl_pointer, u32, i32),
    pub axis_relative_direction: unsafe extern "C" fn(*mut c_void, *mut wl_pointer, u32, u32),
    pub warp: unsafe extern "C" fn(*mut c_void, *mut wl_pointer, wl_fixed_t, wl_fixed_t),
}

#[repr(C)]
pub struct wl_keyboard_listener {
    pub keymap: unsafe extern "C" fn(*mut c_void, *mut wl_keyboard, u32, i32, u32),
    pub enter:
        unsafe extern "C" fn(*mut c_void, *mut wl_keyboard, u32, *mut wl_surface, *mut wl_array),
    pub leave: unsafe extern "C" fn(*mut c_void, *mut wl_keyboard, u32, *mut wl_surface),
    pub key: unsafe extern "C" fn(*mut c_void, *mut wl_keyboard, u32, u32, u32, u32),
    pub modifiers: unsafe extern "C" fn(*mut c_void, *mut wl_keyboard, u32, u32, u32, u32, u32),
    pub repeat_info: unsafe extern "C" fn(*mut c_void, *mut wl_keyboard, i32, i32),
}

#[repr(C)]
pub struct wl_output_listener {
    pub geometry: unsafe extern "C" fn(
        *mut c_void,
        *mut wl_output,
        i32,
        i32,
        i32,
        i32,
        i32,
        *const c_char,
        *const c_char,
        i32,
    ),
    pub mode: unsafe extern "C" fn(*mut c_void, *mut wl_output, u32, i32, i32, i32),
    pub done: unsafe extern "C" fn(*mut c_void, *mut wl_output),
    pub scale: unsafe extern "C" fn(*mut c_void, *mut wl_output, i32),
    pub name: unsafe extern "C" fn(*mut c_void, *mut wl_output, *const c_char),
    pub description: unsafe extern "C" fn(*mut c_void, *mut wl_output, *const c_char),
}

#[repr(C)]
pub struct zwp_input_method_v1_listener {
    pub activate: unsafe extern "C" fn(
        *mut c_void,
        *mut zwp_input_method_v1,
        *mut zwp_input_method_context_v1,
    ),
    pub deactivate: unsafe extern "C" fn(
        *mut c_void,
        *mut zwp_input_method_v1,
        *mut zwp_input_method_context_v1,
    ),
}

#[repr(C)]
pub struct zwp_input_method_context_v1_listener {
    pub surrounding_text: unsafe extern "C" fn(
        *mut c_void,
        *mut zwp_input_method_context_v1,
        *const c_char,
        u32,
        u32,
    ),
    pub reset: unsafe extern "C" fn(*mut c_void, *mut zwp_input_method_context_v1),
    pub content_type: unsafe extern "C" fn(*mut c_void, *mut zwp_input_method_context_v1, u32, u32),
    pub invoke_action:
        unsafe extern "C" fn(*mut c_void, *mut zwp_input_method_context_v1, u32, u32),
    pub commit_state: unsafe extern "C" fn(*mut c_void, *mut zwp_input_method_context_v1, u32),
    pub preferred_language:
        unsafe extern "C" fn(*mut c_void, *mut zwp_input_method_context_v1, *const c_char),
}

#[repr(C)]
pub struct wp_fractional_scale_v1_listener {
    pub preferred_scale: unsafe extern "C" fn(*mut c_void, *mut wp_fractional_scale_v1, u32),
}

#[repr(C)]
pub struct org_kde_plasma_window_management_listener {
    pub show_desktop_changed:
        unsafe extern "C" fn(*mut c_void, *mut org_kde_plasma_window_management, u32),
    pub window: unsafe extern "C" fn(*mut c_void, *mut org_kde_plasma_window_management, u32),
    pub stacking_order_changed:
        unsafe extern "C" fn(*mut c_void, *mut org_kde_plasma_window_management, *mut wl_array),
    pub stacking_order_uuid_changed:
        unsafe extern "C" fn(*mut c_void, *mut org_kde_plasma_window_management, *const c_char),
    pub window_with_uuid: unsafe extern "C" fn(
        *mut c_void,
        *mut org_kde_plasma_window_management,
        u32,
        *const c_char,
    ),
    pub stacking_order_changed_2:
        unsafe extern "C" fn(*mut c_void, *mut org_kde_plasma_window_management),
}

#[repr(C)]
pub struct org_kde_plasma_window_listener {
    pub title_changed: unsafe extern "C" fn(*mut c_void, *mut org_kde_plasma_window, *const c_char),
    pub app_id_changed:
        unsafe extern "C" fn(*mut c_void, *mut org_kde_plasma_window, *const c_char),
    pub state_changed: unsafe extern "C" fn(*mut c_void, *mut org_kde_plasma_window, u32),
    pub virtual_desktop_changed: unsafe extern "C" fn(*mut c_void, *mut org_kde_plasma_window, i32),
    pub themed_icon_name_changed:
        unsafe extern "C" fn(*mut c_void, *mut org_kde_plasma_window, *const c_char),
    pub unmapped: unsafe extern "C" fn(*mut c_void, *mut org_kde_plasma_window),
    pub initial_state: unsafe extern "C" fn(*mut c_void, *mut org_kde_plasma_window),
    pub parent_window:
        unsafe extern "C" fn(*mut c_void, *mut org_kde_plasma_window, *mut org_kde_plasma_window),
    pub geometry: unsafe extern "C" fn(*mut c_void, *mut org_kde_plasma_window, i32, i32, u32, u32),
    pub icon_changed: unsafe extern "C" fn(*mut c_void, *mut org_kde_plasma_window),
    pub pid_changed: unsafe extern "C" fn(*mut c_void, *mut org_kde_plasma_window, u32),
    pub virtual_desktop_entered:
        unsafe extern "C" fn(*mut c_void, *mut org_kde_plasma_window, *const c_char),
    pub virtual_desktop_left:
        unsafe extern "C" fn(*mut c_void, *mut org_kde_plasma_window, *const c_char),
    pub application_menu:
        unsafe extern "C" fn(*mut c_void, *mut org_kde_plasma_window, *const c_char, *const c_char),
    pub activity_entered:
        unsafe extern "C" fn(*mut c_void, *mut org_kde_plasma_window, *const c_char),
    pub activity_left: unsafe extern "C" fn(*mut c_void, *mut org_kde_plasma_window, *const c_char),
    pub resource_name_changed:
        unsafe extern "C" fn(*mut c_void, *mut org_kde_plasma_window, *const c_char),
    pub client_geometry:
        unsafe extern "C" fn(*mut c_void, *mut org_kde_plasma_window, i32, i32, u32, u32),
    pub mapped: unsafe extern "C" fn(*mut c_void, *mut org_kde_plasma_window),
}

// --- Protocol request wrappers (exact equivalents of wayland-scanner inline functions) ---

pub unsafe fn wl_display_sync(dpy: *mut wl_display) -> *mut wl_callback {
    wl_proxy_marshal_flags(
        dpy as *mut wl_proxy,
        0,
        &raw const wl_callback_interface,
        wl_proxy_get_version(dpy as *mut wl_proxy),
        0,
        ptr::null::<c_void>(),
    ) as *mut wl_callback
}

pub unsafe fn wl_display_get_registry(dpy: *mut wl_display) -> *mut wl_registry {
    wl_proxy_marshal_flags(
        dpy as *mut wl_proxy,
        1,
        &raw const wl_registry_interface,
        wl_proxy_get_version(dpy as *mut wl_proxy),
        0,
        ptr::null::<c_void>(),
    ) as *mut wl_registry
}

pub unsafe fn wl_registry_bind(
    reg: *mut wl_registry,
    name: u32,
    iface: *const wl_interface,
    version: u32,
) -> *mut c_void {
    wl_proxy_marshal_flags(
        reg as *mut wl_proxy,
        0,
        iface,
        version,
        0,
        name,
        (*iface).name,
        version,
        ptr::null::<c_void>(),
    ) as *mut c_void
}

pub unsafe fn wl_compositor_create_surface(comp: *mut wl_compositor) -> *mut wl_surface {
    wl_proxy_marshal_flags(
        comp as *mut wl_proxy,
        0,
        &raw const wl_surface_interface,
        wl_proxy_get_version(comp as *mut wl_proxy),
        0,
        ptr::null::<c_void>(),
    ) as *mut wl_surface
}

pub unsafe fn wl_shm_create_pool(shm: *mut wl_shm, fd: i32, size: i32) -> *mut wl_shm_pool {
    wl_proxy_marshal_flags(
        shm as *mut wl_proxy,
        0,
        &raw const wl_shm_pool_interface,
        wl_proxy_get_version(shm as *mut wl_proxy),
        0,
        ptr::null::<c_void>(),
        fd,
        size,
    ) as *mut wl_shm_pool
}

pub unsafe fn wl_shm_pool_create_buffer(
    pool: *mut wl_shm_pool,
    offset: i32,
    width: i32,
    height: i32,
    stride: i32,
    format: u32,
) -> *mut wl_buffer {
    wl_proxy_marshal_flags(
        pool as *mut wl_proxy,
        0,
        &raw const wl_buffer_interface,
        wl_proxy_get_version(pool as *mut wl_proxy),
        0,
        ptr::null::<c_void>(),
        offset,
        width,
        height,
        stride,
        format,
    ) as *mut wl_buffer
}

pub unsafe fn wl_shm_pool_destroy(pool: *mut wl_shm_pool) {
    wl_proxy_marshal_flags(
        pool as *mut wl_proxy,
        1,
        ptr::null(),
        wl_proxy_get_version(pool as *mut wl_proxy),
        WL_MARSHAL_FLAG_DESTROY,
    );
}

pub unsafe fn wl_buffer_destroy(buf: *mut wl_buffer) {
    wl_proxy_marshal_flags(
        buf as *mut wl_proxy,
        0,
        ptr::null(),
        wl_proxy_get_version(buf as *mut wl_proxy),
        WL_MARSHAL_FLAG_DESTROY,
    );
}

pub unsafe fn wl_surface_destroy(surf: *mut wl_surface) {
    wl_proxy_marshal_flags(
        surf as *mut wl_proxy,
        0,
        ptr::null(),
        wl_proxy_get_version(surf as *mut wl_proxy),
        WL_MARSHAL_FLAG_DESTROY,
    );
}

pub unsafe fn wl_surface_attach(surf: *mut wl_surface, buf: *mut wl_buffer, x: i32, y: i32) {
    wl_proxy_marshal_flags(
        surf as *mut wl_proxy,
        1,
        ptr::null(),
        wl_proxy_get_version(surf as *mut wl_proxy),
        0,
        buf,
        x,
        y,
    );
}

pub unsafe fn wl_surface_commit(surf: *mut wl_surface) {
    wl_proxy_marshal_flags(
        surf as *mut wl_proxy,
        6,
        ptr::null(),
        wl_proxy_get_version(surf as *mut wl_proxy),
        0,
    );
}

pub unsafe fn wl_surface_set_buffer_scale(surf: *mut wl_surface, scale: i32) {
    wl_proxy_marshal_flags(
        surf as *mut wl_proxy,
        8,
        ptr::null(),
        wl_proxy_get_version(surf as *mut wl_proxy),
        0,
        scale,
    );
}

pub unsafe fn wl_surface_damage_buffer(surf: *mut wl_surface, x: i32, y: i32, w: i32, h: i32) {
    wl_proxy_marshal_flags(
        surf as *mut wl_proxy,
        9,
        ptr::null(),
        wl_proxy_get_version(surf as *mut wl_proxy),
        0,
        x,
        y,
        w,
        h,
    );
}

pub unsafe fn wl_seat_get_pointer(seat: *mut wl_seat) -> *mut wl_pointer {
    wl_proxy_marshal_flags(
        seat as *mut wl_proxy,
        0,
        &raw const wl_pointer_interface,
        wl_proxy_get_version(seat as *mut wl_proxy),
        0,
        ptr::null::<c_void>(),
    ) as *mut wl_pointer
}

pub unsafe fn wl_pointer_release(ptr_obj: *mut wl_pointer) {
    wl_proxy_marshal_flags(
        ptr_obj as *mut wl_proxy,
        1,
        ptr::null(),
        wl_proxy_get_version(ptr_obj as *mut wl_proxy),
        WL_MARSHAL_FLAG_DESTROY,
    );
}

pub unsafe fn wl_output_release(out: *mut wl_output) {
    wl_proxy_marshal_flags(
        out as *mut wl_proxy,
        0,
        ptr::null(),
        wl_proxy_get_version(out as *mut wl_proxy),
        WL_MARSHAL_FLAG_DESTROY,
    );
}

pub unsafe fn zwp_input_method_context_v1_destroy(ctx: *mut zwp_input_method_context_v1) {
    wl_proxy_marshal_flags(
        ctx as *mut wl_proxy,
        0,
        ptr::null(),
        wl_proxy_get_version(ctx as *mut wl_proxy),
        WL_MARSHAL_FLAG_DESTROY,
    );
}

pub unsafe fn zwp_input_method_context_v1_commit_string(
    ctx: *mut zwp_input_method_context_v1,
    serial: u32,
    text: *const c_char,
) {
    wl_proxy_marshal_flags(
        ctx as *mut wl_proxy,
        1,
        ptr::null(),
        wl_proxy_get_version(ctx as *mut wl_proxy),
        0,
        serial,
        text,
    );
}

pub unsafe fn zwp_input_method_context_v1_preedit_string(
    ctx: *mut zwp_input_method_context_v1,
    serial: u32,
    text: *const c_char,
    commit: *const c_char,
) {
    wl_proxy_marshal_flags(
        ctx as *mut wl_proxy,
        2,
        ptr::null(),
        wl_proxy_get_version(ctx as *mut wl_proxy),
        0,
        serial,
        text,
        commit,
    );
}

pub unsafe fn zwp_input_method_context_v1_preedit_styling(
    ctx: *mut zwp_input_method_context_v1,
    index: u32,
    length: u32,
    style: u32,
) {
    wl_proxy_marshal_flags(
        ctx as *mut wl_proxy,
        3,
        ptr::null(),
        wl_proxy_get_version(ctx as *mut wl_proxy),
        0,
        index,
        length,
        style,
    );
}

pub unsafe fn zwp_input_method_context_v1_preedit_cursor(
    ctx: *mut zwp_input_method_context_v1,
    index: i32,
) {
    wl_proxy_marshal_flags(
        ctx as *mut wl_proxy,
        4,
        ptr::null(),
        wl_proxy_get_version(ctx as *mut wl_proxy),
        0,
        index,
    );
}

pub unsafe fn zwp_input_method_context_v1_delete_surrounding_text(
    ctx: *mut zwp_input_method_context_v1,
    index: i32,
    length: u32,
) {
    wl_proxy_marshal_flags(
        ctx as *mut wl_proxy,
        5,
        ptr::null(),
        wl_proxy_get_version(ctx as *mut wl_proxy),
        0,
        index,
        length,
    );
}

pub unsafe fn zwp_input_method_context_v1_modifiers_map(
    ctx: *mut zwp_input_method_context_v1,
    map: *mut wl_array,
) {
    wl_proxy_marshal_flags(
        ctx as *mut wl_proxy,
        7,
        ptr::null(),
        wl_proxy_get_version(ctx as *mut wl_proxy),
        0,
        map,
    );
}

pub unsafe fn zwp_input_method_context_v1_grab_keyboard(
    ctx: *mut zwp_input_method_context_v1,
) -> *mut wl_keyboard {
    wl_proxy_marshal_flags(
        ctx as *mut wl_proxy,
        9,
        &raw const wl_keyboard_interface,
        wl_proxy_get_version(ctx as *mut wl_proxy),
        0,
        ptr::null::<c_void>(),
    ) as *mut wl_keyboard
}

pub unsafe fn zwp_input_method_context_v1_key(
    ctx: *mut zwp_input_method_context_v1,
    serial: u32,
    time: u32,
    key: u32,
    state: u32,
) {
    wl_proxy_marshal_flags(
        ctx as *mut wl_proxy,
        10,
        ptr::null(),
        wl_proxy_get_version(ctx as *mut wl_proxy),
        0,
        serial,
        time,
        key,
        state,
    );
}

pub unsafe fn zwp_input_method_context_v1_modifiers(
    ctx: *mut zwp_input_method_context_v1,
    serial: u32,
    mods_depressed: u32,
    mods_latched: u32,
    mods_locked: u32,
    group: u32,
) {
    wl_proxy_marshal_flags(
        ctx as *mut wl_proxy,
        11,
        ptr::null(),
        wl_proxy_get_version(ctx as *mut wl_proxy),
        0,
        serial,
        mods_depressed,
        mods_latched,
        mods_locked,
        group,
    );
}

pub unsafe fn zwp_input_panel_v1_get_input_panel_surface(
    panel: *mut zwp_input_panel_v1,
    surface: *mut wl_surface,
) -> *mut zwp_input_panel_surface_v1 {
    wl_proxy_marshal_flags(
        panel as *mut wl_proxy,
        0,
        &raw const ZWP_INPUT_PANEL_SURFACE_V1_INTERFACE,
        wl_proxy_get_version(panel as *mut wl_proxy),
        0,
        ptr::null::<c_void>(),
        surface,
    ) as *mut zwp_input_panel_surface_v1
}

pub unsafe fn zwp_input_panel_surface_v1_set_overlay_panel(
    panel_surface: *mut zwp_input_panel_surface_v1,
) {
    wl_proxy_marshal_flags(
        panel_surface as *mut wl_proxy,
        1,
        ptr::null(),
        wl_proxy_get_version(panel_surface as *mut wl_proxy),
        0,
    );
}

pub unsafe fn wp_viewporter_destroy(vp: *mut wp_viewporter) {
    wl_proxy_marshal_flags(
        vp as *mut wl_proxy,
        0,
        ptr::null(),
        wl_proxy_get_version(vp as *mut wl_proxy),
        WL_MARSHAL_FLAG_DESTROY,
    );
}

pub unsafe fn wp_viewporter_get_viewport(
    vp: *mut wp_viewporter,
    surf: *mut wl_surface,
) -> *mut wp_viewport {
    wl_proxy_marshal_flags(
        vp as *mut wl_proxy,
        1,
        &raw const WP_VIEWPORT_INTERFACE,
        wl_proxy_get_version(vp as *mut wl_proxy),
        0,
        ptr::null::<c_void>(),
        surf,
    ) as *mut wp_viewport
}

pub unsafe fn wp_viewport_destroy(vp: *mut wp_viewport) {
    wl_proxy_marshal_flags(
        vp as *mut wl_proxy,
        0,
        ptr::null(),
        wl_proxy_get_version(vp as *mut wl_proxy),
        WL_MARSHAL_FLAG_DESTROY,
    );
}

pub unsafe fn wp_viewport_set_destination(vp: *mut wp_viewport, w: i32, h: i32) {
    wl_proxy_marshal_flags(
        vp as *mut wl_proxy,
        2,
        ptr::null(),
        wl_proxy_get_version(vp as *mut wl_proxy),
        0,
        w,
        h,
    );
}

pub unsafe fn wp_fractional_scale_manager_v1_destroy(mgr: *mut wp_fractional_scale_manager_v1) {
    wl_proxy_marshal_flags(
        mgr as *mut wl_proxy,
        0,
        ptr::null(),
        wl_proxy_get_version(mgr as *mut wl_proxy),
        WL_MARSHAL_FLAG_DESTROY,
    );
}

pub unsafe fn wp_fractional_scale_manager_v1_get_fractional_scale(
    mgr: *mut wp_fractional_scale_manager_v1,
    surf: *mut wl_surface,
) -> *mut wp_fractional_scale_v1 {
    wl_proxy_marshal_flags(
        mgr as *mut wl_proxy,
        1,
        &raw const WP_FRACTIONAL_SCALE_V1_INTERFACE,
        wl_proxy_get_version(mgr as *mut wl_proxy),
        0,
        ptr::null::<c_void>(),
        surf,
    ) as *mut wp_fractional_scale_v1
}

pub unsafe fn wp_fractional_scale_v1_destroy(fs: *mut wp_fractional_scale_v1) {
    wl_proxy_marshal_flags(
        fs as *mut wl_proxy,
        0,
        ptr::null(),
        wl_proxy_get_version(fs as *mut wl_proxy),
        WL_MARSHAL_FLAG_DESTROY,
    );
}

pub unsafe fn org_kde_plasma_window_management_get_window(
    mgr: *mut org_kde_plasma_window_management,
    id: u32,
) -> *mut org_kde_plasma_window {
    wl_proxy_marshal_flags(
        mgr as *mut wl_proxy,
        1,
        &raw const ORG_KDE_PLASMA_WINDOW_INTERFACE,
        wl_proxy_get_version(mgr as *mut wl_proxy),
        0,
        ptr::null::<c_void>(),
        id,
    ) as *mut org_kde_plasma_window
}

pub unsafe fn org_kde_plasma_window_management_get_window_by_uuid(
    mgr: *mut org_kde_plasma_window_management,
    uuid: *const c_char,
) -> *mut org_kde_plasma_window {
    wl_proxy_marshal_flags(
        mgr as *mut wl_proxy,
        2,
        &raw const ORG_KDE_PLASMA_WINDOW_INTERFACE,
        wl_proxy_get_version(mgr as *mut wl_proxy),
        0,
        ptr::null::<c_void>(),
        uuid,
    ) as *mut org_kde_plasma_window
}

pub unsafe fn org_kde_plasma_window_destroy(win: *mut org_kde_plasma_window) {
    if wl_proxy_get_version(win as *mut wl_proxy) >= 4 {
        wl_proxy_marshal_flags(
            win as *mut wl_proxy,
            7,
            ptr::null(),
            wl_proxy_get_version(win as *mut wl_proxy),
            WL_MARSHAL_FLAG_DESTROY,
        );
    } else {
        wl_proxy_destroy(win as *mut wl_proxy);
    }
}
