use parking_lot::Mutex;
use std::collections::HashMap;
use windows::core::{Interface, HSTRING};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F,
    D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap1, ID2D1Device, ID2D1DeviceContext, ID2D1Factory1,
    ID2D1RenderTarget, ID2D1SolidColorBrush, D2D1_BITMAP_OPTIONS_TARGET,
    D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_ROUNDED_RECT,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFactory, IDWriteFactory5, IDWriteFontCollection, IDWriteTextFormat, IDWriteTextLayout,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_BOLD,
    DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_HIT_TEST_METRICS, DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS,
    DWRITE_TEXT_RANGE, DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_UNKNOWN,
    DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory2, IDXGIDevice, IDXGIFactory2, IDXGISurface, IDXGISwapChain1,
    DXGI_CREATE_FACTORY_FLAGS, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG,
    DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Graphics::Gdi::HMONITOR;

pub const COLOR_BG: u32 = 0xFF000000;
pub const COLOR_SURFACE: u32 = 0xFF0A0A0A;
pub const COLOR_SURFACE_VARIANT: u32 = 0xFF151515;
pub const COLOR_INPUT: u32 = 0xFF101010;
pub const COLOR_OUTLINE: u32 = 0xFF2A2A2A;
pub const COLOR_OUTLINE_STRONG: u32 = 0xFF3D3D3D;
pub const COLOR_TEXT: u32 = 0xFFFFFFFF;
pub const COLOR_MUTED: u32 = 0xFFAAAAAA;
pub const COLOR_DIM: u32 = 0xFF6F6F6F;
pub const COLOR_ACCENT: u32 = 0xFF7EB6FF;
pub const COLOR_ACCENT_DIM: u32 = 0xFF58A6FF;
pub const COLOR_DANGER: u32 = 0xFFF85149;
pub const COLOR_OK: u32 = 0xFF6FCF97;
pub const COLOR_SELECTED: u32 = 0xFF1B1B1B;
pub const COLOR_HOVER: u32 = 0xFF151515;

pub fn color(hex: u32) -> D2D1_COLOR_F {
    let a = ((hex >> 24) & 0xFF) as f32 / 255.0;
    let r = ((hex >> 16) & 0xFF) as f32 / 255.0;
    let g = ((hex >> 8) & 0xFF) as f32 / 255.0;
    let b = (hex & 0xFF) as f32 / 255.0;
    D2D1_COLOR_F { r, g, b, a }
}

pub fn rect(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

pub fn inset(r: D2D_RECT_F, dx: f32, dy: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.left + dx,
        top: r.top + dy,
        right: r.right - dx,
        bottom: r.bottom - dy,
    }
}

#[derive(Clone)]
pub struct Fonts {
    regular: IDWriteTextFormat,
    medium: IDWriteTextFormat,
    semibold: IDWriteTextFormat,
    bold: IDWriteTextFormat,
    mono: IDWriteTextFormat,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct TextKey {
    size: u32,
    weight: u16,
    mono: bool,
    align: u8,
    wrap: bool,
}

pub struct TextMetrics {
    pub width: f32,
    pub height: f32,
    pub line_count: u32,
}

pub struct Gfx {
    d2d: ID2D1DeviceContext,
    rt: ID2D1RenderTarget,
    swap: IDXGISwapChain1,
    _dcomp: IDCompositionDevice,
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual,
    _bitmap: Option<ID2D1Bitmap1>,
    dwrite: IDWriteFactory,
    font_collection: Option<IDWriteFontCollection>,
    formats: Mutex<HashMap<TextKey, IDWriteTextFormat>>,
    brushes: Mutex<HashMap<u32, ID2D1SolidColorBrush>>,
    pub width: u32,
    pub height: u32,
}

impl Gfx {
    pub fn new(hwnd: HWND, width: u32, height: u32) -> Result<Self, String> {
        unsafe {
            let d2d_factory: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                    .map_err(|e| format!("Direct2D factory: {e}"))?;
            let mut device: Option<ID3D11Device> = None;
            let mut feature = windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL(0);
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                windows::Win32::Foundation::HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                Some(&mut feature),
                None,
            )
            .map_err(|e| format!("D3D11 device: {e}"))?;
            let device = device.ok_or_else(|| "No D3D11 device".to_string())?;
            let dxgi_device: IDXGIDevice = device.cast().map_err(|e| e.to_string())?;
            let d2d_device: ID2D1Device = d2d_factory
                .CreateDevice(&dxgi_device)
                .map_err(|e| format!("Direct2D device: {e}"))?;
            let d2d = d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .map_err(|e| e.to_string())?;
            d2d.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);

