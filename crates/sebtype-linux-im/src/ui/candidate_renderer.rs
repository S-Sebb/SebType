// SebType Linux daemon: Cairo + Pango ARGB32 software renderer for Picnic & KDE System popups.
// Apache-2.0, SebType.
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use sebtype_core::{ExpandedGridMetrics, Lang, Page, Preedit, EXPANDED_ROWS};

use crate::ui::candidate_layout::{
    breeze_light_colors, parse_kde_globals, CandidateCell, CandidateConfig, CandidateLayout,
    KdeColors, UiBox,
};

#[cfg(has_system_libs)]
use std::f64::consts::PI;
#[cfg(has_system_libs)]
use std::ffi::{c_char, c_int, c_void, CString};
#[cfg(has_system_libs)]
use std::ptr;

#[cfg(has_system_libs)]
use sebtype_core::keycap;

#[cfg(has_system_libs)]
use crate::ffi::cairo_pango as cp;
#[cfg(has_system_libs)]
use crate::ui::candidate_layout::{kde_system_palette, mix_color, picnic_palette, Palette};

#[derive(Debug, Default, Clone)]
pub struct RenderedBuffer {
    logical_width: i32,
    logical_height: i32,
    phys_width: i32,
    phys_height: i32,
    stride: i32,
    scale: f32,
    argb32: Vec<u8>,
}

impl RenderedBuffer {
    pub fn new(
        logical_width: i32,
        logical_height: i32,
        phys_width: i32,
        phys_height: i32,
        stride: i32,
        scale: f32,
        argb32: Vec<u8>,
    ) -> Option<Self> {
        if logical_width <= 0
            || logical_height <= 0
            || phys_width <= 0
            || phys_height <= 0
            || stride <= 0
            || !scale.is_finite()
            || scale <= 0.0
        {
            return None;
        }
        let min_stride = (phys_width as usize).checked_mul(4)?;
        if (stride as usize) < min_stride {
            return None;
        }
        let required = (stride as usize).checked_mul(phys_height as usize)?;
        if argb32.len() < required {
            return None;
        }
        Some(Self {
            logical_width,
            logical_height,
            phys_width,
            phys_height,
            stride,
            scale,
            argb32,
        })
    }

    pub fn logical_width(&self) -> i32 {
        self.logical_width
    }

    pub fn logical_height(&self) -> i32 {
        self.logical_height
    }

    pub fn phys_width(&self) -> i32 {
        self.phys_width
    }

    pub fn phys_height(&self) -> i32 {
        self.phys_height
    }

