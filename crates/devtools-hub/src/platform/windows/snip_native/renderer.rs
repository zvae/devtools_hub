//! Windows 原生截屏遮罩的 DirectComposition + Direct2D + DirectWrite 渲染器与离屏导出。
//!
//! 管线架构：
//! - `D3D11CreateDevice`（硬件优先、WARP 回退，`D3D11_CREATE_DEVICE_BGRA_SUPPORT`）
//! - `IDXGIFactory2::CreateSwapChainForComposition`（`DXGI_FORMAT_B8G8R8A8_UNORM` + `DXGI_ALPHA_MODE_PREMULTIPLIED`）
//! - `IDCompositionDevice` + `IDCompositionTarget` + `IDCompositionVisual`（配合窗口 `WS_EX_NOREDIRECTIONBITMAP`，根治首帧白底）
//! - `ID2D1DeviceContext`（DPI 设为 96×96，逻辑 1:1 映射物理像素，零缩放误差）+ `IDWriteFactory`
//!
//! 额外职责：
//! - 处理 `D2DERR_RECREATE_TARGET` / `DXGI_ERROR_DEVICE_REMOVED` / `DXGI_ERROR_DEVICE_RESET` 设备丢失自动重建；
//! - 用与屏幕渲染完全相同的 Direct2D + DirectWrite 逻辑进行离屏位图合成，输出与选区物理像素 1:1 等大的带标注 PNG。

use std::collections::HashMap;
use std::ptr::null;

use anyhow::{anyhow, Result};
use devtools_ui::icons::{self, Icon, Primitive};
use egui::{pos2, vec2, Color32, Pos2, Rect, Vec2};
use image::RgbaImage;
use windows::core::{w, Interface, PCWSTR};
use windows::Win32::Foundation::{D2DERR_RECREATE_TARGET, HMODULE, HWND};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_PIXEL_FORMAT,
    D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap1, ID2D1Device, ID2D1DeviceContext, ID2D1Factory1,
    ID2D1SolidColorBrush, ID2D1StrokeStyle, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
    D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_CPU_READ, D2D1_BITMAP_OPTIONS_TARGET,
    D2D1_BITMAP_PROPERTIES1, D2D1_CAP_STYLE_FLAT, D2D1_CAP_STYLE_ROUND, D2D1_DASH_STYLE_CUSTOM,
    D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_ELLIPSE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_INTERPOLATION_MODE_LINEAR,
    D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, D2D1_LINE_JOIN_ROUND, D2D1_MAP_OPTIONS_READ,
    D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES1,
};
use windows_numerics::{Matrix3x2, Vector2};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1,
    D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, IDWriteTextLayout,
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIFactory2, IDXGISurface, IDXGISwapChain1, DXGI_ERROR_DEVICE_REMOVED,
    DXGI_ERROR_DEVICE_RESET, DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};

use crate::snip::annotation::{arrow_head, Mark};
use crate::snip::toolbar::{
    self, BarState, Bars, Hit, PropVisual, ACCENT, BAR_FILL, BAR_STROKE, HOVER, ICON,
    ICON_DISABLED, RADIUS, TIP_FILL, TIP_RADIUS, TIP_STROKE, TIP_TEXT,
};
use crate::snip::Handle;

/// 选区外半透明暗幕色（与 `ui/snipper` 一致）。
const MASK_COLOR: Color32 = Color32::from_rgba_premultiplied(43, 43, 43, 100);
/// 浮在截图上的深色徽章背景。
const BADGE_BG: Color32 = Color32::from_rgba_premultiplied(24, 24, 26, 230);
const HANDLE_SIZE: f32 = 7.0;
const MAGNIFIER_PIXELS: f32 = 15.0;
const MAGNIFIER_CELL: f32 = 8.0;

/// 渲染一帧所需的全部只读视图状态。
pub(super) struct FrameView<'a> {
    pub width: u32,
    pub height: u32,
    pub scale: f32,
    pub editing: bool,
    pub edit_rect: Option<Rect>,
    pub edit_has_alpha: bool,
    pub selection: Option<Rect>,
    pub highlight: Option<Rect>,
    pub marks: &'a [Mark],
    pub draft: Option<&'a Mark>,
    pub selected_mark: Option<usize>,
    pub text_edit_rect: Option<Rect>,
    pub bars: Option<Bars>,
    pub bar_state: Option<BarState>,
    pub bar_hover: Option<&'a Hit>,
    pub tip: Option<&'a str>,
    pub magnifier: Option<MagnifierView>,
    pub brush_cursor: Option<BrushCursorView>,
    pub scroll: Option<ScrollView<'a>>,
}

/// 放大镜绘制状态。
pub(super) struct MagnifierView {
    pub pointer_px: Pos2,
    pub pixel_rgba: Option<[u8; 4]>,
    pub color_text: String,
}

/// 画笔圆圈光标绘制状态（画笔 / 记号笔 / 马赛克笔刷 / 橡皮擦）。
pub(super) struct BrushCursorView {
    pub center_px: Pos2,
    pub radius_px: f32,
    pub tint: Option<Color32>,
}

/// 滚动截图绘制状态。
pub(super) struct ScrollView<'a> {
    pub hole_px: Rect,
    pub status_text: &'a str,
    pub preview_rect_px: Option<Rect>,
    pub preview_image: Option<(u64, &'a RgbaImage)>,
}

/// DirectComposition + Direct2D + DirectWrite 渲染上下文。
pub(super) struct Renderer {
    hwnd: HWND,
    width: u32,
    height: u32,
    d2d_factory: ID2D1Factory1,
    dwrite: IDWriteFactory,
    _d3d_device: ID3D11Device,
    _d2d_device: ID2D1Device,
    ctx: ID2D1DeviceContext,
    swapchain: IDXGISwapChain1,
    dcomp_device: IDCompositionDevice,
    _dcomp_target: IDCompositionTarget,
    _dcomp_visual: IDCompositionVisual,
    backbuffer: ID2D1Bitmap1,
    brush: ID2D1SolidColorBrush,
    round_stroke: ID2D1StrokeStyle,
    flat_stroke: ID2D1StrokeStyle,
    dashed_stroke: ID2D1StrokeStyle,
    base_bitmap: Option<ID2D1Bitmap1>,
    edit_bitmap: Option<ID2D1Bitmap1>,
    blur_bitmaps: HashMap<u64, ID2D1Bitmap1>,
    scroll_preview: Option<(u64, ID2D1Bitmap1)>,
}

impl Renderer {
    pub(super) fn new(
        hwnd: windows_sys::Win32::Foundation::HWND,
        width: u32,
        height: u32,
        base_image: &RgbaImage,
        edit_image: Option<&RgbaImage>,
    ) -> Result<Self> {
        let hwnd = HWND(hwnd);
        let d2d_factory: ID2D1Factory1 =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let dwrite: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
        let mut renderer = Self::create_device_resources(hwnd, width, height, d2d_factory, dwrite)?;
        renderer.upload_base_images(base_image, edit_image)?;
        Ok(renderer)
    }

