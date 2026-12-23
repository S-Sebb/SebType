// Thin FFI bindings for libsystemd sd-event and sd-bus. Apache-2.0, SebType.
#![allow(dead_code, non_camel_case_types)]

use std::ffi::{c_char, c_int, c_uint, c_void};
use std::mem::size_of;
use std::ptr;

#[repr(C)]
pub struct sd_event {
    _private: [u8; 0],
}

#[repr(C)]
pub struct sd_event_source {
    _private: [u8; 0],
}

#[repr(C)]
pub struct sd_bus {
    _private: [u8; 0],
}

#[repr(C)]
pub struct sd_bus_slot {
    _private: [u8; 0],
}

#[repr(C)]
pub struct sd_bus_message {
    _private: [u8; 0],
}

#[repr(C)]
pub struct sd_bus_creds {
    _private: [u8; 0],
}

#[repr(C)]
pub struct signalfd_siginfo {
    _private: [u8; 128],
}

#[repr(C)]
pub struct sd_bus_error {
    pub name: *const c_char,
    pub message: *const c_char,
    pub _need_free: c_int,
}

pub const SD_EVENT_OFF: c_int = 0;
pub const SD_EVENT_ON: c_int = 1;
pub const SD_EVENT_ONESHOT: c_int = -1;

pub const SD_BUS_NAME_ALLOW_REPLACEMENT: u64 = 1 << 1;
pub const SD_BUS_NAME_REPLACE_EXISTING: u64 = 1 << 0;

pub const SD_BUS_CREDS_PID: u64 = 1 << 0;
pub const SD_BUS_CREDS_COMM: u64 = 1 << 12;

pub const SD_BUS_VTABLE_UNPRIVILEGED: u64 = 1 << 2;
pub const SD_BUS_VTABLE_PROPERTY_CONST: u64 = 1 << 4;

pub const _SD_BUS_VTABLE_START: u8 = b'<';
pub const _SD_BUS_VTABLE_END: u8 = b'>';
pub const _SD_BUS_VTABLE_METHOD: u8 = b'M';
pub const _SD_BUS_VTABLE_SIGNAL: u8 = b'S';
pub const _SD_BUS_VTABLE_PROPERTY: u8 = b'P';
pub const _SD_BUS_VTABLE_WRITABLE_PROPERTY: u8 = b'W';
pub const _SD_BUS_VTABLE_PARAM_NAMES: u64 = 1 << 0;

pub const SD_BUS_ERROR_FAILED: &[u8] = b"org.freedesktop.DBus.Error.Failed\0";
pub const SD_BUS_ERROR_INVALID_ARGS: &[u8] = b"org.freedesktop.DBus.Error.InvalidArgs\0";
pub const SD_BUS_ERROR_ACCESS_DENIED: &[u8] = b"org.freedesktop.DBus.Error.AccessDenied\0";
pub const SD_BUS_ERROR_UNKNOWN_PROPERTY: &[u8] = b"org.freedesktop.DBus.Error.UnknownProperty\0";

pub type sd_event_io_handler_t =
    Option<unsafe extern "C" fn(*mut sd_event_source, c_int, u32, *mut c_void) -> c_int>;
pub type sd_event_time_handler_t =
    Option<unsafe extern "C" fn(*mut sd_event_source, u64, *mut c_void) -> c_int>;
pub type sd_event_signal_handler_t = Option<
    unsafe extern "C" fn(*mut sd_event_source, *const signalfd_siginfo, *mut c_void) -> c_int,
>;
pub type sd_event_handler_t = Option<unsafe extern "C" fn(*mut sd_event_source, *mut c_void) -> c_int>;

pub type sd_bus_message_handler_t =
    Option<unsafe extern "C" fn(*mut sd_bus_message, *mut c_void, *mut sd_bus_error) -> c_int>;
pub type sd_bus_property_get_t = Option<
    unsafe extern "C" fn(
        *mut sd_bus,
        *const c_char,
        *const c_char,
        *const c_char,
        *mut sd_bus_message,
        *mut c_void,
        *mut sd_bus_error,
    ) -> c_int,