    pub fn stride(&self) -> i32 {
        self.stride
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    pub fn argb32(&self) -> &[u8] {
        &self.argb32
    }

    pub fn is_empty(&self) -> bool {
        if self.phys_width <= 0 || self.phys_height <= 0 || self.stride <= 0 {
            return true;
        }
        let Some(min_stride) = (self.phys_width as usize).checked_mul(4) else {
            return true;
        };
        if (self.stride as usize) < min_stride {
            return true;
        }
        let Some(required) = (self.stride as usize).checked_mul(self.phys_height as usize) else {
            return true;
        };
        required == 0 || self.argb32.len() < required
    }

    #[cfg(has_system_libs)]
    pub fn save_png(&self, path: &str) -> bool {
        if self.is_empty() {
            return false;
        }
        let Ok(c_path) = CString::new(path) else {
            return false;
        };
        let mut copy = self.argb32.clone();
        // SAFETY: `copy` holds `phys_height * stride` ARGB32 bytes; `surf` is destroyed before
        // `copy` is dropped, and `c_path` is NUL-terminated.
        unsafe {
            let surf = cp::cairo_image_surface_create_for_data(
                copy.as_mut_ptr(),
                cp::CAIRO_FORMAT_ARGB32,
                self.phys_width,
                self.phys_height,
                self.stride,
            );
            if cp::cairo_surface_status(surf) != cp::CAIRO_STATUS_SUCCESS {
                cp::cairo_surface_destroy(surf);
                return false;
            }
            let st = cp::cairo_surface_write_to_png(surf, c_path.as_ptr());
            cp::cairo_surface_destroy(surf);
            st == cp::CAIRO_STATUS_SUCCESS
        }
    }

    #[cfg(not(has_system_libs))]
    pub fn save_png(&self, _path: &str) -> bool {
        false
    }
}

pub struct RenderState {
    pub preedit: Preedit,
    pub preedit_in_panel: bool,
    pub aux: String,
    pub page: Page,
    pub lang: Lang,
    pub ui_lang: Lang,
    pub traditional: bool,
    pub keep_width: f32,
    pub max_width: f32,
    pub expanded: bool,
    pub max_rows: i32,
    pub forced_cols: i32,
}

impl Default for RenderState {
    fn default() -> Self {
        Self {
            preedit: Preedit::default(),
            preedit_in_panel: false,
            aux: String::new(),
            page: Page::default(),
            lang: Lang::Chinese,
            ui_lang: Lang::English,
            traditional: false,
            keep_width: 0.0,
            max_width: 10000.0,
            expanded: false,
            max_rows: EXPANDED_ROWS,
            forced_cols: 0,
        }
    }
}

impl Clone for RenderState {
    fn clone(&self) -> Self {
        Self {
            preedit: self.preedit.clone(),
            preedit_in_panel: self.preedit_in_panel,
            aux: self.aux.clone(),
            page: self.page.clone(),
            lang: self.lang,
            ui_lang: self.ui_lang,
            traditional: self.traditional,
            keep_width: self.keep_width,
            max_width: self.max_width,
            expanded: self.expanded,
            max_rows: self.max_rows,
            forced_cols: self.forced_cols,
        }
    }
}

#[derive(Debug, Clone)]
pub struct PillState {
    pub text: String,
    pub icon: String,
    pub lang: Lang,
    pub ui_lang: Lang,
}

impl Default for PillState {
    fn default() -> Self {
        Self {
            text: String::new(),
            icon: String::new(),
            lang: Lang::English,
            ui_lang: Lang::English,
        }
    }
}

fn format_label(raw: &str) -> String {
    let trimmed = raw.trim_end_matches(' ');
    if !trimmed.is_empty() && !trimmed.ends_with('.') {
        format!("{trimmed}.")
    } else {
        trimmed.to_string()
    }
}

fn default_kde_globals_path() -> Option<PathBuf> {
    if let Ok(xdg) = env::var("XDG_CONFIG_HOME") {
        if !xdg.is_empty() {
            return Some(PathBuf::from(xdg).join("kdeglobals"));
        }
    }
    if let Ok(home) = env::var("HOME") {
        if !home.is_empty() {
            return Some(PathBuf::from(home).join(".config").join("kdeglobals"));
        }
    }
    None
}

#[cfg(has_system_libs)]
struct FontSpec {
    family: &'static [u8],
    pango_lang: &'static [u8],
}

#[cfg(has_system_libs)]
fn font_for_language(lang: Lang, ui_lang: Lang, traditional: bool) -> FontSpec {
    if lang == Lang::Japanese {
        return FontSpec {
            family: b"Noto Sans CJK JP, Noto Sans, Sans\0",
            pango_lang: b"ja-jp\0",
        };
    }
    if matches!(lang, Lang::Chinese | Lang::Wubi) {
        if traditional {
            return FontSpec {
                family: b"Noto Sans CJK TC, Noto Sans CJK SC, Noto Sans, Sans\0",
                pango_lang: b"zh-tw\0",
            };
        }
        return FontSpec {
            family: b"Noto Sans CJK SC, Noto Sans, Sans\0",
            pango_lang: b"zh-cn\0",
        };
    }
    if ui_lang == Lang::Japanese {
        return FontSpec {
            family: b"Noto Sans CJK JP, Noto Sans, Sans\0",
            pango_lang: b"ja-jp\0",
        };
    }
    if matches!(ui_lang, Lang::Chinese | Lang::Wubi) {
        return FontSpec {
            family: b"Noto Sans CJK SC, Noto Sans, Sans\0",
            pango_lang: b"zh-cn\0",
        };
    }
    FontSpec {
        family: b"Noto Sans, Noto Sans CJK SC, Sans\0",
        pango_lang: b"en-us\0",
    }
}

#[cfg(has_system_libs)]
unsafe fn make_font_desc(spec: &FontSpec, font_size_pt: i32) -> *mut cp::PangoFontDescription {
    let desc = cp::pango_font_description_new();
    cp::pango_font_description_set_family(desc, spec.family.as_ptr() as *const c_char);
    cp::pango_font_description_set_weight(desc, cp::PANGO_WEIGHT_NORMAL);
    cp::pango_font_description_set_style(desc, cp::PANGO_STYLE_NORMAL);
    let font_px = (font_size_pt.clamp(8, 72) as f64) * (96.0 / 72.0);
    cp::pango_font_description_set_absolute_size(desc, font_px * (cp::PANGO_SCALE as f64));
    desc
}

#[cfg(has_system_libs)]
unsafe fn configure_pango_context(
    cr: *mut cp::cairo_t,
    layout: *mut cp::PangoLayout,
    spec: &FontSpec,
    desc: *mut cp::PangoFontDescription,
) {
    let ctx = cp::pango_layout_get_context(layout);
    cp::pango_context_set_language(
        ctx,
        cp::pango_language_from_string(spec.pango_lang.as_ptr() as *const c_char),
    );
    let opts = cp::cairo_font_options_create();
    cp::cairo_font_options_set_antialias(opts, cp::CAIRO_ANTIALIAS_GRAY);
    cp::cairo_font_options_set_hint_style(opts, cp::CAIRO_HINT_STYLE_SLIGHT);
    cp::cairo_font_options_set_hint_metrics(opts, cp::CAIRO_HINT_METRICS_ON);
    cp::pango_cairo_context_set_font_options(ctx, opts);
    cp::cairo_font_options_destroy(opts);

    cp::pango_layout_set_font_description(layout, desc);
    cp::pango_cairo_update_layout(cr, layout);
}

#[cfg(has_system_libs)]
unsafe fn set_rgb(cr: *mut cp::cairo_t, rgb: u32, alpha: f64) {
    let r = (((rgb >> 16) & 0xff) as f64) / 255.0;
    let g = (((rgb >> 8) & 0xff) as f64) / 255.0;
    let b = ((rgb & 0xff) as f64) / 255.0;
    cp::cairo_set_source_rgba(cr, r, g, b, alpha);
}

#[cfg(has_system_libs)]
unsafe fn rounded_rect_path(cr: *mut cp::cairo_t, x: f64, y: f64, w: f64, h: f64, radius: f64) {
    let r = radius.min(w / 2.0).min(h / 2.0);
    cp::cairo_new_sub_path(cr);
    cp::cairo_arc(cr, x + w - r, y + r, r, -PI / 2.0, 0.0);
    cp::cairo_arc(cr, x + w - r, y + h - r, r, 0.0, PI / 2.0);
    cp::cairo_arc(cr, x + r, y + h - r, r, PI / 2.0, PI);
    cp::cairo_arc(cr, x + r, y + r, r, PI, 1.5 * PI);
    cp::cairo_close_path(cr);
}

#[cfg(not(has_system_libs))]
fn fallback_measure(text: &str, x: f32, y: f32) -> UiBox {
    let cps = text.chars().count();
    let w = (cps as f32) * 14.0;
    let h = if text.is_empty() { 0.0 } else { 24.0 };
    UiBox::new(x, y, x + w, y + h)
}

pub struct CandidateRenderer {
    config: CandidateConfig,
    kde_colors: KdeColors,
    #[cfg(has_system_libs)]
    pig_surface: *mut cp::cairo_surface_t,
    last_layout: CandidateLayout,
}

impl Default for CandidateRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl CandidateRenderer {
    pub fn new() -> Self {
        let mut r = Self {
            config: CandidateConfig::default(),
            kde_colors: breeze_light_colors(),
            #[cfg(has_system_libs)]
            pig_surface: ptr::null_mut(),
            last_layout: CandidateLayout::default(),
        };
        r.load_kde_colors_from_disk(None);
        r
    }