    fn create_device_resources(
        hwnd: HWND,
        width: u32,
        height: u32,
        d2d_factory: ID2D1Factory1,
        dwrite: IDWriteFactory,
    ) -> Result<Self> {
        unsafe {
            let feature_levels = [
                D3D_FEATURE_LEVEL_11_1,
                D3D_FEATURE_LEVEL_11_0,
                D3D_FEATURE_LEVEL_10_1,
                D3D_FEATURE_LEVEL_10_0,
            ];
            let mut d3d_device = None;
            let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT;
            let created = D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                flags,
                Some(&feature_levels),
                D3D11_SDK_VERSION,
                Some(&mut d3d_device),
                None,
                None,
            );
            if created.is_err() {
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_WARP,
                    HMODULE::default(),
                    flags,
                    Some(&feature_levels),
                    D3D11_SDK_VERSION,
                    Some(&mut d3d_device),
                    None,
                    None,
                )?;
            }
            let d3d_device = d3d_device.ok_or_else(|| anyhow!("创建 D3D11 设备失败"))?;
            let dxgi_device: IDXGIDevice = d3d_device.cast()?;
            let dxgi_adapter = dxgi_device.GetAdapter()?;
            let dxgi_factory: IDXGIFactory2 = dxgi_adapter.GetParent()?;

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
            let swapchain = dxgi_factory.CreateSwapChainForComposition(&dxgi_device, &desc, None)?;

            let dcomp_device: IDCompositionDevice = DCompositionCreateDevice(&dxgi_device)?;
            let dcomp_target = dcomp_device.CreateTargetForHwnd(hwnd, true)?;
            let dcomp_visual = dcomp_device.CreateVisual()?;
            dcomp_visual.SetContent(&swapchain)?;
            dcomp_target.SetRoot(&dcomp_visual)?;

            let d2d_device = d2d_factory.CreateDevice(&dxgi_device)?;
            let ctx = d2d_device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            // 始终以 96 DPI 1:1 物理像素坐标绘制，UI 逻辑元素显式乘以 `display.scale`。
            ctx.SetDpi(96.0, 96.0);