>;
pub type sd_bus_property_set_t = Option<
    unsafe extern "C" fn(
        *mut sd_bus,
        *const c_char,
        *const c_char,
        *const c_char,
        *mut sd_bus_message,
        *mut c_void,
        *mut sd_bus_error,
    ) -> c_int,
>;

#[repr(C)]
#[derive(Copy, Clone)]
pub struct sd_bus_vtable_start {
    pub element_size: usize,
    pub features: u64,
    pub vtable_format_reference: *const c_uint,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct sd_bus_vtable_end {
    pub _reserved: usize,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct sd_bus_vtable_method {
    pub member: *const c_char,
    pub signature: *const c_char,
    pub result: *const c_char,
    pub handler: sd_bus_message_handler_t,
    pub offset: usize,
    pub names: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct sd_bus_vtable_signal {
    pub member: *const c_char,
    pub signature: *const c_char,
    pub names: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct sd_bus_vtable_property {
    pub member: *const c_char,
    pub signature: *const c_char,
    pub get: sd_bus_property_get_t,
    pub set: sd_bus_property_set_t,
    pub offset: usize,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub union sd_bus_vtable_union {
    pub start: sd_bus_vtable_start,
    pub end: sd_bus_vtable_end,
    pub method: sd_bus_vtable_method,
    pub signal: sd_bus_vtable_signal,
    pub property: sd_bus_vtable_property,
    pub zero: [usize; 6],
}

/// Exact ABI match for `struct sd_bus_vtable` (56 bytes, align 8 on 64-bit Linux).
#[repr(C)]
#[derive(Copy, Clone)]
pub struct sd_bus_vtable {
    pub type_and_flags: u64,
    pub x: sd_bus_vtable_union,
}

// SAFETY: sd_bus_vtable entries are read-only static descriptor tables.
unsafe impl Sync for sd_bus_vtable {}

const _: () = {
    assert!(size_of::<sd_bus_vtable>() == 56);
    assert!(size_of::<sd_bus_error>() == 24);
};

#[cfg(target_endian = "little")]
const fn pack_type_flags(ty: u8, flags: u64) -> u64 {
    (ty as u64) | ((flags & 0x00ff_ffff_ffff_ffff) << 8)
}

#[cfg(target_endian = "big")]
const fn pack_type_flags(ty: u8, flags: u64) -> u64 {
    ((ty as u64) << 56) | (flags & 0x00ff_ffff_ffff_ffff)
}

pub const fn vtable_start(flags: u64) -> sd_bus_vtable {
    sd_bus_vtable {
        type_and_flags: pack_type_flags(_SD_BUS_VTABLE_START, flags),
        x: sd_bus_vtable_union {
            start: sd_bus_vtable_start {
                element_size: size_of::<sd_bus_vtable>(),
                features: _SD_BUS_VTABLE_PARAM_NAMES,
                vtable_format_reference: &raw const sd_bus_object_vtable_format,
            },
        },
    }
}

pub const fn vtable_end() -> sd_bus_vtable {
    sd_bus_vtable {
        type_and_flags: pack_type_flags(_SD_BUS_VTABLE_END, 0),
        x: sd_bus_vtable_union { zero: [0; 6] },
    }
}

pub const fn vtable_method(
    member: &'static [u8],
    signature: &'static [u8],
    result: &'static [u8],
    handler: unsafe extern "C" fn(*mut sd_bus_message, *mut c_void, *mut sd_bus_error) -> c_int,
    flags: u64,
) -> sd_bus_vtable {
    sd_bus_vtable {
        type_and_flags: pack_type_flags(_SD_BUS_VTABLE_METHOD, flags),
        x: sd_bus_vtable_union {
            method: sd_bus_vtable_method {
                member: member.as_ptr() as *const c_char,
                signature: signature.as_ptr() as *const c_char,
                result: result.as_ptr() as *const c_char,
                handler: Some(handler),
                offset: 0,
                names: c"".as_ptr(),
            },
        },
    }
}

pub const fn vtable_signal(
    member: &'static [u8],
    signature: &'static [u8],
    flags: u64,
) -> sd_bus_vtable {
    let mut u = sd_bus_vtable_union { zero: [0; 6] };
    u.signal = sd_bus_vtable_signal {
        member: member.as_ptr() as *const c_char,
        signature: signature.as_ptr() as *const c_char,
        names: c"".as_ptr(),
    };
    sd_bus_vtable {
        type_and_flags: pack_type_flags(_SD_BUS_VTABLE_SIGNAL, flags),
        x: u,
    }
}

pub const fn vtable_property(
    member: &'static [u8],
    signature: &'static [u8],
    get: unsafe extern "C" fn(
        *mut sd_bus,
        *const c_char,
        *const c_char,
        *const c_char,
        *mut sd_bus_message,
        *mut c_void,
        *mut sd_bus_error,
    ) -> c_int,
    flags: u64,
) -> sd_bus_vtable {
    let mut u = sd_bus_vtable_union { zero: [0; 6] };
    u.property = sd_bus_vtable_property {
        member: member.as_ptr() as *const c_char,
        signature: signature.as_ptr() as *const c_char,
        get: Some(get),
        set: None,
        offset: 0,
    };
    sd_bus_vtable {
        type_and_flags: pack_type_flags(_SD_BUS_VTABLE_PROPERTY, flags),
        x: u,
    }
}

pub const fn vtable_writable_property(
    member: &'static [u8],
    signature: &'static [u8],
    get: unsafe extern "C" fn(
        *mut sd_bus,
        *const c_char,
        *const c_char,
        *const c_char,
        *mut sd_bus_message,
        *mut c_void,
        *mut sd_bus_error,
    ) -> c_int,
    set: unsafe extern "C" fn(
        *mut sd_bus,
        *const c_char,
        *const c_char,
        *const c_char,
        *mut sd_bus_message,
        *mut c_void,
        *mut sd_bus_error,
    ) -> c_int,
    flags: u64,
) -> sd_bus_vtable {
    let mut u = sd_bus_vtable_union { zero: [0; 6] };
    u.property = sd_bus_vtable_property {
        member: member.as_ptr() as *const c_char,
        signature: signature.as_ptr() as *const c_char,
        get: Some(get),
        set: Some(set),
        offset: 0,
    };
    sd_bus_vtable {
        type_and_flags: pack_type_flags(_SD_BUS_VTABLE_WRITABLE_PROPERTY, flags),
        x: u,
    }
}

extern "C" {
    pub static sd_bus_object_vtable_format: c_uint;

    // sd-event
    pub fn sd_event_default(e: *mut *mut sd_event) -> c_int;
    pub fn sd_event_new(e: *mut *mut sd_event) -> c_int;
    pub fn sd_event_unref(e: *mut sd_event) -> *mut sd_event;
    pub fn sd_event_loop(e: *mut sd_event) -> c_int;
    pub fn sd_event_exit(e: *mut sd_event, code: c_int) -> c_int;
    pub fn sd_event_now(e: *mut sd_event, clock: c_int, usec: *mut u64) -> c_int;

    pub fn sd_event_add_io(
        e: *mut sd_event,
        s: *mut *mut sd_event_source,
        fd: c_int,
        events: u32,
        callback: sd_event_io_handler_t,
        userdata: *mut c_void,
    ) -> c_int;
    pub fn sd_event_add_time(
        e: *mut sd_event,
        s: *mut *mut sd_event_source,
        clock: c_int,
        usec: u64,
        accuracy: u64,
        callback: sd_event_time_handler_t,
        userdata: *mut c_void,
    ) -> c_int;
    pub fn sd_event_add_signal(
        e: *mut sd_event,
        s: *mut *mut sd_event_source,
        sig: c_int,
        callback: sd_event_signal_handler_t,
        userdata: *mut c_void,
    ) -> c_int;
    pub fn sd_event_add_defer(
        e: *mut sd_event,
        s: *mut *mut sd_event_source,
        callback: sd_event_handler_t,
        userdata: *mut c_void,
    ) -> c_int;

    pub fn sd_event_source_unref(s: *mut sd_event_source) -> *mut sd_event_source;
    pub fn sd_event_source_set_prepare(
        s: *mut sd_event_source,
        callback: sd_event_handler_t,
    ) -> c_int;
    pub fn sd_event_source_set_io_events(s: *mut sd_event_source, events: u32) -> c_int;
    pub fn sd_event_source_set_time(s: *mut sd_event_source, usec: u64) -> c_int;
    pub fn sd_event_source_set_enabled(s: *mut sd_event_source, enabled: c_int) -> c_int;
    pub fn sd_event_source_get_enabled(s: *mut sd_event_source, enabled: *mut c_int) -> c_int;

    // sd-bus
    pub fn sd_bus_open_user(ret: *mut *mut sd_bus) -> c_int;
    pub fn sd_bus_unref(bus: *mut sd_bus) -> *mut sd_bus;
    pub fn sd_bus_flush_close_unref(bus: *mut sd_bus) -> *mut sd_bus;
    pub fn sd_bus_attach_event(bus: *mut sd_bus, e: *mut sd_event, priority: c_int) -> c_int;
    pub fn sd_bus_detach_event(bus: *mut sd_bus) -> c_int;
    pub fn sd_bus_get_unique_name(bus: *mut sd_bus, unique: *mut *const c_char) -> c_int;
    pub fn sd_bus_get_current_message(bus: *mut sd_bus) -> *mut sd_bus_message;

    pub fn sd_bus_request_name(bus: *mut sd_bus, name: *const c_char, flags: u64) -> c_int;
    pub fn sd_bus_release_name(bus: *mut sd_bus, name: *const c_char) -> c_int;

    pub fn sd_bus_add_object_vtable(
        bus: *mut sd_bus,
        slot: *mut *mut sd_bus_slot,
        path: *const c_char,
        interface: *const c_char,
        vtable: *const sd_bus_vtable,
        userdata: *mut c_void,
    ) -> c_int;
    pub fn sd_bus_match_signal(
        bus: *mut sd_bus,
        ret: *mut *mut sd_bus_slot,
        sender: *const c_char,
        path: *const c_char,
        interface: *const c_char,
        member: *const c_char,
        callback: sd_bus_message_handler_t,
        userdata: *mut c_void,
    ) -> c_int;
    pub fn sd_bus_slot_unref(slot: *mut sd_bus_slot) -> *mut sd_bus_slot;

    pub fn sd_bus_call_method_async(
        bus: *mut sd_bus,
        slot: *mut *mut sd_bus_slot,
        destination: *const c_char,
        path: *const c_char,
        interface: *const c_char,
        member: *const c_char,
        callback: sd_bus_message_handler_t,
        userdata: *mut c_void,
        types: *const c_char,
        ...
    ) -> c_int;
    pub fn sd_bus_emit_signal(
        bus: *mut sd_bus,
        path: *const c_char,
        interface: *const c_char,
        member: *const c_char,
        types: *const c_char,
        ...
    ) -> c_int;
    pub fn sd_bus_reply_method_return(
        call: *mut sd_bus_message,
        types: *const c_char,
        ...
    ) -> c_int;
    pub fn sd_bus_send(bus: *mut sd_bus, m: *mut sd_bus_message, cookie: *mut u64) -> c_int;

    pub fn sd_bus_message_new_signal(
        bus: *mut sd_bus,
        m: *mut *mut sd_bus_message,
        path: *const c_char,
        interface: *const c_char,
        member: *const c_char,
    ) -> c_int;
    pub fn sd_bus_message_new_method_return(
        call: *mut sd_bus_message,
        m: *mut *mut sd_bus_message,
    ) -> c_int;
    pub fn sd_bus_message_set_destination(
        m: *mut sd_bus_message,
        destination: *const c_char,
    ) -> c_int;
    pub fn sd_bus_message_get_sender(m: *mut sd_bus_message) -> *const c_char;
    pub fn sd_bus_message_is_method_error(
        m: *mut sd_bus_message,
        name: *const c_char,
    ) -> c_int;
    pub fn sd_bus_message_get_error(m: *mut sd_bus_message) -> *const sd_bus_error;
    pub fn sd_bus_message_unref(m: *mut sd_bus_message) -> *mut sd_bus_message;

    pub fn sd_bus_message_read(m: *mut sd_bus_message, types: *const c_char, ...) -> c_int;
    pub fn sd_bus_message_read_basic(
        m: *mut sd_bus_message,
        ty: c_char,
        p: *mut c_void,
    ) -> c_int;
    pub fn sd_bus_message_append(m: *mut sd_bus_message, types: *const c_char, ...) -> c_int;
    pub fn sd_bus_message_append_basic(
        m: *mut sd_bus_message,
        ty: c_char,
        p: *const c_void,
    ) -> c_int;
    pub fn sd_bus_message_append_array(
        m: *mut sd_bus_message,
        ty: c_char,
        ptr: *const c_void,
        size: usize,
    ) -> c_int;
    pub fn sd_bus_message_open_container(
        m: *mut sd_bus_message,
        ty: c_char,
        contents: *const c_char,
    ) -> c_int;
    pub fn sd_bus_message_close_container(m: *mut sd_bus_message) -> c_int;
    pub fn sd_bus_message_enter_container(
        m: *mut sd_bus_message,
        ty: c_char,
        contents: *const c_char,
    ) -> c_int;
    pub fn sd_bus_message_exit_container(m: *mut sd_bus_message) -> c_int;
    pub fn sd_bus_message_peek_type(
        m: *mut sd_bus_message,
        ty: *mut c_char,
        contents: *mut *const c_char,
    ) -> c_int;
    pub fn sd_bus_message_skip(m: *mut sd_bus_message, types: *const c_char) -> c_int;
    pub fn sd_bus_message_at_end(m: *mut sd_bus_message, complete: c_int) -> c_int;

    pub fn sd_bus_query_sender_creds(
        m: *mut sd_bus_message,
        mask: u64,
        creds: *mut *mut sd_bus_creds,
    ) -> c_int;
    pub fn sd_bus_creds_get_pid(c: *mut sd_bus_creds, pid: *mut i32) -> c_int;
    pub fn sd_bus_creds_get_comm(c: *mut sd_bus_creds, comm: *mut *const c_char) -> c_int;
    pub fn sd_bus_creds_unref(c: *mut sd_bus_creds) -> *mut sd_bus_creds;

    pub fn sd_bus_error_set(
        e: *mut sd_bus_error,
        name: *const c_char,
        message: *const c_char,
    ) -> c_int;
    pub fn sd_bus_error_setf(
        e: *mut sd_bus_error,
        name: *const c_char,
        format: *const c_char,
        ...
    ) -> c_int;
}

/// Unrefs and clears a non-null `sd_event_source*` slot.
///
/// # Safety
/// `*slot` must be null or a valid, uniquely owned `sd_event_source` reference.
pub unsafe fn unref_event_source(slot: &mut *mut sd_event_source) {
    if !slot.is_null() {
        sd_event_source_unref(*slot);
        *slot = ptr::null_mut();
    }
}

/// Unrefs and clears a non-null `sd_bus_slot*` slot.
///
/// # Safety
/// `*slot` must be null or a valid, uniquely owned `sd_bus_slot` reference.
pub unsafe fn unref_bus_slot(slot: &mut *mut sd_bus_slot) {
    if !slot.is_null() {
        sd_bus_slot_unref(*slot);
        *slot = ptr::null_mut();
    }
}