    pub fn set_config(&mut self, config: CandidateConfig) {
        self.config = config;
    }

    pub fn config(&self) -> CandidateConfig {
        self.config
    }

    pub fn set_kde_colors(&mut self, colors: KdeColors) {
        self.kde_colors = colors;
    }

    pub fn kde_colors(&self) -> KdeColors {
        self.kde_colors
    }

    pub fn load_kde_colors_from_disk(&mut self, kde_globals_path: Option<&Path>) {
        let path_buf;
        let path = match kde_globals_path {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => match default_kde_globals_path() {
                Some(p) => {
                    path_buf = p;
                    &path_buf
                }
                None => {
                    self.kde_colors = breeze_light_colors();
                    return;
                }
            },
        };
        match fs::read_to_string(path) {
            Ok(content) if !content.is_empty() => {
                self.kde_colors = parse_kde_globals(&content, false);
            }
            _ => {
                self.kde_colors = breeze_light_colors();
            }
        }
    }

    #[cfg(has_system_libs)]
    pub fn load_pig_png(&mut self, path: &str) -> bool {
        if !self.pig_surface.is_null() {
            // SAFETY: `self.pig_surface` is an owned Cairo image surface.
            unsafe { cp::cairo_surface_destroy(self.pig_surface) };
            self.pig_surface = ptr::null_mut();
        }
        if path.is_empty() {
            return false;
        }
        let Ok(c_path) = CString::new(path) else {
            return false;
        };
        // SAFETY: `c_path` is NUL-terminated; the returned Cairo surface is either destroyed on
        // error or stored in `self.pig_surface` and destroyed on reload/drop.
        unsafe {
            let surf = cp::cairo_image_surface_create_from_png(c_path.as_ptr());
            if cp::cairo_surface_status(surf) != cp::CAIRO_STATUS_SUCCESS {
                cp::cairo_surface_destroy(surf);
                return false;
            }
            self.pig_surface = surf;
            true
        }
    }

    #[cfg(not(has_system_libs))]
    pub fn load_pig_png(&mut self, _path: &str) -> bool {
        false
    }

    #[cfg(has_system_libs)]
    pub fn has_pig_image(&self) -> bool {
        !self.pig_surface.is_null()
    }

    #[cfg(not(has_system_libs))]
    pub fn has_pig_image(&self) -> bool {
        false
    }

    pub fn last_layout(&self) -> &CandidateLayout {
        &self.last_layout
    }

    pub fn render_candidates(&mut self, state: &RenderState, scale: f32) -> RenderedBuffer {
        self.render_candidates_with_resolver(state, scale, None::<fn(&ExpandedGridMetrics) -> i32>)
    }

