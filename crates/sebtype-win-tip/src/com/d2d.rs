//! Direct2D, DirectWrite, and WIC COM interfaces for candidate window rendering (`sebtype.dll`).

use std::ffi::c_void;

use super::IUnknownVtbl;
use crate::guids::Guid;
use crate::win32::*;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D2D1ColorF {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl D2D1ColorF {
    pub const fn from_rgb(rgb: u32, alpha: f32) -> Self {
        Self {
            r: ((rgb >> 16) & 0xff) as f32 / 255.0,
            g: ((rgb >> 8) & 0xff) as f32 / 255.0,
            b: (rgb & 0xff) as f32 / 255.0,
            a: alpha,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D2D1Point2F {
    pub x: f32,
    pub y: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D2D1RectF {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D2D1RoundedRect {
    pub rect: D2D1RectF,
    pub radius_x: f32,
    pub radius_y: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D2D1PixelFormat {
    pub format: i32,
    pub alpha_mode: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D2D1RenderTargetProperties {
    pub r#type: i32,
    pub pixel_format: D2D1PixelFormat,
    pub dpi_x: f32,
    pub dpi_y: f32,
    pub usage: u32,
    pub min_level: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D2D1StrokeStyleProperties {
    pub start_cap: i32,
    pub end_cap: i32,
    pub dash_cap: i32,
    pub line_join: i32,
    pub miter_limit: f32,
    pub dash_style: i32,
    pub dash_offset: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DWriteTextMetrics {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub width_including_trailing_whitespace: f32,
    pub height: f32,
    pub layout_width: f32,
    pub layout_height: f32,
    pub max_bidi_reordering_depth: u32,
    pub line_count: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DWriteClusterMetrics {
    pub width: f32,
    pub length: u16,
    pub bitfield: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DWriteTrimming {
    pub granularity: i32,
    pub delimiter: u32,
    pub delimiter_count: u32,
}

// ID2D1Factory vtable:
// 0..3 IUnknown, 3 ReloadSystemMetrics, 4 GetDesktopDpi, 5..10 Create*Geometry,
// 11 CreateStrokeStyle, 12 CreateDrawingStateBlock, 13 CreateWicBitmapRT,
// 14 CreateHwndRT, 15 CreateDxgiSurfaceRT, 16 CreateDCRenderTarget
#[repr(C)]
pub struct ID2D1FactoryVtbl {
    pub base: IUnknownVtbl,
    pub ReloadSystemMetrics: usize,
    pub GetDesktopDpi: usize,
    pub CreateRectangleGeometry: usize,
    pub CreateRoundedRectangleGeometry: usize,
    pub CreateEllipseGeometry: usize,
    pub CreateGeometryGroup: usize,
    pub CreateTransformedGeometry: usize,
    pub CreatePathGeometry: usize,
    pub CreateStrokeStyle: unsafe extern "system" fn(
        *mut c_void,
        *const D2D1StrokeStyleProperties,
        *const f32,
        u32,
        *mut *mut ID2D1StrokeStyle,
    ) -> HRESULT,
    pub CreateDrawingStateBlock: usize,
    pub CreateWicBitmapRenderTarget: usize,
    pub CreateHwndRenderTarget: usize,
    pub CreateDxgiSurfaceRenderTarget: usize,
    pub CreateDCRenderTarget: unsafe extern "system" fn(
        *mut c_void,
        *const D2D1RenderTargetProperties,
        *mut *mut ID2D1DCRenderTarget,
    ) -> HRESULT,
}

#[repr(C)]
pub struct ID2D1Factory {
    pub vtbl: *const ID2D1FactoryVtbl,
}

impl ID2D1Factory {
    pub unsafe fn create_stroke_style(
        this: *mut Self,
        props: &D2D1StrokeStyleProperties,
        out: *mut *mut ID2D1StrokeStyle,
    ) -> HRESULT {
        ((*(*this).vtbl).CreateStrokeStyle)(this as *mut c_void, props, std::ptr::null(), 0, out)
    }

    pub unsafe fn create_dc_render_target(
        this: *mut Self,
        props: &D2D1RenderTargetProperties,
        out: *mut *mut ID2D1DCRenderTarget,
    ) -> HRESULT {
        ((*(*this).vtbl).CreateDCRenderTarget)(this as *mut c_void, props, out)
    }
}

#[repr(C)]
pub struct ID2D1ResourceVtbl {
    pub base: IUnknownVtbl,
    pub GetFactory: usize,
}

#[repr(C)]
pub struct ID2D1RenderTargetVtbl {
    pub base: ID2D1ResourceVtbl,
    // 4..14 Create*
    pub CreateBitmap: usize, // 4
    pub CreateBitmapFromWicBitmap: unsafe extern "system" fn(
        *mut c_void,
        *mut c_void,
        *const c_void,
        *mut *mut ID2D1Bitmap,
    ) -> HRESULT, // 5
    pub CreateSharedBitmap: usize, // 6
    pub CreateBitmapBrush: usize,  // 7
    pub CreateSolidColorBrush: unsafe extern "system" fn(
        *mut c_void,
        *const D2D1ColorF,
        *const c_void,
        *mut *mut ID2D1SolidColorBrush,
    ) -> HRESULT, // 8
    pub CreateGradientStopCollection: usize, // 9
    pub CreateLinearGradientBrush: usize,    // 10
    pub CreateRadialGradientBrush: usize,    // 11
    pub CreateCompatibleRenderTarget: usize, // 12
    pub CreateLayer: usize,                  // 13
    pub CreateMesh: usize,                   // 14
    // 15..29 Draw/Fill
    pub DrawLine: unsafe extern "system" fn(
        *mut c_void,
        D2D1Point2F,
        D2D1Point2F,
        *mut c_void,
        f32,
        *mut ID2D1StrokeStyle,
    ), // 15
    pub DrawRectangle: usize, // 16
    pub FillRectangle: unsafe extern "system" fn(*mut c_void, *const D2D1RectF, *mut c_void), // 17
    pub DrawRoundedRectangle: unsafe extern "system" fn(
        *mut c_void,
        *const D2D1RoundedRect,
        *mut c_void,
        f32,
        *mut ID2D1StrokeStyle,
    ), // 18
    pub FillRoundedRectangle:
        unsafe extern "system" fn(*mut c_void, *const D2D1RoundedRect, *mut c_void), // 19
    pub DrawEllipse: usize,   // 20
    pub FillEllipse: usize,   // 21
    pub DrawGeometry: usize,  // 22
    pub FillGeometry: usize,  // 23
    pub FillMesh: usize,      // 24
    pub FillOpacityMask: usize, // 25
    pub DrawBitmap: unsafe extern "system" fn(
        *mut c_void,
        *mut ID2D1Bitmap,
        *const D2D1RectF,
        f32,
        i32,
        *const D2D1RectF,
    ), // 26
    pub DrawText: usize, // 27
    pub DrawTextLayout: unsafe extern "system" fn(
        *mut c_void,
        D2D1Point2F,
        *mut IDWriteTextLayout,
        *mut c_void,
        u32,
    ), // 28
    pub DrawGlyphRun: usize, // 29
    // 30..48 State/BeginDraw/EndDraw
    pub SetTransform: usize,         // 30
    pub GetTransform: usize,         // 31
    pub SetAntialiasMode: usize,     // 32
    pub GetAntialiasMode: usize,     // 33
    pub SetTextAntialiasMode: usize, // 34
    pub GetTextAntialiasMode: usize, // 35
    pub SetTextRenderingParams: usize, // 36
    pub GetTextRenderingParams: usize, // 37
    pub SetTags: usize,              // 38
    pub GetTags: usize,              // 39
    pub PushLayer: usize,            // 40
    pub PopLayer: usize,             // 41
    pub Flush: usize,                // 42
    pub SaveDrawingState: usize,     // 43
    pub RestoreDrawingState: usize,  // 44
    pub PushAxisAlignedClip: usize,  // 45
    pub PopAxisAlignedClip: usize,   // 46
    pub Clear: unsafe extern "system" fn(*mut c_void, *const D2D1ColorF), // 47
    pub BeginDraw: unsafe extern "system" fn(*mut c_void), // 48
    pub EndDraw: unsafe extern "system" fn(*mut c_void, *mut u64, *mut u64) -> HRESULT, // 49
    pub GetPixelFormat: usize,       // 50
    pub SetDpi: usize,               // 51
    pub GetDpi: usize,               // 52
    pub GetSize: usize,              // 53
    pub GetPixelSize: usize,         // 54
    pub GetMaximumBitmapSize: usize, // 55
    pub IsSupported: usize,          // 56
}

#[repr(C)]
pub struct ID2D1DCRenderTargetVtbl {
    pub base: ID2D1RenderTargetVtbl,
    pub BindDC: unsafe extern "system" fn(*mut c_void, HDC, *const Rect) -> HRESULT, // 57
}

// Compile-time vtable slot verification for ID2D1DCRenderTarget::BindDC (slot 57).
const _: () = assert!(
    std::mem::offset_of!(ID2D1DCRenderTargetVtbl, BindDC) == 57 * std::mem::size_of::<usize>()
);

#[repr(C)]
pub struct ID2D1DCRenderTarget {
    pub vtbl: *const ID2D1DCRenderTargetVtbl,
}

impl ID2D1DCRenderTarget {
    pub unsafe fn bind_dc(this: *mut Self, hdc: HDC, rect: &Rect) -> HRESULT {
        ((*(*this).vtbl).BindDC)(this as *mut c_void, hdc, rect)
    }

    pub unsafe fn create_bitmap_from_wic_bitmap(
        this: *mut Self,
        wic_source: *mut c_void,
        out: *mut *mut ID2D1Bitmap,
    ) -> HRESULT {
        ((*(*this).vtbl).base.CreateBitmapFromWicBitmap)(
            this as *mut c_void,
            wic_source,
            std::ptr::null(),
            out,
        )
    }

    pub unsafe fn create_solid_color_brush(
        this: *mut Self,
        color: &D2D1ColorF,
        out: *mut *mut ID2D1SolidColorBrush,
    ) -> HRESULT {
        ((*(*this).vtbl).base.CreateSolidColorBrush)(
            this as *mut c_void,
            color,
            std::ptr::null(),
            out,
        )
    }

    pub unsafe fn begin_draw(this: *mut Self) {
        ((*(*this).vtbl).base.BeginDraw)(this as *mut c_void);
    }

    pub unsafe fn end_draw(this: *mut Self) -> HRESULT {
        ((*(*this).vtbl).base.EndDraw)(
            this as *mut c_void,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    }

    pub unsafe fn clear(this: *mut Self, color: &D2D1ColorF) {
        ((*(*this).vtbl).base.Clear)(this as *mut c_void, color);
    }

    pub unsafe fn fill_rectangle(
        this: *mut Self,
        rect: &D2D1RectF,
        brush: *mut ID2D1SolidColorBrush,
    ) {
        ((*(*this).vtbl).base.FillRectangle)(this as *mut c_void, rect, brush as *mut c_void);
    }

    pub unsafe fn fill_rounded_rectangle(
        this: *mut Self,
        rect: &D2D1RoundedRect,
        brush: *mut ID2D1SolidColorBrush,
    ) {
        ((*(*this).vtbl).base.FillRoundedRectangle)(
            this as *mut c_void,
            rect,
            brush as *mut c_void,
        );
    }

    pub unsafe fn draw_rounded_rectangle(
        this: *mut Self,
        rect: &D2D1RoundedRect,
        brush: *mut ID2D1SolidColorBrush,
        stroke_width: f32,
        stroke_style: *mut ID2D1StrokeStyle,
    ) {
        ((*(*this).vtbl).base.DrawRoundedRectangle)(
            this as *mut c_void,
            rect,
            brush as *mut c_void,
            stroke_width,
            stroke_style,
        );
    }

    pub unsafe fn draw_line(
        this: *mut Self,
        p0: D2D1Point2F,
        p1: D2D1Point2F,
        brush: *mut ID2D1SolidColorBrush,
        stroke_width: f32,
        stroke_style: *mut ID2D1StrokeStyle,
    ) {
        ((*(*this).vtbl).base.DrawLine)(
            this as *mut c_void,
            p0,
            p1,
            brush as *mut c_void,
            stroke_width,
            stroke_style,
        );
    }

    pub unsafe fn draw_bitmap(
        this: *mut Self,
        bitmap: *mut ID2D1Bitmap,
        dest: &D2D1RectF,
        opacity: f32,
        interpolation: i32,
    ) {
        ((*(*this).vtbl).base.DrawBitmap)(
            this as *mut c_void,
            bitmap,
            dest,
            opacity,
            interpolation,
            std::ptr::null(),
        );
    }

    pub unsafe fn draw_text_layout(
        this: *mut Self,
        origin: D2D1Point2F,
        layout: *mut IDWriteTextLayout,
        brush: *mut ID2D1SolidColorBrush,
        options: u32,
    ) {
        ((*(*this).vtbl).base.DrawTextLayout)(
            this as *mut c_void,
            origin,
            layout,
            brush as *mut c_void,
            options,
        );
    }
}

#[repr(C)]
pub struct ID2D1BrushVtbl {
    pub base: ID2D1ResourceVtbl,
    pub SetOpacity: usize,
    pub SetTransform: usize,
    pub GetOpacity: usize,
    pub GetTransform: usize,
}

#[repr(C)]
pub struct ID2D1SolidColorBrushVtbl {
    pub base: ID2D1BrushVtbl,
    pub SetColor: unsafe extern "system" fn(*mut c_void, *const D2D1ColorF),
    pub GetColor: usize,
}

#[repr(C)]
pub struct ID2D1SolidColorBrush {
    pub vtbl: *const ID2D1SolidColorBrushVtbl,
}

impl ID2D1SolidColorBrush {
    pub unsafe fn set_color(this: *mut Self, color: &D2D1ColorF) {
        ((*(*this).vtbl).SetColor)(this as *mut c_void, color);
    }
}

#[repr(C)]
pub struct ID2D1StrokeStyle {
    pub vtbl: *const IUnknownVtbl,
}

#[repr(C)]
pub struct ID2D1Bitmap {
    pub vtbl: *const IUnknownVtbl,
}

// --- DirectWrite ---

#[repr(C)]
pub struct IDWriteFactoryVtbl {
    pub base: IUnknownVtbl,
    pub GetSystemFontCollection: usize,          // 3
    pub CreateCustomFontCollection: usize,       // 4
    pub RegisterFontCollectionLoader: usize,     // 5
    pub UnregisterFontCollectionLoader: usize,   // 6
    pub CreateFontFileReference: usize,          // 7
    pub CreateCustomFontFileReference: usize,    // 8
    pub CreateFontFace: usize,                   // 9
    pub CreateRenderingParams: usize,            // 10
    pub CreateMonitorRenderingParams: usize,     // 11
    pub CreateCustomRenderingParams: usize,      // 12
    pub RegisterFontFileLoader: usize,           // 13
    pub UnregisterFontFileLoader: usize,         // 14
    pub CreateTextFormat: unsafe extern "system" fn(
        *mut c_void,
        *const u16,
        *mut c_void,
        i32,
        i32,
        i32,
        f32,
        *const u16,
        *mut *mut IDWriteTextFormat,
    ) -> HRESULT, // 15
    pub CreateTypography: usize,                 // 16
    pub GetGdiInterop: usize,                    // 17
    pub CreateTextLayout: unsafe extern "system" fn(
        *mut c_void,
        *const u16,
        u32,
        *mut IDWriteTextFormat,
        f32,
        f32,
        *mut *mut IDWriteTextLayout,
    ) -> HRESULT, // 18
    pub CreateGdiCompatibleTextLayout: usize,    // 19
    pub CreateEllipsisTrimmingSign: unsafe extern "system" fn(
        *mut c_void,
        *mut IDWriteTextFormat,
        *mut *mut c_void,
    ) -> HRESULT, // 20
}

#[repr(C)]
pub struct IDWriteFactory {
    pub vtbl: *const IDWriteFactoryVtbl,
}

impl IDWriteFactory {
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn create_text_format(
        this: *mut Self,
        font_family: *const u16,
        font_collection: *mut c_void,
        weight: i32,
        style: i32,
        stretch: i32,
        font_size: f32,
        locale: *const u16,
        out: *mut *mut IDWriteTextFormat,
    ) -> HRESULT {
        ((*(*this).vtbl).CreateTextFormat)(
            this as *mut c_void,
            font_family,
            font_collection,
            weight,
            style,
            stretch,
            font_size,
            locale,
            out,
        )
    }

    pub unsafe fn create_text_layout(
        this: *mut Self,
        text: *const u16,
        len: u32,
        format: *mut IDWriteTextFormat,
        max_width: f32,
        max_height: f32,
        out: *mut *mut IDWriteTextLayout,
    ) -> HRESULT {
        ((*(*this).vtbl).CreateTextLayout)(
            this as *mut c_void,
            text,
            len,
            format,
            max_width,
            max_height,
            out,
        )
    }

    pub unsafe fn create_ellipsis_trimming_sign(
        this: *mut Self,
        format: *mut IDWriteTextFormat,
        out: *mut *mut c_void,
    ) -> HRESULT {
        ((*(*this).vtbl).CreateEllipsisTrimmingSign)(this as *mut c_void, format, out)
    }
}

#[repr(C)]
pub struct IDWriteTextFormatVtbl {
    pub base: IUnknownVtbl,
    pub SetTextAlignment: usize,            // 3
    pub SetParagraphAlignment: usize,       // 4
    pub SetWordWrapping: unsafe extern "system" fn(*mut c_void, i32) -> HRESULT, // 5
    pub SetReadingDirection: usize,         // 6
    pub SetFlowDirection: usize,            // 7
    pub SetIncrementalTabStop: usize,       // 8
    pub SetTrimming:
        unsafe extern "system" fn(*mut c_void, *const DWriteTrimming, *mut c_void) -> HRESULT, // 9
    pub SetLineSpacing: usize,              // 10
    pub GetTextAlignment: usize,            // 11
    pub GetParagraphAlignment: usize,       // 12
    pub GetWordWrapping: usize,             // 13
    pub GetReadingDirection: usize,         // 14
    pub GetFlowDirection: usize,            // 15
    pub GetIncrementalTabStop: usize,       // 16
    pub GetTrimming: usize,                 // 17
    pub GetLineSpacing: usize,              // 18
    pub GetFontCollection: usize,           // 19
    pub GetFontFamilyNameLength: usize,     // 20
    pub GetFontFamilyName: usize,           // 21
    pub GetFontWeight: usize,               // 22
    pub GetFontStyle: usize,                // 23
    pub GetFontStretch: usize,              // 24
    pub GetFontSize: usize,                 // 25
    pub GetLocaleNameLength: usize,         // 26
    pub GetLocaleName: usize,               // 27
}

#[repr(C)]
pub struct IDWriteTextFormat {
    pub vtbl: *const IDWriteTextFormatVtbl,
}

impl IDWriteTextFormat {
    pub unsafe fn set_word_wrapping(this: *mut Self, wrapping: i32) -> HRESULT {
        ((*(*this).vtbl).SetWordWrapping)(this as *mut c_void, wrapping)
    }
}

#[repr(C)]
pub struct IDWriteTextLayoutVtbl {
    pub base: IDWriteTextFormatVtbl,
    // 28..58 (31 methods before GetMetrics)
    pub SetMaxWidth: usize,            // 28
    pub SetMaxHeight: usize,           // 29
    pub SetFontCollection: usize,      // 30
    pub SetFontFamilyName: usize,      // 31
    pub SetFontWeight: usize,          // 32
    pub SetFontStyle: usize,           // 33
    pub SetFontStretch: usize,         // 34
    pub SetFontSize: usize,            // 35
    pub SetUnderline: usize,           // 36
    pub SetStrikethrough: usize,       // 37
    pub SetDrawingEffect: usize,       // 38
    pub SetInlineObject: usize,        // 39
    pub SetTypography: usize,          // 40
    pub SetLocaleName: usize,          // 41
    pub GetMaxWidth: usize,            // 42
    pub GetMaxHeight: usize,           // 43
    pub GetFontCollection: usize,      // 44
    pub GetFontFamilyNameLength: usize, // 45
    pub GetFontFamilyName: usize,      // 46
    pub GetFontWeight: usize,          // 47
    pub GetFontStyle: usize,           // 48
    pub GetFontStretch: usize,         // 49
    pub GetFontSize: usize,            // 50
    pub GetUnderline: usize,           // 51
    pub GetStrikethrough: usize,       // 52
    pub GetDrawingEffect: usize,       // 53
    pub GetInlineObject: usize,        // 54
    pub GetTypography: usize,          // 55
    pub GetLocaleNameLength: usize,    // 56
    pub GetLocaleName: usize,          // 57
    pub Draw: usize,                   // 58
    pub GetLineMetrics: usize,         // 59
    pub GetMetrics:
        unsafe extern "system" fn(*mut c_void, *mut DWriteTextMetrics) -> HRESULT, // 60
    pub GetOverhangMetrics: usize,     // 61
    pub GetClusterMetrics: unsafe extern "system" fn(
        *mut c_void,
        *mut DWriteClusterMetrics,
        u32,
        *mut u32,
    ) -> HRESULT, // 62
}

const _: () = assert!(
    std::mem::offset_of!(IDWriteTextLayoutVtbl, GetMetrics) == 60 * std::mem::size_of::<usize>()
);
const _: () = assert!(
    std::mem::offset_of!(IDWriteTextLayoutVtbl, GetClusterMetrics)
        == 62 * std::mem::size_of::<usize>()
);

#[repr(C)]
pub struct IDWriteTextLayout {
    pub vtbl: *const IDWriteTextLayoutVtbl,
}

impl IDWriteTextLayout {
    pub unsafe fn set_word_wrapping(this: *mut Self, wrapping: i32) -> HRESULT {
        ((*(*this).vtbl).base.SetWordWrapping)(this as *mut c_void, wrapping)
    }

    pub unsafe fn set_trimming(
        this: *mut Self,
        trimming: &DWriteTrimming,
        sign: *mut c_void,
    ) -> HRESULT {
        ((*(*this).vtbl).base.SetTrimming)(this as *mut c_void, trimming, sign)
    }

    pub unsafe fn get_metrics(this: *mut Self, out: *mut DWriteTextMetrics) -> HRESULT {
        ((*(*this).vtbl).GetMetrics)(this as *mut c_void, out)
    }

    pub unsafe fn get_cluster_metrics(
        this: *mut Self,
        clusters: *mut DWriteClusterMetrics,
        max_count: u32,
        actual_count: *mut u32,
    ) -> HRESULT {
        ((*(*this).vtbl).GetClusterMetrics)(this as *mut c_void, clusters, max_count, actual_count)
    }
}

// --- WIC ---

#[repr(C)]
pub struct IWICImagingFactoryVtbl {
    pub base: IUnknownVtbl,
    pub CreateDecoderFromFilename: usize, // 3
    pub CreateDecoderFromStream: unsafe extern "system" fn(
        *mut c_void,
        *mut c_void,
        *const Guid,
        i32,
        *mut *mut IWICBitmapDecoder,
    ) -> HRESULT, // 4
    pub CreateDecoderFromFileHandle: usize, // 5
    pub CreateComponentInfo: usize,         // 6
    pub CreateDecoder: usize,               // 7
    pub CreateEncoder: usize,               // 8
    pub CreatePalette: usize,               // 9
    pub CreateFormatConverter:
        unsafe extern "system" fn(*mut c_void, *mut *mut IWICFormatConverter) -> HRESULT, // 10
}

#[repr(C)]
pub struct IWICImagingFactory {
    pub vtbl: *const IWICImagingFactoryVtbl,
}

impl IWICImagingFactory {
    pub unsafe fn create_decoder_from_stream(
        this: *mut Self,
        stream: *mut c_void,
        options: i32,
        out: *mut *mut IWICBitmapDecoder,
    ) -> HRESULT {
        ((*(*this).vtbl).CreateDecoderFromStream)(
            this as *mut c_void,
            stream,
            std::ptr::null(),
            options,
            out,
        )
    }

    pub unsafe fn create_format_converter(
        this: *mut Self,
        out: *mut *mut IWICFormatConverter,
    ) -> HRESULT {
        ((*(*this).vtbl).CreateFormatConverter)(this as *mut c_void, out)
    }
}

#[repr(C)]
pub struct IWICBitmapDecoderVtbl {
    pub base: IUnknownVtbl,
    pub QueryCapability: usize,        // 3
    pub Initialize: usize,             // 4
    pub GetContainerFormat: usize,     // 5
    pub GetDecoderInfo: usize,         // 6
    pub CopyPalette: usize,            // 7
    pub GetMetadataQueryReader: usize, // 8
    pub GetPreview: usize,             // 9
    pub GetColorContexts: usize,       // 10
    pub GetThumbnail: usize,           // 11
    pub GetFrameCount: usize,          // 12
    pub GetFrame: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT, // 13
}

#[repr(C)]
pub struct IWICBitmapDecoder {
    pub vtbl: *const IWICBitmapDecoderVtbl,
}

impl IWICBitmapDecoder {
    pub unsafe fn get_frame(this: *mut Self, index: u32, out: *mut *mut c_void) -> HRESULT {
        ((*(*this).vtbl).GetFrame)(this as *mut c_void, index, out)
    }
}

#[repr(C)]
pub struct IWICBitmapSourceVtbl {
    pub base: IUnknownVtbl,
    pub GetSize: usize,        // 3
    pub GetPixelFormat: usize, // 4
    pub GetResolution: usize,  // 5
    pub CopyPalette: usize,    // 6
    pub CopyPixels: usize,     // 7
}

#[repr(C)]
pub struct IWICFormatConverterVtbl {
    pub base: IWICBitmapSourceVtbl,
    pub Initialize: unsafe extern "system" fn(
        *mut c_void,
        *mut c_void,
        *const Guid,
        i32,
        *mut c_void,
        f64,
        i32,
    ) -> HRESULT, // 8
}

#[repr(C)]
pub struct IWICFormatConverter {
    pub vtbl: *const IWICFormatConverterVtbl,
}

impl IWICFormatConverter {
    pub unsafe fn initialize(
        this: *mut Self,
        source: *mut c_void,
        dst_format: &Guid,
        dither: i32,
        palette: *mut c_void,
        alpha_threshold: f64,
        palette_translate: i32,
    ) -> HRESULT {
        ((*(*this).vtbl).Initialize)(
            this as *mut c_void,
            source,
            dst_format,
            dither,
            palette,
            alpha_threshold,
            palette_translate,
        )
    }
}