            let surface: IDXGISurface = swapchain.GetBuffer(0)?;
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                colorContext: std::mem::ManuallyDrop::new(None),
            };
            let backbuffer = ctx.CreateBitmapFromDxgiSurface(&surface, Some(&props))?;
            ctx.SetTarget(&backbuffer);

            let brush = ctx.CreateSolidColorBrush(&color_f(Color32::WHITE), None)?;
            let round_stroke: ID2D1StrokeStyle = d2d_factory
                .CreateStrokeStyle(
                    &D2D1_STROKE_STYLE_PROPERTIES1 {
                        startCap: D2D1_CAP_STYLE_ROUND,
                        endCap: D2D1_CAP_STYLE_ROUND,
                        lineJoin: D2D1_LINE_JOIN_ROUND,
                        ..Default::default()
                    },
                    None,
                )?
                .into();
            let flat_stroke: ID2D1StrokeStyle = d2d_factory
                .CreateStrokeStyle(
                    &D2D1_STROKE_STYLE_PROPERTIES1 {
                        startCap: D2D1_CAP_STYLE_FLAT,
                        endCap: D2D1_CAP_STYLE_FLAT,
                        lineJoin: D2D1_LINE_JOIN_ROUND,
                        ..Default::default()
                    },
                    None,
                )?
                .into();
            let dashes = [4.0f32, 3.0f32];
            let dashed_stroke: ID2D1StrokeStyle = d2d_factory
                .CreateStrokeStyle(
                    &D2D1_STROKE_STYLE_PROPERTIES1 {
                        startCap: D2D1_CAP_STYLE_FLAT,
                        endCap: D2D1_CAP_STYLE_FLAT,
                        dashStyle: D2D1_DASH_STYLE_CUSTOM,
                        ..Default::default()
                    },
                    Some(&dashes),
                )?
                .into();

            Ok(Self {
                hwnd,
                width,
                height,
                d2d_factory,
                dwrite,
                _d3d_device: d3d_device,
                _d2d_device: d2d_device,
                ctx,
                swapchain,
                dcomp_device,
                _dcomp_target: dcomp_target,
                _dcomp_visual: dcomp_visual,
                backbuffer,
                brush,
                round_stroke,
                flat_stroke,
                dashed_stroke,
                base_bitmap: None,
                edit_bitmap: None,
                blur_bitmaps: HashMap::new(),
                scroll_preview: None,
            })
        }
    }

    fn upload_base_images(
        &mut self,
        base_image: &RgbaImage,
        edit_image: Option<&RgbaImage>,
    ) -> Result<()> {
        self.base_bitmap = Some(self.create_bitmap_from_rgba(base_image, false)?);
        self.edit_bitmap = match edit_image {
            Some(img) => Some(self.create_bitmap_from_rgba(img, true)?),
            None => None,
        };
        self.blur_bitmaps.clear();
        self.scroll_preview = None;
        Ok(())
    }

    /// 遇到设备丢失（拔插显示器 / RDP / 驱动重置）时重建渲染资源。
    pub(super) fn recreate(
        &mut self,
        base_image: &RgbaImage,
        edit_image: Option<&RgbaImage>,
    ) -> Result<()> {
        let mut fresh = Self::create_device_resources(
            self.hwnd,
            self.width,
            self.height,
            self.d2d_factory.clone(),
            self.dwrite.clone(),
        )?;
        fresh.upload_base_images(base_image, edit_image)?;
        *self = fresh;
        Ok(())
    }

    /// 渲染一帧并提交 DirectComposition；若发生设备丢失返回 `Ok(false)` 提示调用方重建。
    pub(super) fn render(&mut self, view: &FrameView<'_>) -> Result<bool> {
        // 预先确保所有模糊与滚动预览位图就绪（在 BeginDraw 之外上传更稳妥）。
        for mark in view.marks.iter().chain(view.draft) {
            if let Mark::Blur(blur) = mark {
                if !self.blur_bitmaps.contains_key(&blur.id) {
                    let bmp = self.create_bitmap_from_rgba(&blur.image, false)?;
                    self.blur_bitmaps.insert(blur.id, bmp);
                }
            }
        }
        if let Some(scroll) = &view.scroll {
            if let Some((ver, img)) = scroll.preview_image {
                let need = self.scroll_preview.as_ref().is_none_or(|(v, _)| *v != ver);
                if need {
                    let bmp = self.create_bitmap_from_rgba(img, false)?;
                    self.scroll_preview = Some((ver, bmp));
                }
            }
        }

        unsafe {
            self.ctx.SetTarget(&self.backbuffer);
            self.ctx.SetTransform(&Matrix3x2::identity());
            self.ctx.BeginDraw();
            // 始终清为完全透明（alpha = 0）；普通模式随后铺满不透明冻结图，滚动模式选区内部保持透明。
            self.ctx.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));

            let screen_px = Rect::from_min_size(
                Pos2::ZERO,
                vec2(view.width as f32, view.height as f32),
            );
            if let Some(scroll) = &view.scroll {
                self.paint_scroll_frame(view, scroll, screen_px);
            } else {
                self.paint_normal_frame(view, screen_px);
            }

            let end_res = self.ctx.EndDraw(None, None);
            if let Err(err) = end_res {
                if is_device_lost(err.code()) {
                    return Ok(false);
                }
                return Err(err.into());
            }
            let present_hr = self.swapchain.Present(1, DXGI_PRESENT(0));
            if present_hr.is_err() {
                if is_device_lost(present_hr) {
                    return Ok(false);
                }
                present_hr.ok()?;
            }
            self.dcomp_device.Commit()?;
        }
        Ok(true)
    }

    /// 用 Direct2D 离屏位图将底图 + 全部标注精确合成回选区原始物理像素尺寸，彻底消除缩放污染。
    pub(super) fn export_annotated(
        &mut self,
        selection: Rect,
        edit_rect: Option<Rect>,
        edit_has_alpha: bool,
        marks: &[Mark],
    ) -> Result<RgbaImage> {
        let sel = Rect::from_min_max(
            pos2(selection.min.x.floor(), selection.min.y.floor()),
            pos2(selection.max.x.ceil(), selection.max.y.ceil()),
        )
        .intersect(Rect::from_min_size(
            Pos2::ZERO,
            vec2(self.width as f32, self.height as f32),
        ));
        let w = (sel.width().round() as u32).max(1);
        let h = (sel.height().round() as u32).max(1);

        for mark in marks {
            if let Mark::Blur(blur) = mark {
                if !self.blur_bitmaps.contains_key(&blur.id) {
                    let bmp = self.create_bitmap_from_rgba(&blur.image, false)?;
                    self.blur_bitmaps.insert(blur.id, bmp);
                }
            }
        }

        unsafe {
            let target_props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                colorContext: std::mem::ManuallyDrop::new(None),
            };
            let target = self
                .ctx
                .CreateBitmap(D2D_SIZE_U { width: w, height: h }, None, 0, &target_props)?;

            let staging_props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                colorContext: std::mem::ManuallyDrop::new(None),
            };
            let staging =
                self.ctx
                    .CreateBitmap(D2D_SIZE_U { width: w, height: h }, None, 0, &staging_props)?;

            self.ctx.SetTarget(&target);
            self.ctx
                .SetTransform(&Matrix3x2::translation(-sel.min.x, -sel.min.y));
            self.ctx.BeginDraw();
            self.ctx.Clear(Some(&color_f(Color32::BLACK)));
            // 底图 1:1 物理像素。
            if let Some(base) = &self.base_bitmap {
                let full = d2d_rect(Rect::from_min_size(
                    Pos2::ZERO,
                    vec2(self.width as f32, self.height as f32),
                ));
                self.ctx.DrawBitmap(
                    base,
                    Some(&full),
                    1.0,
                    D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                    None,
                    None,
                );
            }
            if let (Some(edit_bmp), Some(er)) = (&self.edit_bitmap, edit_rect) {
                if edit_has_alpha {
                    self.fill_rect(er, Color32::WHITE);
                }
                let dr = d2d_rect(er);
                self.ctx.DrawBitmap(
                    edit_bmp,
                    Some(&dr),
                    1.0,
                    D2D1_INTERPOLATION_MODE_LINEAR,
                    None,
                    None,
                );
            }
            self.ctx
                .PushAxisAlignedClip(&d2d_rect(sel), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            for mark in marks {
                self.paint_mark(mark);
            }
            self.ctx.PopAxisAlignedClip();
            let end = self.ctx.EndDraw(None, None);
            // 无论成功与否都恢复渲染目标到交换链后备缓冲。
            self.ctx.SetTransform(&Matrix3x2::identity());
            self.ctx.SetTarget(&self.backbuffer);
            end?;

            staging.CopyFromBitmap(None, &target, None)?;
            let mapped = staging.Map(D2D1_MAP_OPTIONS_READ)?;
            let mut rgba = Vec::with_capacity((w as usize) * (h as usize) * 4);
            let pitch = mapped.pitch as usize;
            let row_bytes = (w as usize) * 4;
            for y in 0..h as usize {
                let row_ptr = mapped.bits.add(y * pitch);
                let row = std::slice::from_raw_parts(row_ptr, row_bytes);
                for px in row.chunks_exact(4) {
                    rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
                }
            }
            staging.Unmap()?;
            RgbaImage::from_raw(w, h, rgba).ok_or_else(|| anyhow!("构建离屏导出图像失败"))
        }
    }

    /// 用 DirectWrite 精确测量自动换行后的文字尺寸（物理像素）。
    pub(super) fn measure_text(&self, text: &str, font_size_px: f32, max_width_px: f32) -> Vec2 {
        let Ok(layout) = self.create_text_layout(
            text,
            font_size_px,
            false,
            max_width_px.max(font_size_px),
            100_000.0,
            true,
            false,
        ) else {
            return vec2(font_size_px, font_size_px * 1.2);
        };
        let mut metrics = Default::default();
        if unsafe { layout.GetMetrics(&mut metrics) }.is_ok() {
            vec2(
                metrics.widthIncludingTrailingWhitespace.max(font_size_px * 0.5),
                metrics.height.max(font_size_px),
            )
        } else {
            vec2(font_size_px, font_size_px * 1.2)
        }
    }

    /// 用 DirectWrite 测量单行文字尺寸（物理像素）。
    pub(super) fn measure_single_line(&self, text: &str, font_size_px: f32) -> Vec2 {
        let Ok(layout) =
            self.create_text_layout(text, font_size_px, false, 100_000.0, 100_000.0, false, false)
        else {
            return vec2(text.chars().count() as f32 * font_size_px * 0.6, font_size_px);
        };
        let mut metrics = Default::default();
        if unsafe { layout.GetMetrics(&mut metrics) }.is_ok() {
            vec2(metrics.widthIncludingTrailingWhitespace, metrics.height)
        } else {
            vec2(font_size_px, font_size_px)
        }
    }

    unsafe fn paint_normal_frame(&self, view: &FrameView<'_>, screen_px: Rect) {
        // 1. 1:1 物理像素冻结截图。
        if let Some(base) = &self.base_bitmap {
            let full = d2d_rect(screen_px);
            self.ctx.DrawBitmap(
                base,
                Some(&full),
                1.0,
                D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                None,
                None,
            );
        }
        // 2. 编辑贴图模式：覆盖贴图原图。
        if let (Some(edit_bmp), Some(er)) = (&self.edit_bitmap, view.edit_rect) {
            if view.edit_has_alpha {
                self.fill_rect(er, Color32::WHITE);
            }
            let dr = d2d_rect(er);
            self.ctx.DrawBitmap(
                edit_bmp,
                Some(&dr),
                1.0,
                D2D1_INTERPOLATION_MODE_LINEAR,
                None,
                None,
            );
        }
        // 3. 选区内的标注。
        if let Some(sel) = view.selection {
            let clip = sel.intersect(screen_px);
            if clip.is_positive() {
                self.ctx
                    .PushAxisAlignedClip(&d2d_rect(clip), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                for mark in view.marks.iter().chain(view.draft) {
                    self.paint_mark(mark);
                }
                if let Some(selected) = view.selected_mark.and_then(|i| view.marks.get(i)) {
                    self.paint_mark_selection(selected, view.scale);
                }
                self.ctx.PopAxisAlignedClip();
            }
        }
        // 4. 暗幕、选区高亮边框、控制点与尺寸徽章。
        if let Some(highlight) = view.highlight {
            if !view.editing {
                self.paint_mask(screen_px, highlight);
            }
            let border_w = (1.5 * view.scale).max(1.0);
            self.stroke_rect(highlight.expand(border_w * 0.5), border_w, ACCENT);
            if let Some(sel) = view.selection.filter(|_| !view.editing) {
                self.paint_handles(sel, view.scale);
                self.paint_badge(
                    screen_px,
                    sel,
                    view.scale,
                    &format!("{} × {}", sel.width() as u32, sel.height() as u32),
                );
            }
        } else {
            self.fill_rect(screen_px, MASK_COLOR);
        }
        // 5. 正在输入文字时的虚线框。
        if let Some(tr) = view.text_edit_rect {
            self.set_color(Color32::from_gray(140));
            self.ctx.DrawRectangle(
                &d2d_rect(tr.expand(2.0 * view.scale)),
                &self.brush,
                (1.0 * view.scale).max(1.0),
                &self.dashed_stroke,
            );
        }
        // 6. 工具栏、属性栏、Tooltip 与状态提示胶囊。
        if let (Some(bars), Some(state)) = (view.bars, view.bar_state) {
            self.paint_toolbar(&bars, &state, view.bar_hover, view.scale, screen_px);
            if let Some(tip) = view.tip {
                let anchor_px = scale_rect(bars.main, view.scale);
                self.paint_floating_tip(anchor_px, view.scale, tip);
            }
        }
        // 7. 放大镜与画笔圆圈光标。
        if let Some(mag) = &view.magnifier {
            self.paint_magnifier(mag, screen_px, view.scale);
        }
        if let Some(cursor) = &view.brush_cursor {
            self.paint_brush_cursor(cursor, view.scale);
        }
    }

    unsafe fn paint_scroll_frame(
        &self,
        view: &FrameView<'_>,
        scroll: &ScrollView<'_>,
        screen_px: Rect,
    ) {
        let gap = (2.0 * view.scale).round();
        let border_w = (1.5 * view.scale).round().max(1.0);
        let hole = scroll.hole_px.expand(gap);
        // 选区外暗幕（选区内保持 alpha = 0 透明，显示下方真实窗口）。
        self.paint_mask(screen_px, hole);
        self.stroke_rect(hole.expand(border_w * 0.5), border_w, ACCENT);
        self.paint_badge(screen_px, hole, view.scale, scroll.status_text);
        if let (Some(preview_rect), Some((_, bmp))) =
            (scroll.preview_rect_px, &self.scroll_preview)
        {
            let card = preview_rect.expand(3.0 * view.scale);
            let r = 4.0 * view.scale;
            self.fill_rounded_rect(card, r, Color32::from_gray(250));
            let bmp_size = bmp.GetPixelSize();
            let scale_w = preview_rect.width() / (bmp_size.width.max(1) as f32);
            let visible_rows = (preview_rect.height() / scale_w).min(bmp_size.height as f32);
            let src = D2D_RECT_F {
                left: 0.0,
                top: (bmp_size.height as f32 - visible_rows).max(0.0),
                right: bmp_size.width as f32,
                bottom: bmp_size.height as f32,
            };
            let dst = d2d_rect(preview_rect);
            self.ctx.DrawBitmap(
                bmp,
                Some(&dst),
                1.0,
                D2D1_INTERPOLATION_MODE_LINEAR,
                Some(&src),
                None,
            );
            self.stroke_rounded_rect(
                card,
                r,
                (1.0 * view.scale).max(1.0),
                Color32::from_rgba_unmultiplied(0, 0, 0, 60),
            );
        }
        if let (Some(bars), Some(state)) = (view.bars, view.bar_state) {
            self.paint_toolbar(&bars, &state, view.bar_hover, view.scale, screen_px);
        }
    }

    unsafe fn paint_mark(&self, mark: &Mark) {
        match mark {
            Mark::Shape {
                rect,
                ellipse,
                color,
                width,
            } => {
                self.set_color(*color);
                if *ellipse {
                    let c = rect.center();
                    let rx = rect.width() / 2.0;
                    let ry = rect.height() / 2.0;
                    let el = D2D1_ELLIPSE {
                        point: vec2_d2d(c.x, c.y),
                        radiusX: rx,
                        radiusY: ry,
                    };
                    self.ctx.DrawEllipse(&el, &self.brush, *width, None);
                } else {
                    self.ctx
                        .DrawRectangle(&d2d_rect(*rect), &self.brush, *width, None);
                }
            }
            Mark::Arrow {
                from,
                to,
                color,
                width,
            } => {
                let (head, base) = arrow_head(*from, *to, *width);
                self.set_color(*color);
                self.ctx.DrawLine(
                    vec2_d2d(from.x, from.y),
                    vec2_d2d(base.x, base.y),
                    &self.brush,
                    *width,
                    &self.round_stroke,
                );
                self.fill_polygon(&head, *color);
            }
            Mark::Stroke {
                points,
                color,
                width,
            } => {
                if points.is_empty() {
                    return;
                }
                self.set_color(*color);
                if points.len() == 1 {
                    let p = points[0];
                    let el = D2D1_ELLIPSE {
                        point: vec2_d2d(p.x, p.y),
                        radiusX: width / 2.0,
                        radiusY: width / 2.0,
                    };
                    self.ctx.FillEllipse(&el, &self.brush);
                } else {
                    let style = if color.is_opaque() {
                        &self.round_stroke
                    } else {
                        &self.flat_stroke
                    };
                    self.stroke_polyline(points, *color, *width, false, Some(style));
                }
            }
            Mark::Mosaic(mosaic) => {
                for (cell, color) in &mosaic.cells {
                    self.fill_rect(cell.expand(0.5), *color);
                }
            }
            Mark::Blur(blur) => {
                if let Some(bmp) = self.blur_bitmaps.get(&blur.id) {
                    let dr = d2d_rect(blur.rect);
                    self.ctx.DrawBitmap(
                        bmp,
                        Some(&dr),
                        1.0,
                        D2D1_INTERPOLATION_MODE_LINEAR,
                        None,
                        None,
                    );
                }
            }
            Mark::Number {
                center,
                number,
                color,
                radius,
            } => {
                let el = D2D1_ELLIPSE {
                    point: vec2_d2d(center.x, center.y),
                    radiusX: *radius,
                    radiusY: *radius,
                };
                self.set_color(*color);
                self.ctx.FillEllipse(&el, &self.brush);
                self.set_color(Color32::WHITE);
                self.ctx.DrawEllipse(&el, &self.brush, 1.5, None);
                let text_color = if color.r() as u32 + color.g() as u32 + color.b() as u32 > 600 {
                    Color32::from_rgb(30, 30, 34)
                } else {
                    Color32::WHITE
                };
                let label = number.to_string();
                let font_size = (radius * 1.15).max(10.0);
                let box_rect = Rect::from_center_size(*center, Vec2::splat(*radius * 2.0));
                self.draw_text_in_rect(&label, box_rect, font_size, true, text_color, true);
            }
            Mark::Text {
                pos,
                text,
                color,
                size,
                wrap,
                ..
            } => {
                if let Ok(layout) = self.create_text_layout(
                    text,
                    *size,
                    false,
                    wrap.max(*size),
                    100_000.0,
                    true,
                    false,
                ) {
                    self.set_color(*color);
                    self.ctx.DrawTextLayout(
                        vec2_d2d(pos.x, pos.y),
                        &layout,
                        &self.brush,
                        D2D1_DRAW_TEXT_OPTIONS_NONE,
                    );
                }
            }
        }
    }

    unsafe fn paint_mark_selection(&self, mark: &Mark, scale: f32) {
        let bounds = mark.bounds();
        if !bounds.is_positive() {
            return;
        }
        let rect = bounds.expand(4.0 * scale);
        self.set_color(ACCENT);
        self.ctx.DrawRectangle(
            &d2d_rect(rect),
            &self.brush,
            (1.2 * scale).max(1.0),
            &self.dashed_stroke,
        );
        let r = 2.5 * scale;
        for c in [
            rect.left_top(),
            rect.right_top(),
            rect.right_bottom(),
            rect.left_bottom(),
        ] {
            let el = D2D1_ELLIPSE {
                point: vec2_d2d(c.x, c.y),
                radiusX: r,
                radiusY: r,
            };
            self.set_color(Color32::WHITE);
            self.ctx.FillEllipse(&el, &self.brush);
            self.set_color(ACCENT);
            self.ctx
                .DrawEllipse(&el, &self.brush, (1.2 * scale).max(1.0), None);
        }
    }

    unsafe fn paint_mask(&self, screen: Rect, hole: Rect) {
        let hole = hole.intersect(screen);
        let parts = [
            Rect::from_min_max(screen.min, pos2(screen.max.x, hole.min.y)),
            Rect::from_min_max(pos2(screen.min.x, hole.max.y), screen.max),
            Rect::from_min_max(pos2(screen.min.x, hole.min.y), pos2(hole.min.x, hole.max.y)),
            Rect::from_min_max(pos2(hole.max.x, hole.min.y), pos2(screen.max.x, hole.max.y)),
        ];
        for part in parts.into_iter().filter(|p| p.is_positive()) {
            self.fill_rect(part, MASK_COLOR);
        }
    }

    unsafe fn paint_handles(&self, rect: Rect, scale: f32) {
        let size = (HANDLE_SIZE * scale).round().max(5.0);
        let r = (1.0 * scale).max(1.0);
        let sw = (1.0 * scale).max(1.0);
        for handle in Handle::RESIZE {
            let sq = Rect::from_center_size(handle.anchor(rect), Vec2::splat(size));
            self.fill_rounded_rect(sq, r, Color32::WHITE);
            self.stroke_rounded_rect(sq, r, sw, ACCENT);
        }
    }

    unsafe fn paint_badge(&self, screen: Rect, hole: Rect, scale: f32, text: &str) {
        let font_size = 12.0 * scale;
        let text_size = self.measure_single_line(text, font_size);
        let pad_x = 6.0 * scale;
        let pad_y = 3.0 * scale;
        let size = vec2(text_size.x + pad_x * 2.0, text_size.y + pad_y * 2.0);
        let gap = 6.0 * scale;
        let mut min = pos2(hole.left(), hole.top() - size.y - gap);
        if min.y < screen.top() {
            min.y = hole.top() + gap;
            min.x += gap;
        }
        min.x = min
            .x
            .clamp(screen.left(), (screen.right() - size.x).max(screen.left()));
        let rect = Rect::from_min_size(min, size);
        self.fill_rounded_rect(rect, 4.0 * scale, BADGE_BG);
        self.draw_text_in_rect(text, rect, font_size, false, Color32::WHITE, true);
    }

    unsafe fn paint_floating_tip(&self, anchor_px: Rect, scale: f32, text: &str) {
        let font_size = 12.0 * scale;
        let text_size = self.measure_single_line(text, font_size);
        let size = vec2(text_size.x + 16.0 * scale, text_size.y + 8.0 * scale);
        let rect = Rect::from_center_size(
            pos2(anchor_px.center().x, anchor_px.top() - 18.0 * scale),
            size,
        );
        self.fill_rounded_rect(rect, size.y / 2.0, BADGE_BG);
        self.draw_text_in_rect(text, rect, font_size, false, Color32::WHITE, true);
    }

    unsafe fn paint_toolbar(
        &self,
        bars: &Bars,
        state: &BarState,
        hover: Option<&Hit>,
        scale: f32,
        screen_px: Rect,
    ) {
        let main_px = scale_rect(bars.main, scale);
        self.paint_bar_bg(main_px, scale);
        let (main_btns, main_seps) = toolbar::main_buttons(bars, state);
        for sep_x in main_seps {
            self.paint_bar_sep(sep_x * scale, main_px, scale);
        }
        for btn in main_btns {
            let r = scale_rect(btn.rect, scale);
            let is_hover = hover.is_some_and(|h| h.button_rect == btn.rect);
            let inner = r.shrink(2.0 * scale);
            if btn.selected {
                self.fill_rounded_rect(
                    inner,
                    5.0 * scale,
                    Color32::from_rgba_unmultiplied(ACCENT.r(), ACCENT.g(), ACCENT.b(), 42),
                );
            } else if btn.enabled && is_hover {
                self.fill_rounded_rect(inner, 5.0 * scale, HOVER);
            }
            let color = if !btn.enabled {
                ICON_DISABLED
            } else if btn.selected {
                ACCENT
            } else {
                ICON
            };
            self.paint_icon(
                Rect::from_center_size(r.center(), Vec2::splat(17.0 * scale)),
                btn.icon,
                color,
            );
        }

        if let Some(props_rect) = bars.props {
            let props_px = scale_rect(props_rect, scale);
            self.paint_bar_bg(props_px, scale);
            let (prop_btns, prop_seps) = toolbar::prop_buttons(bars, state);
            for sep_x in prop_seps {
                self.paint_bar_sep(sep_x * scale, props_px, scale);
            }
            for btn in prop_btns {
                let r = scale_rect(btn.rect, scale);
                let is_hover = hover.is_some_and(|h| h.button_rect == btn.rect);
                match btn.visual {
                    PropVisual::Icon(icon) => {
                        let inner = r.shrink(2.0 * scale);
                        if btn.selected {
                            self.fill_rounded_rect(
                                inner,
                                5.0 * scale,
                                Color32::from_rgba_unmultiplied(
                                    ACCENT.r(),
                                    ACCENT.g(),
                                    ACCENT.b(),
                                    42,
                                ),
                            );
                        } else if is_hover {
                            self.fill_rounded_rect(inner, 5.0 * scale, HOVER);
                        }
                        let color = if btn.selected { ACCENT } else { ICON };
                        self.paint_icon(
                            Rect::from_center_size(r.center(), Vec2::splat(17.0 * scale)),
                            icon,
                            color,
                        );
                    }
                    PropVisual::SizeDot(radius) => {
                        let inner = r.shrink(2.0 * scale);
                        if btn.selected {
                            self.fill_rounded_rect(
                                inner,
                                5.0 * scale,
                                Color32::from_rgba_unmultiplied(
                                    ACCENT.r(),
                                    ACCENT.g(),
                                    ACCENT.b(),
                                    42,
                                ),
                            );
                        } else if is_hover {
                            self.fill_rounded_rect(inner, 5.0 * scale, HOVER);
                        }
                        let color = if btn.selected { ACCENT } else { ICON };
                        self.set_color(color);
                        let el = D2D1_ELLIPSE {
                            point: vec2_d2d(r.center().x, r.center().y),
                            radiusX: radius * scale,
                            radiusY: radius * scale,
                        };
                        self.ctx.FillEllipse(&el, &self.brush);
                    }
                    PropVisual::ColorSwatch(color) => {
                        let swatch = r.shrink((if btn.selected { 4.0 } else { 3.0 }) * scale);
                        let sr = 3.0 * scale;
                        self.fill_rounded_rect(swatch, sr, color);
                        self.stroke_rounded_rect(
                            swatch,
                            sr,
                            (1.0 * scale).max(1.0),
                            Color32::from_rgba_unmultiplied(0, 0, 0, 40),
                        );
                        if btn.selected {
                            self.stroke_rounded_rect(
                                r,
                                4.0 * scale,
                                (1.5 * scale).max(1.0),
                                ACCENT,
                            );
                        } else if is_hover {
                            self.stroke_rounded_rect(
                                r,
                                4.0 * scale,
                                (1.0 * scale).max(1.0),
                                BAR_STROKE,
                            );
                        }
                    }
                }
            }
        }

        // 浅色工具栏悬停 Tooltip。
        if let Some(hit) = hover {
            if let Some(text) = &hit.hint {
                let font_size = 11.5 * scale;
                let text_size_px = self.measure_single_line(text, font_size);
                let tip_size_pt = vec2(
                    text_size_px.x / scale + 14.0,
                    text_size_px.y / scale + 7.0,
                );
                let screen_pt = Rect::from_min_size(
                    Pos2::ZERO,
                    vec2(screen_px.width() / scale, screen_px.height() / scale),
                );
                let tip_pt = toolbar::tooltip_rect(
                    hit.button_rect,
                    hit.bar_rect,
                    screen_pt,
                    tip_size_pt,
                    hit.prefer_below,
                );
                let tip_px = scale_rect(tip_pt, scale);
                let r = TIP_RADIUS * scale;
                // 柔和阴影。
                self.fill_rounded_rect(
                    tip_px.translate(vec2(0.0, 2.0 * scale)).expand(1.0 * scale),
                    r,
                    Color32::from_rgba_unmultiplied(0, 0, 0, 28),
                );
                self.fill_rounded_rect(tip_px, r, TIP_FILL);
                self.stroke_rounded_rect(
                    tip_px,
                    r,
                    (1.0 * scale).max(1.0),
                    TIP_STROKE,
                );
                self.draw_text_in_rect(text, tip_px, font_size, false, TIP_TEXT, true);
            }
        }
    }

    unsafe fn paint_bar_bg(&self, rect: Rect, scale: f32) {
        let r = RADIUS * scale;
        // 轻量投影。
        self.fill_rounded_rect(
            rect.translate(vec2(0.0, 2.0 * scale)).expand(1.5 * scale),
            r,
            Color32::from_rgba_unmultiplied(0, 0, 0, 42),
        );
        self.fill_rounded_rect(rect, r, BAR_FILL);
        self.stroke_rounded_rect(rect, r, (1.0 * scale).max(1.0), BAR_STROKE);
    }

    unsafe fn paint_bar_sep(&self, x: f32, bar: Rect, scale: f32) {
        self.set_color(BAR_STROKE);
        self.ctx.DrawLine(
            vec2_d2d(x, bar.top() + 9.0 * scale),
            vec2_d2d(x, bar.bottom() - 9.0 * scale),
            &self.brush,
            (1.0 * scale).max(1.0),
            None,
        );
    }

    unsafe fn paint_icon(&self, rect: Rect, icon: Icon, color: Color32) {
        let side = rect.width().min(rect.height());
        let square = Rect::from_center_size(rect.center(), Vec2::splat(side));
        let k = side / 16.0;
        let pt = |p: [f32; 2]| pos2(square.min.x + p[0] * k, square.min.y + p[1] * k);
        let tint = |alpha: f32| {
            if alpha >= 0.999 {
                color
            } else {
                Color32::from_rgba_unmultiplied(
                    color.r(),
                    color.g(),
                    color.b(),
                    (f32::from(color.a()) * alpha).round() as u8,
                )
            }
        };
        let stroke_w = |w: f32| (w * k).max(if w < 1.35 { 0.8 } else { 1.0 });

        for prim in icons::primitives(icon) {
            match prim {
                Primitive::Line {
                    points,
                    stroke,
                    alpha,
                } => {
                    let pts: Vec<Pos2> = points.into_iter().map(pt).collect();
                    self.stroke_polyline(
                        &pts,
                        tint(alpha),
                        stroke_w(stroke),
                        false,
                        Some(&self.round_stroke),
                    );
                }
                Primitive::ClosedLine {
                    points,
                    stroke,
                    alpha,
                } => {
                    let pts: Vec<Pos2> = points.into_iter().map(pt).collect();
                    self.stroke_polyline(
                        &pts,
                        tint(alpha),
                        stroke_w(stroke),
                        true,
                        Some(&self.round_stroke),
                    );
                }
                Primitive::FillPolygon { points, alpha } => {
                    let pts: Vec<Pos2> = points.into_iter().map(pt).collect();
                    self.fill_polygon(&pts, tint(alpha));
                }
                Primitive::RectStroke {
                    rect: [x0, y0, x1, y1],
                    radius,
                    stroke,
                    alpha,
                } => {
                    let r = Rect::from_min_max(pt([x0, y0]), pt([x1, y1]));
                    if radius > 0.0 {
                        self.stroke_rounded_rect(r, radius * k, stroke_w(stroke), tint(alpha));
                    } else {
                        self.stroke_rect(r, stroke_w(stroke), tint(alpha));
                    }
                }
                Primitive::RectFill {
                    rect: [x0, y0, x1, y1],
                    radius,
                    alpha,
                } => {
                    let r = Rect::from_min_max(pt([x0, y0]), pt([x1, y1]));
                    if radius > 0.0 {
                        self.fill_rounded_rect(r, radius * k, tint(alpha));
                    } else {
                        self.fill_rect(r, tint(alpha));
                    }
                }
                Primitive::CircleStroke {
                    center,
                    radius,
                    stroke,
                    alpha,
                } => {
                    let c = pt(center);
                    self.set_color(tint(alpha));
                    let el = D2D1_ELLIPSE {
                        point: vec2_d2d(c.x, c.y),
                        radiusX: radius * k,
                        radiusY: radius * k,
                    };
                    self.ctx
                        .DrawEllipse(&el, &self.brush, stroke_w(stroke), None);
                }
                Primitive::CircleFill {
                    center,
                    radius,
                    alpha,
                } => {
                    let c = pt(center);
                    self.set_color(tint(alpha));
                    let el = D2D1_ELLIPSE {
                        point: vec2_d2d(c.x, c.y),
                        radiusX: radius * k,
                        radiusY: radius * k,
                    };
                    self.ctx.FillEllipse(&el, &self.brush);
                }
                Primitive::EllipseStroke {
                    center,
                    radius: [rx, ry],
                    stroke,
                    alpha,
                } => {
                    let c = pt(center);
                    self.set_color(tint(alpha));
                    let el = D2D1_ELLIPSE {
                        point: vec2_d2d(c.x, c.y),
                        radiusX: rx * k,
                        radiusY: ry * k,
                    };
                    self.ctx
                        .DrawEllipse(&el, &self.brush, stroke_w(stroke), None);
                }
            }
        }
    }

    unsafe fn paint_brush_cursor(&self, cursor: &BrushCursorView, scale: f32) {
        let radius = cursor.radius_px.max(1.0 * scale);
        let el = D2D1_ELLIPSE {
            point: vec2_d2d(cursor.center_px.x, cursor.center_px.y),
            radiusX: radius,
            radiusY: radius,
        };
        if let Some(color) = cursor.tint {
            let [r, g, b, _] = color.to_srgba_unmultiplied();
            self.set_color(Color32::from_rgba_unmultiplied(r, g, b, 56));
            self.ctx.FillEllipse(&el, &self.brush);
        }
        // 外暗内白双环描边，保证深色/浅色画面上均清晰可见。
        let outer = D2D1_ELLIPSE {
            point: vec2_d2d(cursor.center_px.x, cursor.center_px.y),
            radiusX: radius + 0.6 * scale,
            radiusY: radius + 0.6 * scale,
        };
        self.set_color(Color32::from_black_alpha(145));
        self.ctx
            .DrawEllipse(&outer, &self.brush, (1.0 * scale).max(1.0), None);
        self.set_color(Color32::from_white_alpha(235));
        self.ctx
            .DrawEllipse(&el, &self.brush, (1.2 * scale).max(1.0), None);
        // 微小中心定位点。
        let dot_outer = D2D1_ELLIPSE {
            point: vec2_d2d(cursor.center_px.x, cursor.center_px.y),
            radiusX: 1.4 * scale,
            radiusY: 1.4 * scale,
        };
        let dot_inner = D2D1_ELLIPSE {
            point: vec2_d2d(cursor.center_px.x, cursor.center_px.y),
            radiusX: 0.9 * scale,
            radiusY: 0.9 * scale,
        };
        self.set_color(Color32::from_black_alpha(145));
        self.ctx.FillEllipse(&dot_outer, &self.brush);
        self.set_color(Color32::WHITE);
        self.ctx.FillEllipse(&dot_inner, &self.brush);
    }

    unsafe fn paint_magnifier(&self, mag: &MagnifierView, screen_px: Rect, scale: f32) {
        let center = pos2(mag.pointer_px.x.floor(), mag.pointer_px.y.floor());
        let half = (MAGNIFIER_PIXELS - 1.0) / 2.0;
        let source = Rect::from_min_size(center - Vec2::splat(half), Vec2::splat(MAGNIFIER_PIXELS));
        let cell = (MAGNIFIER_CELL * scale).round().max(6.0);
        let side = MAGNIFIER_PIXELS * cell;

        let font_size = 11.5 * scale;
        let pos_text = format!("({}, {})", center.x as i32, center.y as i32);
        let hint1 = "按 C 复制颜色值";
        let hint2 = "按 Shift 切换 RGB/HEX";

        let swatch_side = 12.0 * scale;
        let swatch_gap = 6.0 * scale;
        let line_h = 17.0 * scale;
        let pad = 8.0 * scale;

        let pos_w = self.measure_single_line(&pos_text, font_size).x;
        let color_w = mag.pixel_rgba.map_or(0.0, |_| {
            swatch_side + swatch_gap + self.measure_single_line(&mag.color_text, font_size).x
        });
        let hint_w = self
            .measure_single_line(hint1, font_size)
            .x
            .max(self.measure_single_line(hint2, font_size).x);
        let text_w = pos_w.max(color_w).max(hint_w);
        let lines = if mag.pixel_rgba.is_some() { 4.0 } else { 3.0 };
        let size = vec2(
            side.max(text_w + pad * 2.0),
            side + 6.0 * scale + lines * line_h + 4.0 * scale,
        );

        let offset = 20.0 * scale;
        let x = if mag.pointer_px.x + offset + size.x <= screen_px.right() {
            mag.pointer_px.x + offset
        } else {
            mag.pointer_px.x - offset - size.x
        };
        let y = if mag.pointer_px.y + offset + size.y <= screen_px.bottom() {
            mag.pointer_px.y + offset
        } else {
            mag.pointer_px.y - offset - size.y
        };
        let frame = Rect::from_min_size(pos2(x, y), size);
        let zoom = Rect::from_min_size(
            pos2(frame.center().x - side / 2.0, frame.top()),
            Vec2::splat(side),
        );

        self.fill_rounded_rect(frame.expand(1.0 * scale), 4.0 * scale, BADGE_BG);
        self.fill_rect(zoom, Color32::BLACK);

        if let Some(base) = &self.base_bitmap {
            let visible = source.intersect(screen_px);
            if visible.is_positive() {
                let dest = Rect::from_min_max(
                    zoom.min + (visible.min - source.min) * cell,
                    zoom.min + (visible.max - source.min) * cell,
                );
                let dst = d2d_rect(dest);
                let src = d2d_rect(visible);
                self.ctx.DrawBitmap(
                    base,
                    Some(&dst),
                    1.0,
                    D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                    Some(&src),
                    None,
                );
            }
        }
        // 十字线与中心像素框。
        let middle = Rect::from_min_size(zoom.min + Vec2::splat(half * cell), Vec2::splat(cell));
        let cross = Color32::from_rgba_unmultiplied(0x30, 0x7b, 0xf6, 90);
        self.fill_rect(
            Rect::from_min_max(pos2(zoom.left(), middle.top()), pos2(zoom.right(), middle.bottom())),
            cross,
        );
        self.fill_rect(
            Rect::from_min_max(pos2(middle.left(), zoom.top()), pos2(middle.right(), zoom.bottom())),
            cross,
        );
        self.stroke_rect(middle, (1.0 * scale).max(1.0), Color32::WHITE);
        self.stroke_rect(
            zoom,
            (1.0 * scale).max(1.0),
            Color32::from_rgba_unmultiplied(255, 255, 255, 60),
        );

        let text_color = Color32::from_gray(235);
        let hint_color = Color32::from_gray(170);
        let mut top = zoom.bottom() + 6.0 * scale;
        let row = |top: f32| Rect::from_min_size(pos2(frame.left(), top), vec2(frame.width(), line_h));
        self.draw_text_in_rect(&pos_text, row(top), font_size, false, text_color, true);
        top += line_h;
        if let Some(rgba) = mag.pixel_rgba {
            let left = frame.center().x - color_w / 2.0;
            let swatch = Rect::from_min_size(
                pos2(left, top + (line_h - swatch_side) / 2.0),
                Vec2::splat(swatch_side),
            );
            self.fill_rounded_rect(
                swatch,
                2.0 * scale,
                Color32::from_rgb(rgba[0], rgba[1], rgba[2]),
            );
            self.stroke_rounded_rect(
                swatch,
                2.0 * scale,
                (1.0 * scale).max(1.0),
                Color32::from_rgba_unmultiplied(255, 255, 255, 120),
            );
            let text_rect = Rect::from_min_size(
                pos2(swatch.right() + swatch_gap, top),
                vec2(frame.right() - swatch.right() - swatch_gap, line_h),
            );
            self.draw_text_in_rect(&mag.color_text, text_rect, font_size, false, text_color, false);
            top += line_h;
        }
        self.draw_text_in_rect(hint1, row(top), font_size, false, hint_color, true);
        top += line_h;
        self.draw_text_in_rect(hint2, row(top), font_size, false, hint_color, true);
    }

    fn create_bitmap_from_rgba(
        &self,
        image: &RgbaImage,
        premultiply: bool,
    ) -> Result<ID2D1Bitmap1> {
        let (w, h) = image.dimensions();
        let mut bgra = Vec::with_capacity((w as usize) * (h as usize) * 4);
        for px in image.as_raw().chunks_exact(4) {
            let (r, g, b, a) = (px[0], px[1], px[2], px[3]);
            if premultiply && a < 255 {
                let ai = u16::from(a);
                bgra.push(((u16::from(b) * ai + 127) / 255) as u8);
                bgra.push(((u16::from(g) * ai + 127) / 255) as u8);
                bgra.push(((u16::from(r) * ai + 127) / 255) as u8);
                bgra.push(a);
            } else {
                bgra.extend_from_slice(&[b, g, r, if premultiply { a } else { 255 }]);
            }
        }
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: Default::default(),
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        let bmp = unsafe {
            self.ctx.CreateBitmap(
                D2D_SIZE_U {
                    width: w,
                    height: h,
                },
                Some(bgra.as_ptr().cast()),
                w * 4,
                &props,
            )?
        };
        Ok(bmp)
    }

    fn create_text_format(
        &self,
        font_size_px: f32,
        bold: bool,
        wrap: bool,
        center: bool,
    ) -> Result<IDWriteTextFormat> {
        unsafe {
            let fmt = self.dwrite.CreateTextFormat(
                w!("Microsoft YaHei UI"),
                None,
                if bold {
                    DWRITE_FONT_WEIGHT_BOLD
                } else {
                    DWRITE_FONT_WEIGHT_NORMAL
                },
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                font_size_px.max(6.0),
                w!("zh-CN"),
            )?;
            fmt.SetWordWrapping(if wrap {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            })?;
            fmt.SetTextAlignment(if center {
                DWRITE_TEXT_ALIGNMENT_CENTER
            } else {
                DWRITE_TEXT_ALIGNMENT_LEADING
            })?;
            fmt.SetParagraphAlignment(if center {
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER
            } else {
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR
            })?;
            Ok(fmt)
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn create_text_layout(
        &self,
        text: &str,
        font_size_px: f32,
        bold: bool,
        max_w: f32,
        max_h: f32,
        wrap: bool,
        center: bool,
    ) -> Result<IDWriteTextLayout> {
        let fmt = self.create_text_format(font_size_px, bold, wrap, center)?;
        let utf16: Vec<u16> = text.encode_utf16().collect();
        let layout = unsafe { self.dwrite.CreateTextLayout(&utf16, &fmt, max_w, max_h)? };
        Ok(layout)
    }

    unsafe fn draw_text_in_rect(
        &self,
        text: &str,
        rect: Rect,
        font_size_px: f32,
        bold: bool,
        color: Color32,
        center: bool,
    ) {
        let Ok(layout) = self.create_text_layout(
            text,
            font_size_px,
            bold,
            rect.width().max(1.0),
            rect.height().max(1.0),
            false,
            center,
        ) else {
            return;
        };
        if !center {
            let _ = layout.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        }
        self.set_color(color);
        self.ctx.DrawTextLayout(
            vec2_d2d(rect.left(), rect.top()),
            &layout,
            &self.brush,
            D2D1_DRAW_TEXT_OPTIONS_NONE,
        );
    }

    unsafe fn set_color(&self, color: Color32) {
        self.brush.SetColor(&color_f(color));
    }

    unsafe fn fill_rect(&self, rect: Rect, color: Color32) {
        self.set_color(color);
        self.ctx.FillRectangle(&d2d_rect(rect), &self.brush);
    }

    unsafe fn stroke_rect(&self, rect: Rect, width: f32, color: Color32) {
        self.set_color(color);
        self.ctx
            .DrawRectangle(&d2d_rect(rect), &self.brush, width, None);
    }

    unsafe fn fill_rounded_rect(&self, rect: Rect, radius: f32, color: Color32) {
        self.set_color(color);
        let rr = D2D1_ROUNDED_RECT {
            rect: d2d_rect(rect),
            radiusX: radius,
            radiusY: radius,
        };
        self.ctx.FillRoundedRectangle(&rr, &self.brush);
    }

    unsafe fn stroke_rounded_rect(&self, rect: Rect, radius: f32, width: f32, color: Color32) {
        self.set_color(color);
        let rr = D2D1_ROUNDED_RECT {
            rect: d2d_rect(rect),
            radiusX: radius,
            radiusY: radius,
        };
        self.ctx.DrawRoundedRectangle(&rr, &self.brush, width, None);
    }

    unsafe fn stroke_polyline(
        &self,
        points: &[Pos2],
        color: Color32,
        width: f32,
        closed: bool,
        style: Option<&ID2D1StrokeStyle>,
    ) {
        if points.len() < 2 {
            return;
        }
        let Ok(geo) = self.d2d_factory.CreatePathGeometry() else {
            return;
        };
        let Ok(sink) = geo.Open() else {
            return;
        };
        sink.BeginFigure(
            vec2_d2d(points[0].x, points[0].y),
            D2D1_FIGURE_BEGIN_HOLLOW,
        );
        let rest: Vec<Vector2> = points[1..].iter().map(|p| vec2_d2d(p.x, p.y)).collect();
        sink.AddLines(&rest);
        sink.EndFigure(if closed {
            D2D1_FIGURE_END_CLOSED
        } else {
            D2D1_FIGURE_END_OPEN
        });
        if sink.Close().is_ok() {
            self.set_color(color);
            self.ctx.DrawGeometry(&geo, &self.brush, width, style);
        }
    }

    unsafe fn fill_polygon(&self, points: &[Pos2], color: Color32) {
        if points.len() < 3 {
            return;
        }
        let Ok(geo) = self.d2d_factory.CreatePathGeometry() else {
            return;
        };
        let Ok(sink) = geo.Open() else {
            return;
        };
        sink.BeginFigure(
            vec2_d2d(points[0].x, points[0].y),
            D2D1_FIGURE_BEGIN_FILLED,
        );
        let rest: Vec<Vector2> = points[1..].iter().map(|p| vec2_d2d(p.x, p.y)).collect();
        sink.AddLines(&rest);
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        if sink.Close().is_ok() {
            self.set_color(color);
            self.ctx.FillGeometry(&geo, &self.brush, None);
        }
    }
}

fn is_device_lost(hr: windows::core::HRESULT) -> bool {
    hr == D2DERR_RECREATE_TARGET
        || hr == DXGI_ERROR_DEVICE_REMOVED
        || hr == DXGI_ERROR_DEVICE_RESET
}

fn color_f(c: Color32) -> D2D1_COLOR_F {
    let [r, g, b, a] = c.to_srgba_unmultiplied();
    D2D1_COLOR_F {
        r: f32::from(r) / 255.0,
        g: f32::from(g) / 255.0,
        b: f32::from(b) / 255.0,
        a: f32::from(a) / 255.0,
    }
}

fn d2d_rect(r: Rect) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.min.x,
        top: r.min.y,
        right: r.max.x,
        bottom: r.max.y,
    }
}