    pub fn render_candidates_with_resolver<F>(
        &mut self,
        state: &RenderState,
        scale: f32,
        mut resolve_cursor: Option<F>,
    ) -> RenderedBuffer
    where
        F: FnMut(&ExpandedGridMetrics) -> i32,
    {
        let mut layout = CandidateLayout {
            vertical: self.config.vertical,
            picnic: self.config.picnic,
            expanded: state.expanded && !self.config.vertical,
            max_rows: if state.expanded && !self.config.vertical {
                if state.max_rows > 0 {
                    state.max_rows
                } else {
                    EXPANDED_ROWS
                }
            } else {
                0
            },
            forced_cols: if state.expanded && !self.config.vertical {
                state.forced_cols
            } else {
                0
            },
            cursor: state.page.cursor,
            scale: 1.0,
            keep_width: state.keep_width,
            max_width: state.max_width,
            has_prev: state.page.has_prev,
            has_next: state.page.has_next,
            ..CandidateLayout::default()
        };

        let mut preedit_highlight: i32 = -1;
        if state.preedit_in_panel {
            for seg in &state.preedit.segments {
                if seg.highlight {
                    preedit_highlight = layout.preedit.len() as i32;
                }
                layout.preedit.push(seg.text.clone());
            }
        }
        layout.aux = state.aux.clone();

        for (i, item) in state.page.items.iter().enumerate() {
            let label = if !layout.expanded {
                state
                    .page
                    .labels
                    .get(i)
                    .map(|l| format_label(l))
                    .unwrap_or_default()
            } else {
                String::new()
            };
            layout.cells.push(CandidateCell {
                label,
                text: item.text.clone(),
                comment: item.comment.clone(),
                ..CandidateCell::default()
            });
        }

        if layout.cells.is_empty() && layout.preedit.is_empty() && layout.aux.is_empty() {
            self.last_layout = CandidateLayout::default();
            return RenderedBuffer::default();
        }

        #[cfg(has_system_libs)]
        {
            let font_spec = font_for_language(state.lang, state.ui_lang, state.traditional);
            // SAFETY: Scratch Cairo/Pango objects are created and destroyed within this block.
            let resolved_cursor = unsafe {
                let desc = make_font_desc(&font_spec, self.config.font_size);
                let scratch_surf = cp::cairo_image_surface_create(cp::CAIRO_FORMAT_ARGB32, 1, 1);
                let scratch_cr = cp::cairo_create(scratch_surf);
                let measure_layout = cp::pango_cairo_create_layout(scratch_cr);
                configure_pango_context(scratch_cr, measure_layout, &font_spec, desc);

                let mut measure = |text: &str, x: f32, y: f32| -> UiBox {
                    if text.is_empty() {
                        return UiBox::new(x, y, x, y);
                    }
                    cp::pango_layout_set_text(
                        measure_layout,
                        text.as_ptr() as *const c_char,
                        text.len() as c_int,
                    );
                    let mut logical = cp::PangoRectangle::default();
                    cp::pango_layout_get_extents(measure_layout, ptr::null_mut(), &mut logical);
                    let w = ((logical.width as f32) / (cp::PANGO_SCALE as f32)).ceil();
                    let h = ((logical.height as f32) / (cp::PANGO_SCALE as f32)).ceil();
                    UiBox::new(x, y, x + w, y + h)
                };

                layout.run(&mut measure);

                let mut rc = state.page.cursor;
                if layout.expanded {
                    if let Some(resolver) = resolve_cursor.as_mut() {
                        rc = resolver(&layout.expanded_metrics());
                        layout.update_active_row(rc, &mut measure);
                    } else if !layout.cells.is_empty() {
                        rc =
                            (if rc < 0 { 0 } else { rc }).clamp(0, (layout.cells.len() as i32) - 1);
                    } else {
                        rc = -1;
                    }
                }

                cp::g_object_unref(measure_layout as *mut c_void);
                cp::cairo_destroy(scratch_cr);
                cp::cairo_surface_destroy(scratch_surf);
                cp::pango_font_description_free(desc);
                rc
            };

            self.last_layout = layout.clone();
            let palette = if self.config.picnic {
                picnic_palette()
            } else {
                kde_system_palette(&self.kde_colors)
            };
            self.render_layout(
                &layout,
                &palette,
                0,
                preedit_highlight,
                resolved_cursor,
                state.lang,
                state.ui_lang,
                state.traditional,
                scale,
            )
        }

        #[cfg(not(has_system_libs))]
        {
            let _ = preedit_highlight;
            layout.run(fallback_measure);
            if layout.expanded {
                if let Some(resolver) = resolve_cursor.as_mut() {
                    let rc = resolver(&layout.expanded_metrics());
                    layout.update_active_row(rc, fallback_measure);
                }
            }
            let logical_w = (layout.width.ceil() as i32).max(1);
            let logical_h = (layout.height.ceil() as i32).max(1);
            let clamped_scale = scale.clamp(0.5, 4.0);
            let phys_w = ((logical_w as f64) * (clamped_scale as f64))
                .round()
                .max(1.0) as i32;
            let phys_h = ((logical_h as f64) * (clamped_scale as f64))
                .round()
                .max(1.0) as i32;
            let stride = match phys_w.checked_mul(4) {
                Some(s) => s,
                None => return RenderedBuffer::default(),
            };
            let byte_len = match (stride as usize).checked_mul(phys_h as usize) {
                Some(n) => n,
                None => return RenderedBuffer::default(),
            };
            self.last_layout = layout;
            RenderedBuffer::new(
                logical_w,
                logical_h,
                phys_w,
                phys_h,
                stride,
                clamped_scale,
                vec![0u8; byte_len],
            )
            .unwrap_or_default()
        }
    }

