// Thin FFI bindings to libpng16 simplified API (zero setjmp/longjmp). Apache-2.0, SebType.
#![allow(dead_code, non_camel_case_types)]

use std::ffi::{c_char, c_int, c_void};
use std::mem::size_of;

pub const PNG_IMAGE_VERSION: u32 = 1;
pub const PNG_FORMAT_RGBA: u32 = 3;

#[repr(C)]
pub struct png_image {
    pub opaque: *mut c_void,
    pub version: u32,
    pub width: u32,
    pub height: u32,
    pub format: u32,
    pub flags: u32,
    pub colormap_entries: u32,
    pub warning_or_error: u32,
    pub message: [c_char; 64],
}

const _: () = {
    assert!(size_of::<png_image>() == 104);
};

impl Default for png_image {
    fn default() -> Self {
        Self {
            opaque: std::ptr::null_mut(),
            version: PNG_IMAGE_VERSION,
            width: 0,
            height: 0,
            format: 0,
            flags: 0,
            colormap_entries: 0,
            warning_or_error: 0,
            message: [0; 64],
        }
    }
}

extern "C" {
    pub fn png_image_begin_read_from_file(
        image: *mut png_image,
        file_name: *const c_char,
    ) -> c_int;
    pub fn png_image_finish_read(
        image: *mut png_image,
        background: *const c_void,
        buffer: *mut c_void,
        row_stride: i32,
        colormap: *mut c_void,
    ) -> c_int;
    pub fn png_image_write_to_file(
        image: *mut png_image,
        file: *const c_char,
        convert_to_8bit: c_int,
        buffer: *const c_void,
        row_stride: i32,
        colormap: *const c_void,
    ) -> c_int;
    pub fn png_image_free(image: *mut png_image);
}
