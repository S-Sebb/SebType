// Thin FFI bindings for libxcb and libxcb-randr. Apache-2.0, SebType.
#![allow(dead_code, non_camel_case_types)]

use std::ffi::{c_char, c_int, c_void};

pub type xcb_window_t = u32;
pub type xcb_atom_t = u32;
pub type xcb_visualid_t = u32;
pub type xcb_colormap_t = u32;
pub type xcb_gcontext_t = u32;
pub type xcb_timestamp_t = u32;
pub type xcb_keycode_t = u8;
pub type xcb_keysym_t = u32;
pub type xcb_randr_crtc_t = u32;

pub const XCB_NONE: u32 = 0;
pub const XCB_COPY_FROM_PARENT: u8 = 0;
pub const XCB_CURRENT_TIME: u32 = 0;
pub const XCB_COLORMAP_ALLOC_NONE: u8 = 0;
pub const XCB_WINDOW_CLASS_INPUT_OUTPUT: u16 = 1;
pub const XCB_VISUAL_CLASS_TRUE_COLOR: u8 = 4;

pub const XCB_CW_BACK_PIXEL: u32 = 2;
pub const XCB_CW_BORDER_PIXEL: u32 = 8;
pub const XCB_CW_OVERRIDE_REDIRECT: u32 = 512;
pub const XCB_CW_EVENT_MASK: u32 = 2048;
pub const XCB_CW_COLORMAP: u32 = 8192;

pub const XCB_EVENT_MASK_NO_EVENT: u32 = 0;
pub const XCB_EVENT_MASK_BUTTON_PRESS: u32 = 4;
pub const XCB_EVENT_MASK_BUTTON_RELEASE: u32 = 8;
pub const XCB_EVENT_MASK_EXPOSURE: u32 = 32768;
pub const XCB_EVENT_MASK_STRUCTURE_NOTIFY: u32 = 131072;
pub const XCB_EVENT_MASK_PROPERTY_CHANGE: u32 = 4194304;

pub const XCB_BUTTON_PRESS: u8 = 4;
pub const XCB_BUTTON_RELEASE: u8 = 5;
pub const XCB_EXPOSE: u8 = 12;
pub const XCB_DESTROY_NOTIFY: u8 = 17;
pub const XCB_PROPERTY_NOTIFY: u8 = 28;
pub const XCB_SELECTION_REQUEST: u8 = 30;
pub const XCB_SELECTION_NOTIFY: u8 = 31;
pub const XCB_CLIENT_MESSAGE: u8 = 33;
pub const XCB_MAPPING_NOTIFY: u8 = 34;

pub const XCB_MAPPING_MODIFIER: u8 = 0;
pub const XCB_MAPPING_KEYBOARD: u8 = 1;

pub const XCB_CONFIG_WINDOW_X: u16 = 1;
pub const XCB_CONFIG_WINDOW_Y: u16 = 2;
pub const XCB_CONFIG_WINDOW_WIDTH: u16 = 4;
pub const XCB_CONFIG_WINDOW_HEIGHT: u16 = 8;
pub const XCB_CONFIG_WINDOW_STACK_MODE: u16 = 64;
pub const XCB_STACK_MODE_ABOVE: u32 = 0;

pub const XCB_IMAGE_FORMAT_Z_PIXMAP: u8 = 2;
pub const XCB_PROP_MODE_REPLACE: u8 = 0;

pub const XCB_ATOM_NONE: xcb_atom_t = 0;
pub const XCB_ATOM_ANY: xcb_atom_t = 0;
pub const XCB_ATOM_ATOM: xcb_atom_t = 4;
pub const XCB_ATOM_CARDINAL: xcb_atom_t = 6;
pub const XCB_ATOM_RESOURCE_MANAGER: xcb_atom_t = 23;
pub const XCB_ATOM_STRING: xcb_atom_t = 31;
pub const XCB_ATOM_WM_CLASS: xcb_atom_t = 67;