    pub fn render_pill(&mut self, pill: &PillState, scale: f32) -> RenderedBuffer {
        if pill.text.is_empty() {
            self.last_layout = CandidateLayout::default();
            return RenderedBuffer::default();
        }
        let mut layout = CandidateLayout {
            vertical: false,
            picnic: self.config.picnic,
            scale: 1.0,
            preedit: vec![pill.text.clone()],
            keep_width: 0.0,
            ..CandidateLayout::default()
        };

        #[cfg(has_system_libs)]
        {
            let font_spec = font_for_language(pill.lang, pill.ui_lang, false);
            // SAFETY: Scratch Cairo/Pango objects are created and destroyed within this block.
            unsafe {
                let desc = make_font_desc(&font_spec, self.config.font_size);
                let scratch_surf = cp::cairo_image_surface_create(cp::CAIRO_FORMAT_ARGB32, 1, 1);
                let scratch_cr = cp::cairo_create(scratch_surf);
                let measure_layout = cp::pango_cairo_create_layout(scratch_cr);
                configure_pango_context(scratch_cr, measure_layout, &font_spec, desc);

                layout.run(|text: &str, x: f32, y: f32| -> UiBox {
                    if text.is_empty() {
                        return UiBox::new(x, y, x, y);
                    }
                    cp::pango_layout_set_text(
                        measure_layout,
                        text.as_ptr() as *const c_char,
                        text.len() as c_int,
                    );
                    let mut logical = cp::PangoRectangle::default();
                    cp::pango_layout_get_extents(measure_layout, ptr::null_mut(), &mut logical);
                    let w = ((logical.width as f32) / (cp::PANGO_SCALE as f32)).ceil();
                    let h = ((logical.height as f32) / (cp::PANGO_SCALE as f32)).ceil();
                    UiBox::new(x, y, x + w, y + h)
                });

                cp::g_object_unref(measure_layout as *mut c_void);
                cp::cairo_destroy(scratch_cr);
                cp::cairo_surface_destroy(scratch_surf);
                cp::pango_font_description_free(desc);
            }
            self.last_layout = layout.clone();
            let palette = if self.config.picnic {
                picnic_palette()
            } else {
                kde_system_palette(&self.kde_colors)
            };
            let border_override = if self.config.picnic {
                keycap::base(&pill.icon)
            } else {
                0
            };
            self.render_layout(
                &layout,
                &palette,
                border_override,
                -1,
                -1,
                pill.lang,
                pill.ui_lang,
                false,
                scale,
            )
        }

        #[cfg(not(has_system_libs))]
        {
            layout.run(fallback_measure);
            let logical_w = (layout.width.ceil() as i32).max(1);
            let logical_h = (layout.height.ceil() as i32).max(1);
            let clamped_scale = scale.clamp(0.5, 4.0);
            let phys_w = ((logical_w as f64) * (clamped_scale as f64))
                .round()
                .max(1.0) as i32;
            let phys_h = ((logical_h as f64) * (clamped_scale as f64))
                .round()
                .max(1.0) as i32;
            let stride = match phys_w.checked_mul(4) {
                Some(s) => s,
                None => return RenderedBuffer::default(),
            };
            let byte_len = match (stride as usize).checked_mul(phys_h as usize) {
                Some(n) => n,
                None => return RenderedBuffer::default(),
            };
            self.last_layout = layout;
            RenderedBuffer::new(
                logical_w,
                logical_h,
                phys_w,
                phys_h,
                stride,
                clamped_scale,
                vec![0u8; byte_len],
            )
            .unwrap_or_default()
        }
    }

