// Thin FFI bindings for libcairo, libpango-1.0, libpangocairo-1.0, and libgobject-2.0.
// Apache-2.0, SebType.
#![allow(dead_code, non_camel_case_types)]

use std::ffi::{c_char, c_int, c_void};

#[repr(C)]
pub struct cairo_t {
    _private: [u8; 0],
}
#[repr(C)]
pub struct cairo_surface_t {
    _private: [u8; 0],
}
#[repr(C)]
pub struct cairo_pattern_t {
    _private: [u8; 0],
}
#[repr(C)]
pub struct cairo_font_options_t {
    _private: [u8; 0],
}
#[repr(C)]
pub struct PangoContext {
    _private: [u8; 0],
}
#[repr(C)]
pub struct PangoLayout {
    _private: [u8; 0],
}
#[repr(C)]
pub struct PangoFontDescription {
    _private: [u8; 0],
}
#[repr(C)]
pub struct PangoLanguage {
    _private: [u8; 0],
}

#[repr(C)]
#[derive(Copy, Clone, Default)]
pub struct PangoRectangle {
    pub x: c_int,
    pub y: c_int,
    pub width: c_int,
    pub height: c_int,
}

/// Bitfield struct matching `PangoLogAttr` (4 bytes; bit 4 = `is_cursor_position`).
#[repr(C)]
#[derive(Copy, Clone, Default)]
pub struct PangoLogAttr {
    pub bits: u32,
}

impl PangoLogAttr {
    pub fn is_cursor_position(self) -> bool {
        (self.bits & 0x0000_0010) != 0
    }
}

pub const CAIRO_FORMAT_ARGB32: c_int = 0;
pub const CAIRO_STATUS_SUCCESS: c_int = 0;
pub const CAIRO_ANTIALIAS_GRAY: c_int = 2;
pub const CAIRO_ANTIALIAS_BEST: c_int = 6;
pub const CAIRO_HINT_STYLE_SLIGHT: c_int = 2;
pub const CAIRO_HINT_METRICS_ON: c_int = 2;
pub const CAIRO_OPERATOR_CLEAR: c_int = 0;
pub const CAIRO_OPERATOR_OVER: c_int = 2;
pub const CAIRO_LINE_CAP_ROUND: c_int = 1;
pub const CAIRO_LINE_JOIN_ROUND: c_int = 1;
pub const CAIRO_FILTER_BEST: c_int = 2;

pub const PANGO_SCALE: c_int = 1024;
pub const PANGO_WEIGHT_NORMAL: c_int = 400;
pub const PANGO_STYLE_NORMAL: c_int = 0;
pub const PANGO_ELLIPSIZE_NONE: c_int = 0;
pub const PANGO_ELLIPSIZE_END: c_int = 3;