pub const XCB_RANDR_SCREEN_CHANGE_NOTIFY: u8 = 0;
pub const XCB_RANDR_NOTIFY: u8 = 1;
pub const XCB_RANDR_NOTIFY_MASK_SCREEN_CHANGE: u16 = 1;
pub const XCB_RANDR_NOTIFY_MASK_CRTC_CHANGE: u16 = 2;
pub const XCB_RANDR_NOTIFY_MASK_OUTPUT_CHANGE: u16 = 4;

#[repr(C)]
pub struct xcb_connection_t {
    _private: [u8; 0],
}
#[repr(C)]
pub struct xcb_extension_t {
    _private: [u8; 0],
}
#[repr(C)]
pub struct xcb_generic_error_t {
    _private: [u8; 0],
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct xcb_void_cookie_t {
    pub sequence: u32,
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct xcb_intern_atom_cookie_t {
    pub sequence: u32,
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct xcb_get_property_cookie_t {
    pub sequence: u32,
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct xcb_get_selection_owner_cookie_t {
    pub sequence: u32,
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct xcb_query_tree_cookie_t {
    pub sequence: u32,
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct xcb_translate_coordinates_cookie_t {
    pub sequence: u32,
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct xcb_get_keyboard_mapping_cookie_t {
    pub sequence: u32,
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct xcb_randr_get_screen_resources_current_cookie_t {
    pub sequence: u32,
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct xcb_randr_get_crtc_info_cookie_t {
    pub sequence: u32,
}

#[repr(C)]
pub struct xcb_setup_t {
    pub status: u8,
    pub pad0: u8,
    pub protocol_major_version: u16,
    pub protocol_minor_version: u16,
    pub length: u16,
    pub release_number: u32,
    pub resource_id_base: u32,
    pub resource_id_mask: u32,
    pub motion_buffer_size: u32,
    pub vendor_len: u16,
    pub maximum_request_length: u16,
    pub roots_len: u8,
    pub pixmap_formats_len: u8,
    pub image_byte_order: u8,
    pub bitmap_format_bit_order: u8,
    pub bitmap_format_scanline_unit: u8,
    pub bitmap_format_scanline_pad: u8,
    pub min_keycode: xcb_keycode_t,
    pub max_keycode: xcb_keycode_t,
    pub pad1: [u8; 4],
}

#[repr(C)]
pub struct xcb_screen_t {
    pub root: xcb_window_t,
    pub default_colormap: xcb_colormap_t,
    pub white_pixel: u32,
    pub black_pixel: u32,
    pub current_input_masks: u32,
    pub width_in_pixels: u16,
    pub height_in_pixels: u16,
    pub width_in_millimeters: u16,
    pub height_in_millimeters: u16,
    pub min_installed_maps: u16,
    pub max_installed_maps: u16,
    pub root_visual: xcb_visualid_t,
    pub backing_stores: u8,
    pub save_unders: u8,
    pub root_depth: u8,
    pub allowed_depths_len: u8,
}

#[repr(C)]
pub struct xcb_screen_iterator_t {
    pub data: *mut xcb_screen_t,
    pub rem: c_int,
    pub index: c_int,
}

#[repr(C)]
pub struct xcb_depth_t {
    pub depth: u8,
    pub pad0: u8,
    pub visuals_len: u16,
    pub pad1: [u8; 4],
}

#[repr(C)]
pub struct xcb_depth_iterator_t {
    pub data: *mut xcb_depth_t,
    pub rem: c_int,
    pub index: c_int,
}

#[repr(C)]
pub struct xcb_visualtype_t {
    pub visual_id: xcb_visualid_t,
    pub class: u8,
    pub bits_per_rgb_value: u8,
    pub colormap_entries: u16,
    pub red_mask: u32,
    pub green_mask: u32,
    pub blue_mask: u32,
    pub pad0: [u8; 4],
}

#[repr(C)]
pub struct xcb_visualtype_iterator_t {
    pub data: *mut xcb_visualtype_t,
    pub rem: c_int,
    pub index: c_int,
}

#[repr(C)]
pub struct xcb_generic_event_t {
    pub response_type: u8,
    pub pad0: u8,
    pub sequence: u16,
    pub pad: [u32; 7],
    pub full_sequence: u32,
}

#[repr(C)]
pub struct xcb_expose_event_t {
    pub response_type: u8,
    pub pad0: u8,
    pub sequence: u16,
    pub window: xcb_window_t,
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
    pub count: u16,
    pub pad1: [u8; 2],
}

#[repr(C)]
pub struct xcb_button_press_event_t {
    pub response_type: u8,
    pub detail: u8,
    pub sequence: u16,
    pub time: xcb_timestamp_t,
    pub root: xcb_window_t,
    pub event: xcb_window_t,
    pub child: xcb_window_t,
    pub root_x: i16,
    pub root_y: i16,
    pub event_x: i16,
    pub event_y: i16,
    pub state: u16,
    pub same_screen: u8,
    pub pad0: u8,
}

#[repr(C)]
pub struct xcb_destroy_notify_event_t {
    pub response_type: u8,
    pub pad0: u8,
    pub sequence: u16,
    pub event: xcb_window_t,
    pub window: xcb_window_t,
}

#[repr(C)]
pub struct xcb_property_notify_event_t {
    pub response_type: u8,
    pub pad0: u8,
    pub sequence: u16,
    pub window: xcb_window_t,
    pub atom: xcb_atom_t,
    pub time: xcb_timestamp_t,
    pub state: u8,
    pub pad1: [u8; 3],
}

#[repr(C)]
pub struct xcb_selection_request_event_t {
    pub response_type: u8,
    pub pad0: u8,
    pub sequence: u16,
    pub time: xcb_timestamp_t,
    pub owner: xcb_window_t,
    pub requestor: xcb_window_t,
    pub selection: xcb_atom_t,
    pub target: xcb_atom_t,
    pub property: xcb_atom_t,
}

#[repr(C)]
pub struct xcb_selection_notify_event_t {
    pub response_type: u8,
    pub pad0: u8,
    pub sequence: u16,
    pub time: xcb_timestamp_t,
    pub requestor: xcb_window_t,
    pub selection: xcb_atom_t,
    pub target: xcb_atom_t,
    pub property: xcb_atom_t,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub union xcb_client_message_data_t {
    pub data8: [u8; 20],
    pub data16: [u16; 10],
    pub data32: [u32; 5],
}

#[repr(C)]
pub struct xcb_client_message_event_t {
    pub response_type: u8,
    pub format: u8,
    pub sequence: u16,
    pub window: xcb_window_t,
    pub type_: xcb_atom_t,
    pub data: xcb_client_message_data_t,
}

#[repr(C)]
pub struct xcb_mapping_notify_event_t {
    pub response_type: u8,
    pub pad0: u8,
    pub sequence: u16,
    pub request: u8,
    pub first_keycode: xcb_keycode_t,
    pub count: u8,
    pub pad1: u8,
}

#[repr(C)]
pub struct xcb_intern_atom_reply_t {
    pub response_type: u8,
    pub pad0: u8,
    pub sequence: u16,
    pub length: u32,
    pub atom: xcb_atom_t,
}

#[repr(C)]
pub struct xcb_get_property_reply_t {
    pub response_type: u8,
    pub format: u8,
    pub sequence: u16,
    pub length: u32,
    pub type_: xcb_atom_t,
    pub bytes_after: u32,
    pub value_len: u32,
    pub pad0: [u8; 12],
}

#[repr(C)]
pub struct xcb_get_selection_owner_reply_t {
    pub response_type: u8,
    pub pad0: u8,
    pub sequence: u16,
    pub length: u32,
    pub owner: xcb_window_t,
}

#[repr(C)]
pub struct xcb_query_tree_reply_t {
    pub response_type: u8,
    pub pad0: u8,
    pub sequence: u16,
    pub length: u32,
    pub root: xcb_window_t,
    pub parent: xcb_window_t,
    pub children_len: u16,
    pub pad1: [u8; 14],
}

#[repr(C)]
pub struct xcb_translate_coordinates_reply_t {
    pub response_type: u8,
    pub same_screen: u8,
    pub sequence: u16,
    pub length: u32,
    pub child: xcb_window_t,
    pub dst_x: i16,
    pub dst_y: i16,
}

#[repr(C)]
pub struct xcb_get_keyboard_mapping_reply_t {
    pub response_type: u8,
    pub keysyms_per_keycode: u8,
    pub sequence: u16,
    pub length: u32,
    pub pad0: [u8; 24],
}

#[repr(C)]
pub struct xcb_query_extension_reply_t {
    pub response_type: u8,
    pub pad0: u8,
    pub sequence: u16,
    pub length: u32,
    pub present: u8,
    pub major_opcode: u8,
    pub first_event: u8,
    pub first_error: u8,
}

#[repr(C)]
pub struct xcb_randr_get_screen_resources_current_reply_t {
    pub response_type: u8,
    pub pad0: u8,
    pub sequence: u16,
    pub length: u32,
    pub timestamp: xcb_timestamp_t,
    pub config_timestamp: xcb_timestamp_t,
    pub num_crtcs: u16,
    pub num_outputs: u16,
    pub num_modes: u16,
    pub names_len: u16,
    pub pad1: [u8; 8],
}

#[repr(C)]
pub struct xcb_randr_get_crtc_info_reply_t {
    pub response_type: u8,
    pub status: u8,
    pub sequence: u16,
    pub length: u32,
    pub timestamp: xcb_timestamp_t,
    pub x: i16,
    pub y: i16,
    pub width: u16,
    pub height: u16,
    pub mode: u32,
    pub rotation: u16,
    pub rotations: u16,
    pub num_outputs: u16,
    pub num_possible_outputs: u16,
}

const _: () = {
    assert!(std::mem::size_of::<xcb_randr_get_crtc_info_reply_t>() == 32);
};

extern "C" {
    pub static mut xcb_randr_id: xcb_extension_t;

    pub fn xcb_connect(displayname: *const c_char, screenp: *mut c_int) -> *mut xcb_connection_t;
    pub fn xcb_disconnect(c: *mut xcb_connection_t);
    pub fn xcb_connection_has_error(c: *mut xcb_connection_t) -> c_int;
    pub fn xcb_get_file_descriptor(c: *mut xcb_connection_t) -> c_int;
    pub fn xcb_flush(c: *mut xcb_connection_t) -> c_int;
    pub fn xcb_generate_id(c: *mut xcb_connection_t) -> u32;
    pub fn xcb_get_maximum_request_length(c: *mut xcb_connection_t) -> u32;
    pub fn xcb_get_setup(c: *mut xcb_connection_t) -> *const xcb_setup_t;
    pub fn xcb_get_extension_data(
        c: *mut xcb_connection_t,
        ext: *mut xcb_extension_t,
    ) -> *const xcb_query_extension_reply_t;

    pub fn xcb_setup_roots_iterator(r: *const xcb_setup_t) -> xcb_screen_iterator_t;
    pub fn xcb_screen_next(i: *mut xcb_screen_iterator_t);
    pub fn xcb_screen_allowed_depths_iterator(r: *const xcb_screen_t) -> xcb_depth_iterator_t;
    pub fn xcb_depth_next(i: *mut xcb_depth_iterator_t);
    pub fn xcb_depth_visuals_iterator(r: *const xcb_depth_t) -> xcb_visualtype_iterator_t;
    pub fn xcb_visualtype_next(i: *mut xcb_visualtype_iterator_t);

    pub fn xcb_poll_for_event(c: *mut xcb_connection_t) -> *mut xcb_generic_event_t;
    pub fn xcb_poll_for_queued_event(c: *mut xcb_connection_t) -> *mut xcb_generic_event_t;

    pub fn xcb_create_colormap(
        c: *mut xcb_connection_t,
        alloc: u8,
        mid: xcb_colormap_t,
        window: xcb_window_t,
        visual: xcb_visualid_t,
    ) -> xcb_void_cookie_t;
    pub fn xcb_free_colormap(c: *mut xcb_connection_t, cmap: xcb_colormap_t) -> xcb_void_cookie_t;

    pub fn xcb_create_window(
        c: *mut xcb_connection_t,
        depth: u8,
        wid: xcb_window_t,
        parent: xcb_window_t,
        x: i16,
        y: i16,
        width: u16,
        height: u16,
        border_width: u16,
        class: u16,
        visual: xcb_visualid_t,
        value_mask: u32,
        value_list: *const c_void,
    ) -> xcb_void_cookie_t;
    pub fn xcb_destroy_window(c: *mut xcb_connection_t, window: xcb_window_t) -> xcb_void_cookie_t;
    pub fn xcb_map_window(c: *mut xcb_connection_t, window: xcb_window_t) -> xcb_void_cookie_t;
    pub fn xcb_unmap_window(c: *mut xcb_connection_t, window: xcb_window_t) -> xcb_void_cookie_t;
    pub fn xcb_configure_window(
        c: *mut xcb_connection_t,
        window: xcb_window_t,
        value_mask: u16,
        value_list: *const c_void,
    ) -> xcb_void_cookie_t;
    pub fn xcb_change_window_attributes(
        c: *mut xcb_connection_t,
        window: xcb_window_t,
        value_mask: u32,
        value_list: *const c_void,
    ) -> xcb_void_cookie_t;

    pub fn xcb_create_gc(
        c: *mut xcb_connection_t,
        cid: xcb_gcontext_t,
        drawable: xcb_window_t,
        value_mask: u32,
        value_list: *const c_void,
    ) -> xcb_void_cookie_t;
    pub fn xcb_free_gc(c: *mut xcb_connection_t, gc: xcb_gcontext_t) -> xcb_void_cookie_t;
    pub fn xcb_put_image(
        c: *mut xcb_connection_t,
        format: u8,
        drawable: xcb_window_t,
        gc: xcb_gcontext_t,
        width: u16,
        height: u16,
        dst_x: i16,
        dst_y: i16,
        left_pad: u8,
        depth: u8,
        data_len: u32,
        data: *const u8,
    ) -> xcb_void_cookie_t;

    pub fn xcb_intern_atom(
        c: *mut xcb_connection_t,
        only_if_exists: u8,
        name_len: u16,
        name: *const c_char,
    ) -> xcb_intern_atom_cookie_t;
    pub fn xcb_intern_atom_reply(
        c: *mut xcb_connection_t,
        cookie: xcb_intern_atom_cookie_t,
        e: *mut *mut xcb_generic_error_t,
    ) -> *mut xcb_intern_atom_reply_t;

    pub fn xcb_change_property(
        c: *mut xcb_connection_t,
        mode: u8,
        window: xcb_window_t,
        property: xcb_atom_t,
        type_: xcb_atom_t,
        format: u8,
        data_len: u32,
        data: *const c_void,
    ) -> xcb_void_cookie_t;
    pub fn xcb_delete_property(
        c: *mut xcb_connection_t,
        window: xcb_window_t,
        property: xcb_atom_t,
    ) -> xcb_void_cookie_t;
    pub fn xcb_get_property(
        c: *mut xcb_connection_t,
        delete: u8,
        window: xcb_window_t,
        property: xcb_atom_t,
        type_: xcb_atom_t,
        long_offset: u32,
        long_length: u32,
    ) -> xcb_get_property_cookie_t;
    pub fn xcb_get_property_reply(
        c: *mut xcb_connection_t,
        cookie: xcb_get_property_cookie_t,
        e: *mut *mut xcb_generic_error_t,
    ) -> *mut xcb_get_property_reply_t;
    pub fn xcb_get_property_value(r: *const xcb_get_property_reply_t) -> *mut c_void;
    pub fn xcb_get_property_value_length(r: *const xcb_get_property_reply_t) -> c_int;

    pub fn xcb_set_selection_owner(
        c: *mut xcb_connection_t,
        owner: xcb_window_t,
        selection: xcb_atom_t,
        time: xcb_timestamp_t,
    ) -> xcb_void_cookie_t;
    pub fn xcb_get_selection_owner(
        c: *mut xcb_connection_t,
        selection: xcb_atom_t,
    ) -> xcb_get_selection_owner_cookie_t;
    pub fn xcb_get_selection_owner_reply(
        c: *mut xcb_connection_t,
        cookie: xcb_get_selection_owner_cookie_t,
        e: *mut *mut xcb_generic_error_t,
    ) -> *mut xcb_get_selection_owner_reply_t;

    pub fn xcb_send_event(
        c: *mut xcb_connection_t,
        propagate: u8,
        destination: xcb_window_t,
        event_mask: u32,
        event: *const c_char,
    ) -> xcb_void_cookie_t;

    pub fn xcb_query_tree(
        c: *mut xcb_connection_t,
        window: xcb_window_t,
    ) -> xcb_query_tree_cookie_t;
    pub fn xcb_query_tree_reply(
        c: *mut xcb_connection_t,
        cookie: xcb_query_tree_cookie_t,
        e: *mut *mut xcb_generic_error_t,
    ) -> *mut xcb_query_tree_reply_t;

    pub fn xcb_translate_coordinates(
        c: *mut xcb_connection_t,
        src_window: xcb_window_t,
        dst_window: xcb_window_t,
        src_x: i16,
        src_y: i16,
    ) -> xcb_translate_coordinates_cookie_t;
    pub fn xcb_translate_coordinates_reply(
        c: *mut xcb_connection_t,
        cookie: xcb_translate_coordinates_cookie_t,
        e: *mut *mut xcb_generic_error_t,
    ) -> *mut xcb_translate_coordinates_reply_t;

    pub fn xcb_get_keyboard_mapping(
        c: *mut xcb_connection_t,
        first_keycode: xcb_keycode_t,
        count: u8,
    ) -> xcb_get_keyboard_mapping_cookie_t;
    pub fn xcb_get_keyboard_mapping_reply(
        c: *mut xcb_connection_t,
        cookie: xcb_get_keyboard_mapping_cookie_t,
        e: *mut *mut xcb_generic_error_t,
    ) -> *mut xcb_get_keyboard_mapping_reply_t;
    pub fn xcb_get_keyboard_mapping_keysyms(
        r: *const xcb_get_keyboard_mapping_reply_t,
    ) -> *mut xcb_keysym_t;
    pub fn xcb_get_keyboard_mapping_keysyms_length(
        r: *const xcb_get_keyboard_mapping_reply_t,
    ) -> c_int;

    pub fn xcb_randr_select_input(
        c: *mut xcb_connection_t,
        window: xcb_window_t,
        enable: u16,
    ) -> xcb_void_cookie_t;
    pub fn xcb_randr_get_screen_resources_current(
        c: *mut xcb_connection_t,
        window: xcb_window_t,
    ) -> xcb_randr_get_screen_resources_current_cookie_t;
    pub fn xcb_randr_get_screen_resources_current_reply(
        c: *mut xcb_connection_t,
        cookie: xcb_randr_get_screen_resources_current_cookie_t,
        e: *mut *mut xcb_generic_error_t,
    ) -> *mut xcb_randr_get_screen_resources_current_reply_t;
    pub fn xcb_randr_get_screen_resources_current_crtcs(
        r: *const xcb_randr_get_screen_resources_current_reply_t,
    ) -> *mut xcb_randr_crtc_t;
    pub fn xcb_randr_get_screen_resources_current_crtcs_length(
        r: *const xcb_randr_get_screen_resources_current_reply_t,
    ) -> c_int;
    pub fn xcb_randr_get_crtc_info(
        c: *mut xcb_connection_t,
        crtc: xcb_randr_crtc_t,
        config_timestamp: xcb_timestamp_t,
    ) -> xcb_randr_get_crtc_info_cookie_t;
    pub fn xcb_randr_get_crtc_info_reply(
        c: *mut xcb_connection_t,
        cookie: xcb_randr_get_crtc_info_cookie_t,
        e: *mut *mut xcb_generic_error_t,
    ) -> *mut xcb_randr_get_crtc_info_reply_t;
}