    #[cfg(has_system_libs)]
    #[allow(clippy::too_many_arguments)]
    fn render_layout(
        &self,
        l: &CandidateLayout,
        palette: &Palette,
        border_override: u32,
        preedit_highlight: i32,
        cursor: i32,
        lang: Lang,
        ui_lang: Lang,
        traditional: bool,
        scale: f32,
    ) -> RenderedBuffer {
        const PICNIC_BORDER: f64 = 3.0;
        const PICNIC_OUTER_RADIUS: f64 = 12.0;
        const PICNIC_STROKE_RADIUS: f64 = 10.5;
        const PICNIC_SHADOW_OFFSET_Y: f64 = 2.0;
        const SYSTEM_BORDER: f64 = 1.0;
        const SYSTEM_RADIUS: f64 = 6.0;

        const ROUND_CORNER: f64 = 4.0;
        const PREEDIT_PAD_X: f32 = 3.0;
        const PREEDIT_PAD_Y: f32 = 2.0;
        const CAND_PAD_X_HORIZ: f32 = 5.0;
        const CAND_PAD_X_VERT: f32 = 4.0;
        const CAND_PAD_Y: f32 = 2.0;
        const CHEVRON_HEIGHT: f64 = 0.50;
        const CHEVRON_STROKE_FACTOR: f64 = 0.12;

        let clamped_scale = scale.clamp(0.5, 4.0);
        let logical_w = (l.width.ceil() as i32).max(1);
        let logical_h = (l.height.ceil() as i32).max(1);
        let phys_w = ((logical_w as f64) * (clamped_scale as f64))
            .round()
            .max(1.0) as i32;
        let phys_h = ((logical_h as f64) * (clamped_scale as f64))
            .round()
            .max(1.0) as i32;

        // SAFETY: `cairo_format_stride_for_width` is a pure size calculation.
        let stride = unsafe { cp::cairo_format_stride_for_width(cp::CAIRO_FORMAT_ARGB32, phys_w) };
        if stride <= 0 {
            return RenderedBuffer::default();
        }
        let Some(byte_len) = (stride as usize).checked_mul(phys_h as usize) else {
            return RenderedBuffer::default();
        };
        let Some(mut out) = RenderedBuffer::new(
            logical_w,
            logical_h,
            phys_w,
            phys_h,
            stride,
            clamped_scale,
            vec![0u8; byte_len],
        ) else {
            return RenderedBuffer::default();
        };

        // SAFETY: `out.argb32` has `stride * phys_h` bytes and stays alive until `surf` is destroyed.
        unsafe {
            let surf = cp::cairo_image_surface_create_for_data(
                out.argb32.as_mut_ptr(),
                cp::CAIRO_FORMAT_ARGB32,
                phys_w,
                phys_h,
                stride,
            );
            let cr = cp::cairo_create(surf);
            cp::cairo_set_antialias(cr, cp::CAIRO_ANTIALIAS_BEST);
            cp::cairo_scale(
                cr,
                (phys_w as f64) / (logical_w as f64),
                (phys_h as f64) / (logical_h as f64),
            );

            cp::cairo_save(cr);
            cp::cairo_set_operator(cr, cp::CAIRO_OPERATOR_CLEAR);
            cp::cairo_paint(cr);
            cp::cairo_restore(cr);

            let border_color = if border_override != 0 {
                border_override
            } else {
                palette.border
            };

            if l.picnic {
                if palette.has_shadow {
                    rounded_rect_path(
                        cr,
                        0.0,
                        PICNIC_SHADOW_OFFSET_Y,
                        l.width as f64,
                        l.card_height as f64,
                        PICNIC_OUTER_RADIUS,
                    );
                    set_rgb(cr, palette.shadow, 1.0);
                    cp::cairo_fill(cr);
                }
                let half = PICNIC_BORDER / 2.0;
                rounded_rect_path(
                    cr,
                    half,
                    half,
                    (l.width as f64) - PICNIC_BORDER,
                    (l.card_height as f64) - PICNIC_BORDER,
                    PICNIC_STROKE_RADIUS,
                );
                set_rgb(cr, palette.back, 1.0);
                cp::cairo_fill_preserve(cr);
                set_rgb(cr, border_color, 1.0);
                cp::cairo_set_line_width(cr, PICNIC_BORDER);
                cp::cairo_stroke(cr);
            } else {
                let half = SYSTEM_BORDER / 2.0;
                rounded_rect_path(
                    cr,
                    half,
                    half,
                    (l.width as f64) - SYSTEM_BORDER,
                    (l.card_height as f64) - SYSTEM_BORDER,
                    SYSTEM_RADIUS,
                );
                set_rgb(cr, palette.back, 1.0);
                cp::cairo_fill_preserve(cr);
                set_rgb(cr, border_color, 1.0);
                cp::cairo_set_line_width(cr, SYSTEM_BORDER);
                cp::cairo_stroke(cr);
            }

            let font_spec = font_for_language(lang, ui_lang, traditional);
            let desc = make_font_desc(&font_spec, self.config.font_size);
            let pango_layout = cp::pango_cairo_create_layout(cr);
            configure_pango_context(cr, pango_layout, &font_spec, desc);

            let fill_pill = |b: UiBox, pad_x: f32, pad_y: f32, color: u32| {
                rounded_rect_path(
                    cr,
                    (b.l - pad_x) as f64,
                    (b.t - pad_y) as f64,
                    (b.width() + 2.0 * pad_x) as f64,
                    (b.height() + 2.0 * pad_y) as f64,
                    ROUND_CORNER,
                );
                set_rgb(cr, color, 1.0);
                cp::cairo_fill(cr);
            };

            let trim_for_ellipsis = |text: &str, max_w: f32| -> String {
                cp::pango_layout_set_width(pango_layout, -1);
                cp::pango_layout_set_ellipsize(pango_layout, cp::PANGO_ELLIPSIZE_NONE);
                let measure_w = |s: &str| -> f32 {
                    cp::pango_layout_set_text(
                        pango_layout,
                        s.as_ptr() as *const c_char,
                        s.len() as c_int,
                    );
                    let mut logical = cp::PangoRectangle::default();
                    cp::pango_layout_get_extents(pango_layout, ptr::null_mut(), &mut logical);
                    (logical.width as f32) / (cp::PANGO_SCALE as f32)
                };
                if measure_w(text) <= max_w + 0.5 {
                    return text.to_string();
                }
                const ELLIPSIS: &str = "…";
                if measure_w(ELLIPSIS) > max_w + 0.5 {
                    return String::new();
                }
                cp::pango_layout_set_text(
                    pango_layout,
                    text.as_ptr() as *const c_char,
                    text.len() as c_int,
                );
                let mut n_attrs: c_int = 0;
                let attrs = cp::pango_layout_get_log_attrs_readonly(pango_layout, &mut n_attrs);
                let mut bounds = vec![0usize];
                let bytes = text.as_bytes();
                let mut i = 0usize;
                let mut char_idx = 0usize;
                while i < bytes.len() {
                    let c = bytes[i];
                    let step = if (c & 0xe0) == 0xc0 {
                        2
                    } else if (c & 0xf0) == 0xe0 {
                        3
                    } else if (c & 0xf8) == 0xf0 {
                        4
                    } else {
                        1
                    };
                    i = (i + step).min(bytes.len());
                    char_idx += 1;
                    let is_boundary = i == bytes.len()
                        || attrs.is_null()
                        || (char_idx as c_int) >= n_attrs
                        || (*attrs.add(char_idx)).is_cursor_position();
                    if is_boundary {
                        bounds.push(i);
                    }
                }
                let mut lo = 0usize;
                let mut hi = bounds.len() - 1;
                while lo < hi {
                    let mid = (lo + hi).div_ceil(2);
                    let cand = format!("{}{ELLIPSIS}", &text[..bounds[mid]]);
                    if measure_w(&cand) <= max_w + 0.5 {
                        lo = mid;
                    } else {
                        hi = mid - 1;
                    }
                }
                let mut prefix = text[..bounds[lo]].to_string();
                while let Some(ch) = prefix.chars().last() {
                    if matches!(ch, ' ' | '\t' | '-' | '\u{2010}' | '\u{2013}' | '\u{2014}') {
                        prefix.pop();
                    } else {
                        break;
                    }
                }
                format!("{prefix}{ELLIPSIS}")
            };

            let draw_text = |text: &str, b: UiBox, color: u32, ellipsize: bool| {
                if text.is_empty() {
                    return;
                }
                let rendered;
                let src = if ellipsize {
                    if b.is_empty() {
                        return;
                    }
                    rendered = trim_for_ellipsis(text, b.width());
                    if rendered.is_empty() {
                        return;
                    }
                    cp::pango_layout_set_width(
                        pango_layout,
                        (b.width() * (cp::PANGO_SCALE as f32)).round() as c_int,
                    );
                    cp::pango_layout_set_ellipsize(pango_layout, cp::PANGO_ELLIPSIZE_END);
                    rendered.as_str()
                } else {
                    cp::pango_layout_set_width(pango_layout, -1);
                    cp::pango_layout_set_ellipsize(pango_layout, cp::PANGO_ELLIPSIZE_NONE);
                    text
                };
                cp::pango_layout_set_text(
                    pango_layout,
                    src.as_ptr() as *const c_char,
                    src.len() as c_int,
                );
                cp::cairo_move_to(cr, b.l as f64, b.t as f64);
                set_rgb(cr, color, 1.0);
                cp::pango_cairo_show_layout(cr, pango_layout);
            };

            for (i, seg) in l.preedit.iter().enumerate() {
                let Some(&b) = l.preedit_boxes.get(i) else {
                    break;
                };
                let hi = (i as i32) == preedit_highlight;
                if hi {
                    fill_pill(b, PREEDIT_PAD_X, PREEDIT_PAD_Y, palette.hilite_back);
                }
                draw_text(
                    seg,
                    b,
                    if hi {
                        palette.hilite_text
                    } else {
                        palette.text
                    },
                    false,
                );
            }

            if !l.aux.is_empty() {
                draw_text(&l.aux, l.aux_box, palette.text, true);
            }

            if !l.divider_box.is_empty() {
                let div_color = if l.picnic {
                    mix_color(palette.border, palette.back, 0.20)
                } else {
                    mix_color(palette.text, palette.back, 0.16)
                };
                cp::cairo_save(cr);
                set_rgb(cr, div_color, 1.0);
                cp::cairo_rectangle(
                    cr,
                    l.divider_box.l as f64,
                    l.divider_box.t as f64,
                    l.divider_box.width() as f64,
                    l.divider_box.height() as f64,
                );
                cp::cairo_fill(cr);
                cp::cairo_restore(cr);
            }

            let cand_pad_x = if l.vertical {
                CAND_PAD_X_VERT
            } else {
                CAND_PAD_X_HORIZ
            };
            for (i, c) in l.cells.iter().enumerate() {
                let hi = (i as i32) == cursor;
                if hi {
                    fill_pill(
                        l.highlight_box(i),
                        cand_pad_x,
                        CAND_PAD_Y,
                        palette.cand_hilite_back,
                    );
                }
                let fg = if hi {
                    palette.cand_hilite_text
                } else {
                    palette.cand_text
                };
                let label_fg = if l.expanded && !hi {
                    palette.comment
                } else {
                    fg
                };
                if !c.label.is_empty() {
                    draw_text(&c.label, c.label_box, label_fg, false);
                }
                draw_text(&c.text, c.text_box, fg, c.ellipsize_text);
                if !c.comment.is_empty() && !c.comment_box.is_empty() {
                    draw_text(
                        &c.comment,
                        c.comment_box,
                        if hi { fg } else { palette.comment },
                        c.ellipsize_comment,
                    );
                }
            }

            let font_px = (self.config.font_size.clamp(8, 72) as f64) * (96.0 / 72.0);
            let chevron_stroke = (font_px * CHEVRON_STROKE_FACTOR).max(1.5);
            let draw_chevron = |b: UiBox, right: bool, active: bool| {
                if b.is_empty() {
                    return;
                }
                let half = ((b.height() as f64) * CHEVRON_HEIGHT / 2.0).round();
                let cx = ((b.l + b.r) as f64) / 2.0;
                let cy = ((b.t + b.b) as f64) / 2.0;
                let dx = (half / 2.0) * if right { 1.0 } else { -1.0 };
                cp::cairo_save(cr);
                set_rgb(cr, if active { palette.text } else { palette.faint }, 1.0);
                cp::cairo_set_line_width(cr, chevron_stroke);
                cp::cairo_set_line_cap(cr, cp::CAIRO_LINE_CAP_ROUND);
                cp::cairo_set_line_join(cr, cp::CAIRO_LINE_JOIN_ROUND);
                cp::cairo_move_to(cr, cx - dx, cy - half);
                cp::cairo_line_to(cr, cx + dx, cy);
                cp::cairo_line_to(cr, cx - dx, cy + half);
                cp::cairo_stroke(cr);
                cp::cairo_restore(cr);
            };
            draw_chevron(l.prev_box, false, l.has_prev);
            draw_chevron(l.next_box, true, l.has_next);

            if !l.expand_box.is_empty() {
                let b = l.expand_box;
                let half = ((b.height() as f64) * CHEVRON_HEIGHT / 2.0).round();
                let cx = ((b.l + b.r) as f64) / 2.0;
                let cy = ((b.t + b.b) as f64) / 2.0;
                let dy = (half / 2.0) * if l.expanded { -1.0 } else { 1.0 };
                cp::cairo_save(cr);
                set_rgb(cr, palette.text, 1.0);
                cp::cairo_set_line_width(cr, chevron_stroke);
                cp::cairo_set_line_cap(cr, cp::CAIRO_LINE_CAP_ROUND);
                cp::cairo_set_line_join(cr, cp::CAIRO_LINE_JOIN_ROUND);
                cp::cairo_move_to(cr, cx - half, cy - dy);
                cp::cairo_line_to(cr, cx, cy + dy);
                cp::cairo_line_to(cr, cx + half, cy - dy);
                cp::cairo_stroke(cr);
                cp::cairo_restore(cr);
            }

            if !l.pig_box.is_empty() && !self.pig_surface.is_null() {
                let src_w = cp::cairo_image_surface_get_width(self.pig_surface);
                let src_h = cp::cairo_image_surface_get_height(self.pig_surface);
                if src_w > 0 && src_h > 0 {
                    cp::cairo_save(cr);
                    cp::cairo_translate(cr, l.pig_box.l as f64, l.pig_box.t as f64);
                    cp::cairo_scale(
                        cr,
                        (l.pig_box.width() as f64) / (src_w as f64),
                        (l.pig_box.height() as f64) / (src_h as f64),
                    );
                    cp::cairo_set_source_surface(cr, self.pig_surface, 0.0, 0.0);
                    cp::cairo_pattern_set_filter(cp::cairo_get_source(cr), cp::CAIRO_FILTER_BEST);
                    cp::cairo_paint(cr);
                    cp::cairo_restore(cr);
                }
            }

            cp::g_object_unref(pango_layout as *mut c_void);
            cp::pango_font_description_free(desc);
            cp::cairo_destroy(cr);
            cp::cairo_surface_flush(surf);
            cp::cairo_surface_destroy(surf);
        }

        out
    }
}

#[cfg(has_system_libs)]
impl Drop for CandidateRenderer {
    fn drop(&mut self) {
        if !self.pig_surface.is_null() {
            // SAFETY: `self.pig_surface` is an owned Cairo image surface.
            unsafe { cp::cairo_surface_destroy(self.pig_surface) };
            self.pig_surface = ptr::null_mut();
        }
    }
}
