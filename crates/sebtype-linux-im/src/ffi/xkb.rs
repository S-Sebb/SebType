// Thin FFI bindings for libxkbcommon. Apache-2.0, SebType.
#![allow(dead_code, non_camel_case_types)]

use std::ffi::{c_char, c_int};

pub type xkb_keycode_t = u32;
pub type xkb_keysym_t = u32;
pub type xkb_layout_index_t = u32;
pub type xkb_mod_index_t = u32;
pub type xkb_mod_mask_t = u32;

pub const XKB_MOD_INVALID: xkb_mod_index_t = 0xffff_ffff;
pub const XKB_KEY_NO_SYMBOL: xkb_keysym_t = 0x0000_0000;
pub const XKB_CONTEXT_NO_FLAGS: u32 = 0;
pub const XKB_KEYMAP_FORMAT_TEXT_V1: u32 = 1;
pub const XKB_KEYMAP_COMPILE_NO_FLAGS: u32 = 0;
pub const XKB_STATE_MODS_LOCKED: u32 = 1 << 2;
pub const XKB_STATE_MODS_EFFECTIVE: u32 = 1 << 3;

pub const XKB_MOD_NAME_SHIFT: &[u8] = b"Shift\0";
pub const XKB_MOD_NAME_CAPS: &[u8] = b"Lock\0";
pub const XKB_MOD_NAME_CTRL: &[u8] = b"Control\0";
pub const XKB_MOD_NAME_ALT: &[u8] = b"Mod1\0";
pub const XKB_MOD_NAME_LOGO: &[u8] = b"Mod4\0";

#[repr(C)]
pub struct xkb_context {
    _private: [u8; 0],
}
#[repr(C)]
pub struct xkb_keymap {
    _private: [u8; 0],
}
#[repr(C)]
pub struct xkb_state {
    _private: [u8; 0],
}

#[repr(C)]
pub struct xkb_rule_names {
    pub rules: *const c_char,
    pub model: *const c_char,
    pub layout: *const c_char,
    pub variant: *const c_char,
    pub options: *const c_char,
}

extern "C" {
    pub fn xkb_context_new(flags: u32) -> *mut xkb_context;
    pub fn xkb_context_unref(context: *mut xkb_context);

    pub fn xkb_keymap_new_from_string(
        context: *mut xkb_context,
        string: *const c_char,
        format: u32,
        flags: u32,
    ) -> *mut xkb_keymap;
    pub fn xkb_keymap_new_from_names(
        context: *mut xkb_context,
        names: *const xkb_rule_names,
        flags: u32,
    ) -> *mut xkb_keymap;
    pub fn xkb_keymap_unref(keymap: *mut xkb_keymap);
    pub fn xkb_keymap_mod_get_index(
        keymap: *mut xkb_keymap,
        name: *const c_char,
    ) -> xkb_mod_index_t;
    pub fn xkb_keymap_key_repeats(keymap: *mut xkb_keymap, key: xkb_keycode_t) -> c_int;

    pub fn xkb_state_new(keymap: *mut xkb_keymap) -> *mut xkb_state;
    pub fn xkb_state_unref(state: *mut xkb_state);
    pub fn xkb_state_update_mask(
        state: *mut xkb_state,
        depressed_mods: xkb_mod_mask_t,
        latched_mods: xkb_mod_mask_t,
        locked_mods: xkb_mod_mask_t,
        depressed_layout: xkb_layout_index_t,
        latched_layout: xkb_layout_index_t,
        locked_layout: xkb_layout_index_t,
    ) -> u32;
    pub fn xkb_state_mod_index_is_active(
        state: *mut xkb_state,
        idx: xkb_mod_index_t,
        ty: u32,
    ) -> c_int;
    pub fn xkb_state_key_get_one_sym(state: *mut xkb_state, key: xkb_keycode_t) -> xkb_keysym_t;

    pub fn xkb_keysym_to_upper(ks: xkb_keysym_t) -> xkb_keysym_t;
}