            let dxgi_factory: IDXGIFactory2 =
                CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).map_err(|e| e.to_string())?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: width.max(1),
                Height: height.max(1),
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: false.into(),
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                Flags: 0,
            };
            let swap = dxgi_factory
                .CreateSwapChainForComposition(&dxgi_device, &desc, None)
                .map_err(|e| format!("Composition swapchain: {e}"))?;

            let dcomp: IDCompositionDevice =
                DCompositionCreateDevice(&dxgi_device).map_err(|e| format!("DirectComposition: {e}"))?;
            let target = dcomp
                .CreateTargetForHwnd(hwnd, true)
                .map_err(|e| format!("DComp target: {e}"))?;
            let visual = dcomp.CreateVisual().map_err(|e| e.to_string())?;
            visual.SetContent(&swap).map_err(|e| e.to_string())?;
            target.SetRoot(&visual).map_err(|e| e.to_string())?;
            dcomp.Commit().map_err(|e| e.to_string())?;

            let dwrite: IDWriteFactory =
                windows::Win32::Graphics::DirectWrite::DWriteCreateFactory(
                    windows::Win32::Graphics::DirectWrite::DWRITE_FACTORY_TYPE_SHARED,
                )
                .map_err(|e| format!("DirectWrite: {e}"))?;

            let rt: ID2D1RenderTarget = d2d.cast().map_err(|e| e.to_string())?;
            let mut gfx = Self {
                d2d,
                rt,
                swap,
                _dcomp: dcomp,
                _target: target,
                _visual: visual,
                _bitmap: None,
                dwrite,
                font_collection: None,
                formats: Mutex::new(HashMap::new()),
                brushes: Mutex::new(HashMap::new()),
                width: width.max(1),
                height: height.max(1),
            };
            gfx.install_fonts();
            gfx.attach_target()?;
            Ok(gfx)
        }
    }

    fn install_fonts(&mut self) {
        let mut fallback = None;
        unsafe {
            let mut collection = None;
            if let Ok(factory5) = self.dwrite.cast::<IDWriteFactory5>() {
                let mut ok = false;
                if let Ok(loader) = factory5.CreateInMemoryFontFileLoader() {
                    if self.dwrite.RegisterFontFileLoader(&loader).is_ok() {
                        if let Ok(mut builder) = factory5.CreateFontSetBuilder() {
                            let files: &[&[u8]] = &[
                                include_bytes!("../assets/Geist-Regular.ttf"),
                                include_bytes!("../assets/Geist-Medium.ttf"),
                                include_bytes!("../assets/Geist-SemiBold.ttf"),
                                include_bytes!("../assets/Geist-Italic.ttf"),
                                include_bytes!("../assets/Geist-BoldItalic.ttf"),
                                include_bytes!("../assets/GeistMono-Regular.ttf"),
                            ];
                            for bytes in files {
                                if let Ok(file) = loader.CreateInMemoryFontFileReference(
                                    &self.dwrite,
                                    bytes.as_ptr() as *const _,
                                    bytes.len() as u32,
                                    None,
                                ) {
                                    let _ = builder.AddFontFile(&file);
                                }
                            }
                            if let Ok(font_set) = builder.CreateFontSet() {
                                if let Ok(coll) =
                                    factory5.CreateFontCollectionFromFontSet(&font_set)
                                {
                                    collection = Some(coll.cast().unwrap_or_else(|_| coll.into()));
                                    ok = true;
                                }
                            }
                        }
                    }
                }
                let _ = ok;
            }
            self.font_collection = collection;
            if self.font_collection.is_none() {
                unsafe {
                    let _ = self
                        .dwrite
                        .GetSystemFontCollection(&mut fallback, false);
                }
                self.font_collection = fallback;
            }
        }
    }

    fn system_collection(&self) -> Option<IDWriteFontCollection> {
        self.font_collection.clone()
    }

    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), String> {
        let width = width.max(1);
        let height = height.max(1);
        if width == self.width && height == self.height && self._bitmap.is_some() {
            return Ok(());
        }
        unsafe {
            self.d2d.SetTarget(None);
            self._bitmap = None;
            let _ = self.swap.ResizeBuffers(
                0,
                width,
                height,
                DXGI_FORMAT_UNKNOWN,
                DXGI_SWAP_CHAIN_FLAG(0),
            );
            self.width = width;
            self.height = height;
            self.attach_target()?;
        }
        Ok(())
    }

    fn attach_target(&mut self) -> Result<(), String> {
        unsafe {
            let surface: IDXGISurface = self.swap.GetBuffer(0).map_err(|e| e.to_string())?;
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET
                    | windows::Win32::Graphics::Direct2D::D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                colorContext: std::mem::ManuallyDrop::new(None),
            };
            let bitmap: ID2D1Bitmap1 = self
                .d2d
                .CreateBitmapFromDxgiSurface(&surface, Some(&props))
                .map_err(|e| format!("D2D target bitmap: {e}"))?;
            self.d2d.SetTarget(&bitmap);
            self._bitmap = Some(bitmap);
        }
        Ok(())
    }

    pub fn begin(&self) {
        unsafe {
            self.rt.BeginDraw();
            self.rt.Clear(Some(&color(0x00000000)));
        }
    }

    pub fn present(&self) {
        unsafe {
            let _ = self.rt.EndDraw(None, None);
            let _ = self.swap.Present(0, windows::Win32::Graphics::Dxgi::DXGI_PRESENT(0));
        }
    }

    fn brush(&self, color_hex: u32) -> ID2D1SolidColorBrush {
        if let Some(brush) = self.brushes.lock().get(&color_hex) {
            return brush.clone();
        }
        let brush = unsafe {
            self.rt
                .CreateSolidColorBrush(&color(color_hex), None)
                .expect("solid brush")
        };
        self.brushes.lock().insert(color_hex, brush.clone());
        brush
    }

    pub fn fill_rect(&self, r: D2D_RECT_F, color_hex: u32) {
        unsafe {
            self.rt.FillRectangle(&r, &self.brush(color_hex));
        }
    }

    pub fn fill_rounded(&self, r: D2D_RECT_F, radius: f32, color_hex: u32) {
        let rounded = D2D1_ROUNDED_RECT {
            rect: r,
            radiusX: radius,
            radiusY: radius,
        };
        unsafe {
            self.rt
                .FillRoundedRectangle(&rounded, &self.brush(color_hex));
        }
    }

    pub fn stroke_rect(&self, r: D2D_RECT_F, color_hex: u32, width: f32) {
        unsafe {
            self.rt
                .DrawRectangle(&r, &self.brush(color_hex), width, None);
        }
    }

    pub fn stroke_rounded(&self, r: D2D_RECT_F, radius: f32, color_hex: u32, width: f32) {
        let rounded = D2D1_ROUNDED_RECT {
            rect: r,
            radiusX: radius,
            radiusY: radius,
        };
        unsafe {
            self.rt
                .DrawRoundedRectangle(&rounded, &self.brush(color_hex), width, None);
        }
    }

    pub fn line(&self, x1: f32, y1: f32, x2: f32, y2: f32, color_hex: u32, width: f32) {
        unsafe {
            self.rt.DrawLine(
                D2D_POINT_2F { x: x1, y: y1 },
                D2D_POINT_2F { x: x2, y: y2 },
                &self.brush(color_hex),
                width,
                None,
            );
        }
    }

    pub fn ring(&self, cx: f32, cy: f32, radius: f32, width: f32, color_hex: u32) {
        let r = rect(cx - radius, cy - radius, radius * 2.0, radius * 2.0);
        self.stroke_rounded(r, radius, color_hex, width);
    }

    pub fn push_clip(&self, r: D2D_RECT_F) {
        unsafe {
            self.rt.PushAxisAlignedClip(&r, windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }
    }

    pub fn pop_clip(&self) {
        unsafe {
            self.rt.PopAxisAlignedClip();
        }
    }

    fn make_format(
        &self,
        size: f32,
        weight: DWRITE_FONT_WEIGHT,
        mono: bool,
        align: u8,
        wrap: bool,
    ) -> IDWriteTextFormat {
        let key = TextKey {
            size: (size * 100.0).round() as u32,
            weight: weight.0 as u16,
            mono,
            align,
            wrap,
        };
        if let Some(format) = self.formats.lock().get(&key) {
            return format.clone();
        }
        unsafe {
            let family = HSTRING::from(if mono { "Geist Mono" } else { "Geist" });
            let collection = self.font_collection.clone();
            let format = if let Some(collection) = collection {
                self.dwrite
                    .CreateTextFormat(
                        &family,
                        Some(&collection),
                        weight,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        size,
                        &HSTRING::new(),
                    )
            } else {
                let system = self.system_collection().unwrap_or_else(|| {
                    let mut fallback = None;
                    unsafe {
                        let _ = self
                            .dwrite
                            .GetSystemFontCollection(&mut fallback, false);
                    }
                    fallback.expect("system collection")
                });
                self.dwrite.CreateTextFormat(
                    &family,
                    Some(&system),
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    &HSTRING::new(),
                )
            }
            .unwrap_or_else(|_| {
                self.dwrite
                    .CreateTextFormat(
                        &HSTRING::from("Segoe UI"),
                        None,
                        weight,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        size,
                        &HSTRING::new(),
                    )
                    .expect("fallback text format")
            });
            format
                .SetTextAlignment(match align {
                    1 => DWRITE_TEXT_ALIGNMENT_CENTER,
                    2 => DWRITE_TEXT_ALIGNMENT_TRAILING,
                    _ => DWRITE_TEXT_ALIGNMENT_LEADING,
                })
                .ok();
            format
                .SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)
                .ok();
            format
                .SetWordWrapping(if wrap {
                    DWRITE_WORD_WRAPPING_WRAP
                } else {
                    DWRITE_WORD_WRAPPING_NO_WRAP
                })
                .ok();
            self.formats.lock().insert(key, format.clone());
            format
        }
    }

    pub fn layout(
        &self,
        text: &str,
        size: f32,
        weight: u16,
        mono: bool,
        max_width: f32,
        align: u8,
        wrap: bool,
    ) -> (IDWriteTextLayout, TextMetrics) {
        let weight = match weight {
            600..=699 => DWRITE_FONT_WEIGHT_SEMI_BOLD,
            700..=899 => DWRITE_FONT_WEIGHT_BOLD,
            500..=599 => DWRITE_FONT_WEIGHT_MEDIUM,
            _ => DWRITE_FONT_WEIGHT_NORMAL,
        };
        let format = self.make_format(size, weight, mono, align, wrap);
        let wide: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            let layout = self
                .dwrite
                .CreateTextLayout(&wide, &format, max_width.max(1.0), 100000.0)
                .expect("text layout");
            let mut metrics = DWRITE_TEXT_METRICS::default();
            let _ = layout.GetMetrics(&mut metrics);
            (
                layout,
                TextMetrics {
                    width: metrics.width,
                    height: metrics.height,
                    line_count: metrics.lineCount,
                },
            )
        }
    }

    pub fn measure(
        &self,
        text: &str,
        size: f32,
        weight: u16,
        mono: bool,
        max_width: f32,
        align: u8,
        wrap: bool,
    ) -> TextMetrics {
        self.layout(text, size, weight, mono, max_width, align, wrap).1
    }

    pub fn measure_italic(
        &self,
        text: &str,
        size: f32,
        weight: u16,
        mono: bool,
        max_width: f32,
        align: u8,
        wrap: bool,
    ) -> TextMetrics {
        self.layout_italic(text, size, weight, mono, max_width, align, wrap).1
    }

    pub fn layout_italic(
        &self,
        text: &str,
        size: f32,
        weight: u16,
        mono: bool,
        max_width: f32,
        align: u8,
        wrap: bool,
    ) -> (IDWriteTextLayout, TextMetrics) {
        let (layout, metrics) = self.layout(text, size, weight, mono, max_width, align, wrap);
        let len = text.encode_utf16().count() as u32;
        if len > 0 {
            unsafe {
                let _ = layout.SetFontStyle(
                    windows::Win32::Graphics::DirectWrite::DWRITE_FONT_STYLE_ITALIC,
                    DWRITE_TEXT_RANGE {
                        startPosition: 0,
                        length: len,
                    },
                );
            }
        }
        (layout, metrics)
    }

    pub fn draw_text_italic(
        &self,
        text: &str,
        x: f32,
        y: f32,
        width: f32,
        size: f32,
        weight: u16,
        mono: bool,
        color_hex: u32,
    ) {
        let (layout, _) = self.layout_italic(text, size, weight, mono, width, 0, false);
        self.draw_layout(&layout, x, y, color_hex);
    }

    pub fn space_width(&self, size: f32, weight: u16, mono: bool) -> f32 {
        let pair = self
            .measure("x x", size, weight, mono, 10000.0, 0, false)
            .width;
        let joined = self
            .measure("xx", size, weight, mono, 10000.0, 0, false)
            .width;
        (pair - joined).max(size * 0.18)
    }

    pub fn draw_layout(&self, layout: &IDWriteTextLayout, x: f32, y: f32, color_hex: u32) {
        unsafe {
            self.rt.DrawTextLayout(
                D2D_POINT_2F { x, y },
                layout,
                &self.brush(color_hex),
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
            );
        }
    }

    pub fn draw_text(
        &self,
        text: &str,
        x: f32,
        y: f32,
        width: f32,
        size: f32,
        weight: u16,
        mono: bool,
        color_hex: u32,
        align: u8,
        wrap: bool,
    ) -> TextMetrics {
        let (layout, metrics) = self.layout(text, size, weight, mono, width, align, wrap);
        self.draw_layout(&layout, x, y, color_hex);
        metrics
    }

    pub fn caret_position(
        &self,
        text: &str,
        size: f32,
        weight: u16,
        mono: bool,
        max_width: f32,
        wrap: bool,
        char_pos: usize,
    ) -> (f32, f32, f32) {
        let (layout, _) = self.layout(text, size, weight, mono, max_width, 0, wrap);
        let mut x = 0.0f32;
        let mut y = 0.0f32;
        let mut metrics = DWRITE_HIT_TEST_METRICS::default();
        unsafe {
            let _ = layout.HitTestTextPosition(char_pos as u32, false, &mut x, &mut y, &mut metrics);
        }
        (x, y, metrics.height.max(size * 1.2))
    }

    /// Draws a single line truncated to the available width and returns its
    /// measured height. Used for dense rows where wrapping would break rhythm.
    pub fn draw_text_clipped(
        &self,
        text: &str,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        size: f32,
        weight: u16,
        mono: bool,
        color_hex: u32,
    ) -> f32 {
        let mut clipped = String::new();
        if text.is_empty() {
            return 0.0;
        }
        let (layout, metrics) = self.layout(text, size, weight, mono, width, 0, false);
        unsafe {
            if metrics.width > width && width > 16.0 {
                // DirectWrite trimming is verbose; clip via axis-aligned clip.
                let _ = &mut clipped;
            }
        }
        self.push_clip(rect(x, y, width, height.max(metrics.height)));
        self.draw_layout(&layout, x, y, color_hex);
        self.pop_clip();
        metrics.height
    }
}

/// Converts physical monitor rect into the window's client space. The overlay
/// window is positioned at the monitor origin, so coordinates start at 0.
pub fn monitor_size(monitor: HMONITOR) -> Option<(i32, i32, i32, i32)> {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITORINFO};
    unsafe {
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            let r: RECT = info.rcMonitor;
            Some((r.left, r.top, r.right - r.left, r.bottom - r.top))
        } else {
            None
        }
    }
}