fn vec2_d2d(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}

fn scale_rect(r: Rect, scale: f32) -> Rect {
    Rect::from_min_max(
        pos2(r.min.x * scale, r.min.y * scale),
        pos2(r.max.x * scale, r.max.y * scale),
    )
}

#[allow(dead_code)]
fn _unused_pcwstr_guard(_: PCWSTR, _: *const u16) {
    let _ = null::<u16>();
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;
    use std::ptr::null_mut;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_POPUP,
    };

    #[test]
    fn direct2d_offscreen_export_renders_exact_selection_and_marks() {
        let class = crate::platform::windows::wide("STATIC");
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP,
                class.as_ptr(),
                null(),
                WS_POPUP,
                0,
                0,
                128,
                96,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            )
        };
        assert!(!hwnd.is_null(), "创建测试窗口失败");

        let base = RgbaImage::from_pixel(128, 96, Rgba([20, 40, 60, 255]));
        let mut renderer = Renderer::new(hwnd, 128, 96, &base, None).expect("初始化 D2D/DComp 失败");
        let sel = Rect::from_min_size(pos2(20.0, 10.0), vec2(60.0, 40.0));
        let marks = vec![
            Mark::Shape {
                rect: Rect::from_min_size(pos2(30.0, 20.0), vec2(20.0, 15.0)),
                ellipse: false,
                color: Color32::from_rgb(245, 58, 58),
                width: 4.0,
            },
            Mark::Text {
                pos: pos2(22.0, 36.0),
                text: "测试AB".into(),
                color: Color32::WHITE,
                size: 12.0,
                wrap: 56.0,
                extent: vec2(40.0, 14.0),
            },
        ];

        let exported = renderer
            .export_annotated(sel, None, false, &marks)
            .expect("离屏标注导出失败");
        unsafe {
            DestroyWindow(hwnd);
        }

        assert_eq!(exported.dimensions(), (60, 40));
        // 未标注角落保持底图原色且完全不透明。
        assert_eq!(exported.get_pixel(59, 0).0, [20, 40, 60, 255]);
        // 选区内相对位置 (10, 10) 对应全局 (30, 20)，落在红色矩形边框上。
        let border = exported.get_pixel(10, 10).0;
        assert!(border[0] > 200 && border[1] < 80 && border[3] == 255, "border={border:?}");
        // 文字区域应渲染出亮色字形像素。
        let has_bright_text = (2..50).any(|x| {
            (26..39).any(|y| {
                let p = exported.get_pixel(x, y).0;
                p[0] > 180 && p[1] > 180 && p[2] > 180
            })
        });
        assert!(has_bright_text, "DirectWrite 文字未渲染到离屏导出图像中");
    }
}