extern "C" {
    // cairo
    pub fn cairo_format_stride_for_width(format: c_int, width: c_int) -> c_int;
    pub fn cairo_image_surface_create(
        format: c_int,
        width: c_int,
        height: c_int,
    ) -> *mut cairo_surface_t;
    pub fn cairo_image_surface_create_for_data(
        data: *mut u8,
        format: c_int,
        width: c_int,
        height: c_int,
        stride: c_int,
    ) -> *mut cairo_surface_t;
    pub fn cairo_image_surface_create_from_png(filename: *const c_char) -> *mut cairo_surface_t;
    pub fn cairo_image_surface_get_width(surface: *mut cairo_surface_t) -> c_int;
    pub fn cairo_image_surface_get_height(surface: *mut cairo_surface_t) -> c_int;
    pub fn cairo_surface_status(surface: *mut cairo_surface_t) -> c_int;
    pub fn cairo_surface_write_to_png(
        surface: *mut cairo_surface_t,
        filename: *const c_char,
    ) -> c_int;
    pub fn cairo_surface_flush(surface: *mut cairo_surface_t);
    pub fn cairo_surface_destroy(surface: *mut cairo_surface_t);

    pub fn cairo_create(target: *mut cairo_surface_t) -> *mut cairo_t;
    pub fn cairo_destroy(cr: *mut cairo_t);
    pub fn cairo_save(cr: *mut cairo_t);
    pub fn cairo_restore(cr: *mut cairo_t);
    pub fn cairo_scale(cr: *mut cairo_t, sx: f64, sy: f64);
    pub fn cairo_translate(cr: *mut cairo_t, tx: f64, ty: f64);
    pub fn cairo_set_antialias(cr: *mut cairo_t, antialias: c_int);
    pub fn cairo_set_operator(cr: *mut cairo_t, op: c_int);
    pub fn cairo_set_source_rgba(cr: *mut cairo_t, r: f64, g: f64, b: f64, a: f64);
    pub fn cairo_set_source_surface(
        cr: *mut cairo_t,
        surface: *mut cairo_surface_t,
        x: f64,
        y: f64,
    );
    pub fn cairo_get_source(cr: *mut cairo_t) -> *mut cairo_pattern_t;
    pub fn cairo_pattern_set_filter(pattern: *mut cairo_pattern_t, filter: c_int);
    pub fn cairo_set_line_width(cr: *mut cairo_t, width: f64);
    pub fn cairo_set_line_cap(cr: *mut cairo_t, line_cap: c_int);
    pub fn cairo_set_line_join(cr: *mut cairo_t, line_join: c_int);
    pub fn cairo_paint(cr: *mut cairo_t);
    pub fn cairo_new_sub_path(cr: *mut cairo_t);
    pub fn cairo_arc(cr: *mut cairo_t, xc: f64, yc: f64, radius: f64, angle1: f64, angle2: f64);
    pub fn cairo_close_path(cr: *mut cairo_t);
    pub fn cairo_rectangle(cr: *mut cairo_t, x: f64, y: f64, width: f64, height: f64);
    pub fn cairo_move_to(cr: *mut cairo_t, x: f64, y: f64);
    pub fn cairo_line_to(cr: *mut cairo_t, x: f64, y: f64);
    pub fn cairo_fill(cr: *mut cairo_t);
    pub fn cairo_fill_preserve(cr: *mut cairo_t);
    pub fn cairo_stroke(cr: *mut cairo_t);

    pub fn cairo_font_options_create() -> *mut cairo_font_options_t;
    pub fn cairo_font_options_set_antialias(options: *mut cairo_font_options_t, antialias: c_int);
    pub fn cairo_font_options_set_hint_style(options: *mut cairo_font_options_t, hint_style: c_int);
    pub fn cairo_font_options_set_hint_metrics(
        options: *mut cairo_font_options_t,
        hint_metrics: c_int,
    );
    pub fn cairo_font_options_destroy(options: *mut cairo_font_options_t);

    // pango + pangocairo + gobject
    pub fn pango_font_description_new() -> *mut PangoFontDescription;
    pub fn pango_font_description_set_family(
        desc: *mut PangoFontDescription,
        family: *const c_char,
    );
    pub fn pango_font_description_set_weight(desc: *mut PangoFontDescription, weight: c_int);
    pub fn pango_font_description_set_style(desc: *mut PangoFontDescription, style: c_int);
    pub fn pango_font_description_set_absolute_size(desc: *mut PangoFontDescription, size: f64);
    pub fn pango_font_description_free(desc: *mut PangoFontDescription);

    pub fn pango_language_from_string(language: *const c_char) -> *mut PangoLanguage;
    pub fn pango_context_set_language(context: *mut PangoContext, language: *mut PangoLanguage);
    pub fn pango_cairo_context_set_font_options(
        context: *mut PangoContext,
        options: *const cairo_font_options_t,
    );
    pub fn pango_cairo_create_layout(cr: *mut cairo_t) -> *mut PangoLayout;
    pub fn pango_cairo_update_layout(cr: *mut cairo_t, layout: *mut PangoLayout);
    pub fn pango_cairo_show_layout(cr: *mut cairo_t, layout: *mut PangoLayout);
    pub fn pango_layout_get_context(layout: *mut PangoLayout) -> *mut PangoContext;
    pub fn pango_layout_set_font_description(
        layout: *mut PangoLayout,
        desc: *const PangoFontDescription,
    );
    pub fn pango_layout_set_text(layout: *mut PangoLayout, text: *const c_char, length: c_int);
    pub fn pango_layout_set_width(layout: *mut PangoLayout, width: c_int);
    pub fn pango_layout_set_ellipsize(layout: *mut PangoLayout, ellipsize: c_int);
    pub fn pango_layout_get_extents(
        layout: *mut PangoLayout,
        ink_rect: *mut PangoRectangle,
        logical_rect: *mut PangoRectangle,
    );
    pub fn pango_layout_get_log_attrs_readonly(
        layout: *mut PangoLayout,
        n_attrs: *mut c_int,
    ) -> *const PangoLogAttr;

    pub fn g_object_unref(object: *mut c_void);
}
