//! macOS 原生截屏遮罩的 CoreGraphics / AppKit 渲染器与离屏标注导出。
//!
//! 视图使用翻转坐标系（`isFlipped == true`，原点左上角、y 向下、单位为逻辑点），
//! 与 `snip::toolbar`、`snip::annotation` 的坐标系一致：
//! - 屏幕绘制时将像素坐标除以 `scale` 换算为逻辑点（Retina 屏 1:1 映射物理像素）；
//! - 离屏导出时创建与选区等大的 `CGBitmapContext` 并整体翻转 y 轴，复用完全相同的绘制函数，
//!   输出像素精确、无 GPU 回读污染的带标注 PNG。

use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr;

use anyhow::{anyhow, Result};
use devtools_ui::icons::{self, Icon, Primitive};
use egui::{pos2, vec2, Color32, Pos2, Rect, Vec2};
use image::RgbaImage;
use objc2::rc::Retained;
use objc2::{msg_send, AnyThread};
use objc2_app_kit::{NSColor, NSCursor, NSFont, NSGraphicsContext, NSImage, NSStringDrawingOptions};
use objc2_core_graphics::{CGContext, CGImage};
use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize, NSString};

use crate::snip::annotation::{arrow_head, Mark};
use crate::snip::toolbar::{
    self, BarState, Bars, Hit, PropVisual, ACCENT, BAR_FILL, BAR_STROKE, HOVER, ICON,
    ICON_DISABLED, RADIUS, TIP_FILL, TIP_RADIUS, TIP_STROKE, TIP_TEXT,
};
use crate::snip::Handle;

/// 选区外半透明暗幕色（与 `ui/snipper` 及 Windows 原生遮罩一致）。
pub(super) const MASK_COLOR: Color32 = Color32::from_rgba_premultiplied(43, 43, 43, 100);
/// 浮在截图上的深色徽章背景。
const BADGE_BG: Color32 = Color32::from_rgba_premultiplied(24, 24, 26, 230);
const HANDLE_SIZE: f32 = 7.0;
const MAGNIFIER_PIXELS: f32 = 15.0;
const MAGNIFIER_CELL: f32 = 8.0;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct CGPoint {
    pub x: f64,
    pub y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct CGSize {
    pub width: f64,
    pub height: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct CGRect {
    pub origin: CGPoint,
    pub size: CGSize,
}

impl CGRect {
    pub(super) fn from_rect(r: Rect) -> Self {
        Self {
            origin: CGPoint {
                x: f64::from(r.min.x),
                y: f64::from(r.min.y),
            },
            size: CGSize {
                width: f64::from(r.width().max(0.0)),
                height: f64::from(r.height().max(0.0)),
            },
        }
    }
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    static kCGColorSpaceSRGB: *const c_void;
    fn CGColorSpaceCreateWithName(name: *const c_void) -> *const c_void;
    fn CGColorSpaceRelease(space: *const c_void);

    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits_per_component: usize,
        bytes_per_row: usize,
        space: *const c_void,
        bitmap_info: u32,
    ) -> *const c_void;
    fn CGBitmapContextCreateImage(context: *const c_void) -> *const c_void;
    fn CGContextRelease(context: *const c_void);

    fn CGContextSaveGState(c: *const c_void);
    fn CGContextRestoreGState(c: *const c_void);
    fn CGContextTranslateCTM(c: *const c_void, tx: f64, ty: f64);
    fn CGContextScaleCTM(c: *const c_void, sx: f64, sy: f64);
    fn CGContextClip(c: *const c_void);
    fn CGContextClipToRect(c: *const c_void, rect: CGRect);
    fn CGContextClearRect(c: *const c_void, rect: CGRect);
    fn CGContextFillRect(c: *const c_void, rect: CGRect);
    fn CGContextStrokeRect(c: *const c_void, rect: CGRect);
    fn CGContextFillEllipseInRect(c: *const c_void, rect: CGRect);
    fn CGContextStrokeEllipseInRect(c: *const c_void, rect: CGRect);
    fn CGContextDrawImage(c: *const c_void, rect: CGRect, image: *const c_void);
    fn CGContextSetInterpolationQuality(c: *const c_void, quality: i32);
    fn CGContextSetShouldAntialias(c: *const c_void, should_antialias: bool);

    fn CGContextSetRGBFillColor(c: *const c_void, r: f64, g: f64, b: f64, a: f64);
    fn CGContextSetRGBStrokeColor(c: *const c_void, r: f64, g: f64, b: f64, a: f64);
    fn CGContextSetLineWidth(c: *const c_void, width: f64);
    fn CGContextSetLineCap(c: *const c_void, cap: i32);
    fn CGContextSetLineJoin(c: *const c_void, join: i32);
    fn CGContextSetLineDash(
        c: *const c_void,
        phase: f64,
        lengths: *const f64,
        count: usize,
    );

    fn CGContextBeginPath(c: *const c_void);
    fn CGContextAddRect(c: *const c_void, rect: CGRect);
    fn CGContextMoveToPoint(c: *const c_void, x: f64, y: f64);
    fn CGContextAddLineToPoint(c: *const c_void, x: f64, y: f64);
    fn CGContextAddArcToPoint(
        c: *const c_void,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        radius: f64,
    );
    fn CGContextClosePath(c: *const c_void);
    fn CGContextFillPath(c: *const c_void);
    fn CGContextEOFillPath(c: *const c_void);
    fn CGContextStrokePath(c: *const c_void);

    fn CGImageRetain(image: *const c_void) -> *const c_void;
    fn CGImageRelease(image: *const c_void);
}

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {
    static NSFontAttributeName: &'static NSString;
    static NSForegroundColorAttributeName: &'static NSString;
}

/// `kCGImageAlphaPremultipliedLast | kCGBitmapByteOrder32Big`。
const BITMAP_INFO_RGBA_PREMUL: u32 = 1;
/// `kCGInterpolationNone`。
const INTERP_NONE: i32 = 1;
/// `kCGInterpolationHigh`。
const INTERP_HIGH: i32 = 3;
/// `kCGLineCapButt` / `kCGLineCapRound`。
const LINE_CAP_BUTT: i32 = 0;
const LINE_CAP_ROUND: i32 = 1;
/// `kCGLineJoinRound`。
const LINE_JOIN_ROUND: i32 = 1;

/// 持有 +1 引用的 `CGImageRef`。
pub(super) struct OwnedCGImage {
    raw: *const c_void,
}

impl OwnedCGImage {
    pub(super) fn from_rgba(image: &RgbaImage, has_alpha: bool) -> Option<Self> {
        let w = image.width() as usize;
        let h = image.height() as usize;
        if w == 0 || h == 0 {
            return None;
        }
        let mut buf: Vec<u8>;
        let data_ptr = if has_alpha {
            buf = image.as_raw().clone();
            for px in buf.chunks_exact_mut(4) {
                let a = u16::from(px[3]);
                if a < 255 {
                    px[0] = ((u16::from(px[0]) * a + 127) / 255) as u8;
                    px[1] = ((u16::from(px[1]) * a + 127) / 255) as u8;
                    px[2] = ((u16::from(px[2]) * a + 127) / 255) as u8;
                }
            }
            buf.as_mut_ptr()
        } else {
            // CGBitmapContextCreate 不会修改传入像素（仅用于立刻生成不可变 CGImage）。
            image.as_ptr() as *mut u8
        };
        // SAFETY: 位图缓冲区在 `CGBitmapContextCreateImage` 返回前有效；创建的对象均按规则释放。
        let raw = unsafe {
            let space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
            let ctx = CGBitmapContextCreate(
                data_ptr.cast(),
                w,
                h,
                8,
                w * 4,
                space,
                BITMAP_INFO_RGBA_PREMUL,
            );
            let img = if ctx.is_null() {
                ptr::null()
            } else {
                let created = CGBitmapContextCreateImage(ctx);
                CGContextRelease(ctx);
                created
            };
            CGColorSpaceRelease(space);
            img
        };
        (!raw.is_null()).then_some(Self { raw })
    }

    pub(super) fn as_ptr(&self) -> *const c_void {
        self.raw
    }

    #[allow(dead_code)]
    pub(super) fn clone_ref(&self) -> Self {
        // SAFETY: `self.raw` 有效。
        Self {
            raw: unsafe { CGImageRetain(self.raw) },
        }
    }
}

impl Drop for OwnedCGImage {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: 我们持有 +1 引用。
            unsafe { CGImageRelease(self.raw) };
        }
    }
}

/// 渲染一帧所需的只读视图状态。
pub(super) struct FrameView<'a> {
    /// 逻辑点尺寸（显示器的宽高）。
    pub screen_pt: Vec2,
    pub scale: f32,
    pub editing: bool,
    pub edit_rect_px: Option<Rect>,
    pub edit_has_alpha: bool,
    pub selection_px: Option<Rect>,
    pub highlight_px: Option<Rect>,
    pub marks: &'a [Mark],
    pub draft: Option<&'a Mark>,
    pub selected_mark: Option<usize>,
    pub text_edit_rect_px: Option<Rect>,
    pub bars: Option<Bars>,
    pub bar_state: Option<BarState>,
    pub bar_hover: Option<&'a Hit>,
    pub tip: Option<&'a str>,
    pub magnifier: Option<MagnifierView>,
    pub scroll: Option<ScrollView<'a>>,
    pub base_image: &'a RgbaImage,
}

pub(super) struct MagnifierView {
    pub pointer_px: Pos2,
    pub pixel_rgba: Option<[u8; 4]>,
    pub color_text: String,
}

pub(super) struct ScrollView<'a> {
    pub hole_px: Rect,
    pub status_text: &'a str,
    pub preview_rect_px: Option<Rect>,
    pub preview_image: Option<(u64, &'a RgbaImage)>,
}

/// CoreGraphics 渲染资源缓存。
pub(super) struct Renderer {
    base_cg: Option<OwnedCGImage>,
    edit_cg: Option<OwnedCGImage>,
    blur_cg: HashMap<u64, OwnedCGImage>,
    scroll_preview_cg: Option<(u64, OwnedCGImage)>,
}

impl Renderer {
    pub(super) fn new(base_image: &RgbaImage, edit_image: Option<(&RgbaImage, bool)>) -> Self {
        Self {
            base_cg: OwnedCGImage::from_rgba(base_image, false),
            edit_cg: edit_image.and_then(|(img, has_alpha)| OwnedCGImage::from_rgba(img, has_alpha)),
            blur_cg: HashMap::new(),
            scroll_preview_cg: None,
        }
    }

    pub(super) fn render_into(&mut self, cg: *const c_void, view: &FrameView<'_>) {
        if cg.is_null() {
            return;
        }
        let scale = view.scale.max(0.25);
        let screen_rect = Rect::from_min_size(Pos2::ZERO, view.screen_pt);
        let to_pt = |r: Rect| {
            Rect::from_min_max(
                pos2(r.min.x / scale, r.min.y / scale),
                pos2(r.max.x / scale, r.max.y / scale),
            )
        };

        // 1. 滚动截图模式：透明孔 + 外围暗幕 + 边框 + 实时预览 + 状态 + 工具栏。
        if let Some(scroll) = &view.scroll {
            let hole_pt = to_pt(scroll.hole_px);
            unsafe {
                CGContextClearRect(cg, CGRect::from_rect(screen_rect));
            }
            fill_outside_eo(cg, screen_rect, hole_pt, MASK_COLOR);
            unsafe {
                CGContextClearRect(cg, CGRect::from_rect(hole_pt));
            }
            stroke_rect(cg, hole_pt, ACCENT, 2.0);
            draw_scroll_badge(cg, hole_pt, screen_rect, scroll.status_text);
            if let (Some(card_px), Some((ver, img))) = (scroll.preview_rect_px, scroll.preview_image)
            {
                let card_pt = to_pt(card_px);
                self.draw_scroll_preview(cg, card_pt, ver, img);
            }
            if let (Some(bars), Some(state)) = (&view.bars, &view.bar_state) {
                draw_bars(cg, bars, state, view.bar_hover);
            }
            if let Some(hover) = view.bar_hover {
                if let Some(hint) = &hover.hint {
                    draw_tooltip(cg, hover, screen_rect, hint);
                }
            }
            return;
        }

        // 2. 普通 / 编辑贴图模式：底图。
        if let Some(base) = &self.base_cg {
            draw_cg_image(cg, CGRect::from_rect(screen_rect), base.as_ptr(), INTERP_HIGH);
        }

        // 编辑贴图时：用贴图原图覆盖固定选区（带透明时垫淡棋盘格）。
        if let (Some(edit_rect_px), Some(edit_cg)) = (view.edit_rect_px, &self.edit_cg) {
            let r_pt = to_pt(edit_rect_px);
            if view.edit_has_alpha {
                draw_checkerboard(cg, r_pt);
            }
            draw_cg_image(cg, CGRect::from_rect(r_pt), edit_cg.as_ptr(), INTERP_HIGH);
        }

        // 3. 暗幕（挖空当前选区；未选中时挖空鼠标磁吸高亮的窗口，与 Windows 原生及 egui 版一致）。
        if !view.editing {
            match view.selection_px.or(view.highlight_px) {
                Some(hole) => fill_outside_eo(cg, screen_rect, to_pt(hole), MASK_COLOR),
                None => fill_rect(cg, screen_rect, MASK_COLOR),
            }
        }

        // 4. 自动检测到的窗口高亮框（无选区时）。
        if view.selection_px.is_none() {
            if let Some(hl) = view.highlight_px {
                let r_pt = to_pt(hl);
                stroke_rect(cg, r_pt, ACCENT, 1.5);
                draw_size_badge(cg, r_pt, screen_rect, hl);
            }
        }

        // 5. 已提交与正在绘制的标注（裁剪在选区内）。
        if let Some(sel) = view.selection_px {
            let sel_pt = to_pt(sel);
            unsafe {
                CGContextSaveGState(cg);
                CGContextClipToRect(cg, CGRect::from_rect(sel_pt));
            }
            for mark in view.marks {
                self.draw_mark(cg, mark, scale);
            }
            if let Some(draft) = view.draft {
                self.draw_mark(cg, draft, scale);
            }
            if let Some(idx) = view.selected_mark {
                if let Some(mark) = view.marks.get(idx) {
                    draw_mark_selection(cg, to_pt(mark.bounds()));
                }
            }
            unsafe {
                CGContextRestoreGState(cg);
            }

            // 6. 选区边框、8 个控制点与尺寸徽章。
            stroke_rect(cg, sel_pt, ACCENT, 1.5);
            if !view.editing {
                draw_handles(cg, sel_pt);
            }
            draw_size_badge(cg, sel_pt, screen_rect, sel);
        }

        // 7. 正在输入文字时的虚线框。
        if let Some(text_px) = view.text_edit_rect_px {
            let r_pt = to_pt(text_px).expand(3.0);
            stroke_dashed_rect(cg, r_pt, Color32::from_gray(140), 1.0, &[4.0, 3.0]);
        }

        // 8. 工具栏与属性栏。
        if let (Some(bars), Some(state)) = (&view.bars, &view.bar_state) {
            draw_bars(cg, bars, state, view.bar_hover);
        }

        // 9. 悬停 Tooltip（仅在未显示放大镜时）。
        if view.magnifier.is_none() {
            if let Some(hover) = view.bar_hover {
                if let Some(hint) = &hover.hint {
                    draw_tooltip(cg, hover, screen_rect, hint);
                }
            }
        }

        // 10. 提示胶囊（例如自动打码结果）。
        if let Some(tip) = view.tip {
            draw_tip_pill(cg, screen_rect, view.selection_px.map(to_pt), tip);
        }

        // 11. 放大镜与取色器（无选区且光标在屏内）。
        if let Some(mag) = &view.magnifier {
            draw_magnifier(cg, view.base_image, scale, screen_rect, mag);
        }
    }

    fn ensure_blur_cg(&mut self, mark: &Mark) -> Option<*const c_void> {
        let Mark::Blur(blur) = mark else {
            return None;
        };
        if !self.blur_cg.contains_key(&blur.id) {
            if let Some(cg) = OwnedCGImage::from_rgba(&blur.image, true) {
                self.blur_cg.insert(blur.id, cg);
            }
        }
        self.blur_cg.get(&blur.id).map(OwnedCGImage::as_ptr)
    }

    fn draw_mark(&mut self, cg: *const c_void, mark: &Mark, scale: f32) {
        let inv = 1.0 / scale.max(0.25);
        let p = |pt: Pos2| pos2(pt.x * inv, pt.y * inv);
        let r = |rc: Rect| Rect::from_min_max(p(rc.min), p(rc.max));
        match mark {
            Mark::Shape {
                rect,
                ellipse,
                color,
                width,
            } => {
                let rect_pt = r(*rect);
                let w = (*width * inv).max(0.5);
                if *ellipse {
                    stroke_ellipse(cg, rect_pt, *color, w);
                } else {
                    stroke_rect(cg, rect_pt, *color, w);
                }
            }
            Mark::Arrow {
                from,
                to,
                color,
                width,
            } => {
                let (head, base) = arrow_head(*from, *to, *width);
                let w = (*width * inv).max(0.5);
                draw_line(cg, p(*from), p(base), *color, w, LINE_CAP_BUTT);
                fill_polygon(cg, &[p(head[0]), p(head[1]), p(head[2])], *color);
            }
            Mark::Stroke {
                points,
                color,
                width,
            } => {
                if points.is_empty() {
                    return;
                }
                let w = (*width * inv).max(0.5);
                if points.len() == 1 {
                    fill_circle(cg, p(points[0]), w / 2.0, *color);
                    return;
                }
                let cap = if color.is_opaque() {
                    LINE_CAP_ROUND
                } else {
                    LINE_CAP_BUTT
                };
                let pts: Vec<Pos2> = points.iter().copied().map(p).collect();
                draw_polyline(cg, &pts, *color, w, cap, false);
            }
            Mark::Mosaic(mosaic) => {
                // 向外扩半个物理像素，避免抗锯齿在格子之间留细缝。
                let overlap = 0.5 * inv;
                for (cell, color) in &mosaic.cells {
                    fill_rect(cg, r(*cell).expand(overlap), *color);
                }
            }
            Mark::Blur(blur) => {
                if let Some(img_ptr) = self.ensure_blur_cg(mark) {
                    draw_cg_image(cg, CGRect::from_rect(r(blur.rect)), img_ptr, INTERP_HIGH);
                }
            }
            Mark::Number {
                center,
                number,
                color,
                radius,
            } => {
                let c = p(*center);
                let rad = (*radius * inv).max(4.0);
                fill_circle(cg, c, rad, *color);
                stroke_circle(cg, c, rad, Color32::WHITE, 1.2);
                let text_color = if u32::from(color.r()) + u32::from(color.g()) + u32::from(color.b()) > 600 {
                    Color32::from_rgb(30, 30, 34)
                } else {
                    Color32::WHITE
                };
                let font_size = (rad * 1.15).max(10.0);
                draw_text_centered(
                    cg,
                    &number.to_string(),
                    c,
                    font_size,
                    true,
                    text_color,
                );
            }
            Mark::Text {
                pos,
                text,
                color,
                size,
                wrap,
                ..
            } => {
                let origin = p(*pos);
                let font_size = (*size * inv).max(4.0);
                let wrap_w = (*wrap * inv).max(font_size * 2.0);
                draw_text_wrapped(cg, text, origin, wrap_w, font_size, *color);
            }
        }
    }

    fn draw_scroll_preview(
        &mut self,
        cg: *const c_void,
        card_pt: Rect,
        version: u64,
        preview: &RgbaImage,
    ) {
        if self
            .scroll_preview_cg
            .as_ref()
            .is_none_or(|(v, _)| *v != version)
        {
            if let Some(img) = OwnedCGImage::from_rgba(preview, false) {
                self.scroll_preview_cg = Some((version, img));
            }
        }
        fill_rounded_rect(cg, card_pt, 6.0, BADGE_BG);
        stroke_rounded_rect(cg, card_pt, 6.0, Color32::from_white_alpha(60), 1.0);
        if let Some((_, img)) = &self.scroll_preview_cg {
            let inner = card_pt.shrink(3.0);
            draw_cg_image(cg, CGRect::from_rect(inner), img.as_ptr(), INTERP_HIGH);
        }
    }

    /// 离屏合成带标注的 PNG 位图（精确 1:1 物理像素，不经过任何屏幕缩放）。
    pub(super) fn export_annotated(
        &mut self,
        selection_px: Rect,
        edit_rect_px: Option<Rect>,
        edit_has_alpha: bool,
        marks: &[Mark],
    ) -> Result<RgbaImage> {
        let sel = Rect::from_min_max(selection_px.min.floor(), selection_px.max.ceil());
        let w = sel.width().round().max(1.0) as usize;
        let h = sel.height().round().max(1.0) as usize;
        let mut pixels = vec![0u8; w * h * 4];

        let cg = unsafe {
            let space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
            let ctx = CGBitmapContextCreate(
                pixels.as_mut_ptr().cast(),
                w,
                h,
                8,
                w * 4,
                space,
                BITMAP_INFO_RGBA_PREMUL,
            );
            CGColorSpaceRelease(space);
            ctx
        };
        if cg.is_null() {
            return Err(anyhow!("创建离屏位图上下文失败（{w}×{h}）"));
        }

        // 把离屏上下文翻成与视图相同的左上角原点、y 向下坐标系，并平移到选区左上角。
        unsafe {
            CGContextTranslateCTM(cg, 0.0, h as f64);
            CGContextScaleCTM(cg, 1.0, -1.0);
            CGContextTranslateCTM(cg, -f64::from(sel.min.x), -f64::from(sel.min.y));
        }

        // 将 NSGraphicsContext 切到离屏位图（flipped: true），让 NSString 文本绘制与屏幕完全一致。
        let prev_gc = NSGraphicsContext::currentContext();
        // SAFETY: `cg` 为当前有效的 CGBitmapContext。
        let offscreen_gc = unsafe {
            let cg_ref = &*(cg as *const CGContext);
            NSGraphicsContext::graphicsContextWithCGContext_flipped(cg_ref, true)
        };
        NSGraphicsContext::setCurrentContext(Some(&offscreen_gc));

        // 1. 绘制底图（编辑贴图时用贴图原图保留透明通道）。
        if let (Some(edit_rect), Some(edit_cg)) = (edit_rect_px, &self.edit_cg) {
            if !edit_has_alpha {
                if let Some(base) = &self.base_cg {
                    let full = Rect::from_min_max(
                        pos2(0.0, 0.0),
                        pos2(sel.max.x.max(edit_rect.max.x), sel.max.y.max(edit_rect.max.y)),
                    );
                    draw_cg_image(cg, CGRect::from_rect(full), base.as_ptr(), INTERP_NONE);
                }
            }
            draw_cg_image(cg, CGRect::from_rect(edit_rect), edit_cg.as_ptr(), INTERP_NONE);
        } else if let Some(base) = &self.base_cg {
            let full_w = sel.max.x.max(1.0);
            let full_h = sel.max.y.max(1.0);
            // 仅裁剪绘制选区对应区域，避免整屏拷贝。
            unsafe {
                CGContextSaveGState(cg);
                CGContextClipToRect(cg, CGRect::from_rect(sel));
            }
            let _ = (full_w, full_h);
            // 注意：通过 CGImageGetWidth/Height 取真实底图尺寸以保证 1:1 像素对齐。
            let (bw, bh) = cg_image_size(base.as_ptr());
            draw_cg_image(
                cg,
                CGRect::from_rect(Rect::from_min_size(Pos2::ZERO, vec2(bw as f32, bh as f32))),
                base.as_ptr(),
                INTERP_NONE,
            );
            unsafe {
                CGContextRestoreGState(cg);
            }
        }

        // 2. 以 `scale = 1.0` 绘制全部像素坐标标注。
        for mark in marks {
            self.draw_mark(cg, mark, 1.0);
        }

        NSGraphicsContext::setCurrentContext(prev_gc.as_deref());
        unsafe {
            CGContextRelease(cg);
        }

        // 将预乘 RGBA 还原为直通 RGBA（不透明底图跳过除法）。
        if edit_has_alpha {
            for px in pixels.chunks_exact_mut(4) {
                let a = u16::from(px[3]);
                if a > 0 && a < 255 {
                    px[0] = ((u16::from(px[0]) * 255 + a / 2) / a).min(255) as u8;
                    px[1] = ((u16::from(px[1]) * 255 + a / 2) / a).min(255) as u8;
                    px[2] = ((u16::from(px[2]) * 255 + a / 2) / a).min(255) as u8;
                }
            }
        } else {
            for px in pixels.chunks_exact_mut(4) {
                px[3] = 255;
            }
        }

        RgbaImage::from_raw(w as u32, h as u32, pixels)
            .ok_or_else(|| anyhow!("离屏图像尺寸不匹配（{w}×{h}）"))
    }
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGImageGetWidth(image: *const c_void) -> usize;
    fn CGImageGetHeight(image: *const c_void) -> usize;
}

fn cg_image_size(img: *const c_void) -> (usize, usize) {
    unsafe { (CGImageGetWidth(img), CGImageGetHeight(img)) }
}

/// 测量换行后文本尺寸（供 `Mark::Text.extent` 使用，单位与 `size` 一致）。
pub(super) fn measure_text_wrapped(text: &str, font_size: f32, max_width: f32) -> Vec2 {
    if text.is_empty() {
        return vec2(0.0, font_size * 1.25);
    }
    let ns_text = NSString::from_str(text);
    let attrs = text_attrs(font_size.max(4.0), false, Color32::WHITE);
    let bounds: NSRect = unsafe {
        msg_send![
            &*ns_text,
            boundingRectWithSize: NSSize::new(f64::from(max_width.max(font_size * 2.0)), 10000.0),
            options: NSStringDrawingOptions::UsesLineFragmentOrigin.0,
            attributes: &*attrs,
            context: ptr::null::<c_void>()
        ]
    };
    vec2(bounds.size.width.ceil() as f32, bounds.size.height.ceil() as f32)
}

fn measure_text_line(text: &str, font_size: f32, bold: bool) -> Vec2 {
    let ns_text = NSString::from_str(text);
    let attrs = text_attrs(font_size, bold, Color32::WHITE);
    let size: NSSize = unsafe { msg_send![&*ns_text, sizeWithAttributes: &*attrs] };
    vec2(size.width.ceil() as f32, size.height.ceil() as f32)
}

fn text_attrs(font_size: f32, bold: bool, color: Color32) -> Retained<NSDictionary<NSString, objc2::runtime::AnyObject>> {
    let font = if bold {
        NSFont::boldSystemFontOfSize(f64::from(font_size))
    } else {
        NSFont::systemFontOfSize(f64::from(font_size))
    };
    let (r, g, b, a) = rgba_f64(color);
    let ns_color = NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, a);
    // 显式绑定以保证引用在 `NSDictionary::from_slices` 调用期间有效。
    let font_obj = unsafe { Retained::cast_unchecked::<objc2::runtime::AnyObject>(font) };
    let color_obj = unsafe { Retained::cast_unchecked::<objc2::runtime::AnyObject>(ns_color) };
    unsafe {
        let keys: [&NSString; 2] = [NSFontAttributeName, NSForegroundColorAttributeName];
        let vals: [&objc2::runtime::AnyObject; 2] = [&*font_obj, &*color_obj];
        NSDictionary::from_slices(&keys, &vals)
    }
}

fn draw_text_wrapped(
    _cg: *const c_void,
    text: &str,
    origin: Pos2,
    wrap_w: f32,
    font_size: f32,
    color: Color32,
) {
    let ns_text = NSString::from_str(text);
    let attrs = text_attrs(font_size, false, color);
    let rect = NSRect::new(
        NSPoint::new(f64::from(origin.x), f64::from(origin.y)),
        NSSize::new(f64::from(wrap_w), 10000.0),
    );
    unsafe {
        let _: () = msg_send![
            &*ns_text,
            drawWithRect: rect,
            options: NSStringDrawingOptions::UsesLineFragmentOrigin.0,
            attributes: &*attrs,
            context: ptr::null::<c_void>()
        ];
    }
}

fn draw_text_centered(
    _cg: *const c_void,
    text: &str,
    center: Pos2,
    font_size: f32,
    bold: bool,
    color: Color32,
) {
    let sz = measure_text_line(text, font_size, bold);
    let ns_text = NSString::from_str(text);
    let attrs = text_attrs(font_size, bold, color);
    let pt = NSPoint::new(
        f64::from(center.x - sz.x / 2.0),
        f64::from(center.y - sz.y / 2.0),
    );
    unsafe {
        let _: () = msg_send![&*ns_text, drawAtPoint: pt, withAttributes: &*attrs];
    }
}

/// 将 `egui::Color32`（sRGB 预乘）转换成直通 `[0.0, 1.0]` RGBA。
fn rgba_f64(c: Color32) -> (f64, f64, f64, f64) {
    let [r, g, b, a] = c.to_srgba_unmultiplied();
    (
        f64::from(r) / 255.0,
        f64::from(g) / 255.0,
        f64::from(b) / 255.0,
        f64::from(a) / 255.0,
    )
}

fn set_fill(cg: *const c_void, c: Color32) {
    let (r, g, b, a) = rgba_f64(c);
    unsafe { CGContextSetRGBFillColor(cg, r, g, b, a) };
}

fn set_stroke(cg: *const c_void, c: Color32, width: f32) {
    let (r, g, b, a) = rgba_f64(c);
    unsafe {
        CGContextSetRGBStrokeColor(cg, r, g, b, a);
        CGContextSetLineWidth(cg, f64::from(width));
    }
}

fn draw_cg_image(cg: *const c_void, rect: CGRect, img: *const c_void, interp: i32) {
    unsafe {
        CGContextSaveGState(cg);
        CGContextSetInterpolationQuality(cg, interp);
        CGContextTranslateCTM(cg, rect.origin.x, rect.origin.y + rect.size.height);
        CGContextScaleCTM(cg, 1.0, -1.0);
        CGContextDrawImage(
            cg,
            CGRect {
                origin: CGPoint { x: 0.0, y: 0.0 },
                size: rect.size,
            },
            img,
        );
        CGContextRestoreGState(cg);
    }
}

fn fill_outside_eo(cg: *const c_void, outer: Rect, hole: Rect, color: Color32) {
    unsafe {
        set_fill(cg, color);
        CGContextBeginPath(cg);
        CGContextAddRect(cg, CGRect::from_rect(outer));
        CGContextAddRect(cg, CGRect::from_rect(hole));
        CGContextEOFillPath(cg);
    }
}

fn fill_rect(cg: *const c_void, rect: Rect, color: Color32) {
    unsafe {
        set_fill(cg, color);
        CGContextFillRect(cg, CGRect::from_rect(rect));
    }
}

fn stroke_rect(cg: *const c_void, rect: Rect, color: Color32, width: f32) {
    unsafe {
        set_stroke(cg, color, width);
        CGContextSetLineDash(cg, 0.0, ptr::null(), 0);
        CGContextStrokeRect(cg, CGRect::from_rect(rect));
    }
}

fn stroke_dashed_rect(cg: *const c_void, rect: Rect, color: Color32, width: f32, dash: &[f64]) {
    unsafe {
        set_stroke(cg, color, width);
        CGContextSetLineDash(cg, 0.0, dash.as_ptr(), dash.len());
        CGContextStrokeRect(cg, CGRect::from_rect(rect));
        CGContextSetLineDash(cg, 0.0, ptr::null(), 0);
    }
}

fn stroke_ellipse(cg: *const c_void, rect: Rect, color: Color32, width: f32) {
    unsafe {
        set_stroke(cg, color, width);
        CGContextStrokeEllipseInRect(cg, CGRect::from_rect(rect));
    }
}

fn fill_circle(cg: *const c_void, center: Pos2, radius: f32, color: Color32) {
    let rect = Rect::from_center_size(center, Vec2::splat(radius * 2.0));
    unsafe {
        set_fill(cg, color);
        CGContextFillEllipseInRect(cg, CGRect::from_rect(rect));
    }
}

fn stroke_circle(cg: *const c_void, center: Pos2, radius: f32, color: Color32, width: f32) {
    let rect = Rect::from_center_size(center, Vec2::splat(radius * 2.0));
    unsafe {
        set_stroke(cg, color, width);
        CGContextStrokeEllipseInRect(cg, CGRect::from_rect(rect));
    }
}

fn add_rounded_rect_path(cg: *const c_void, rect: Rect, radius: f32) {
    let r = f64::from(radius.min(rect.width() / 2.0).min(rect.height() / 2.0).max(0.0));
    let x0 = f64::from(rect.min.x);
    let y0 = f64::from(rect.min.y);
    let x1 = f64::from(rect.max.x);
    let y1 = f64::from(rect.max.y);
    unsafe {
        CGContextBeginPath(cg);
        if r <= 0.01 {
            CGContextAddRect(cg, CGRect::from_rect(rect));
            return;
        }
        CGContextMoveToPoint(cg, x0 + r, y0);
        CGContextAddArcToPoint(cg, x1, y0, x1, y0 + r, r);
        CGContextAddArcToPoint(cg, x1, y1, x1 - r, y1, r);
        CGContextAddArcToPoint(cg, x0, y1, x0, y1 - r, r);
        CGContextAddArcToPoint(cg, x0, y0, x0 + r, y0, r);
        CGContextClosePath(cg);
    }
}

fn fill_rounded_rect(cg: *const c_void, rect: Rect, radius: f32, color: Color32) {
    unsafe {
        set_fill(cg, color);
        add_rounded_rect_path(cg, rect, radius);
        CGContextFillPath(cg);
    }
}

fn stroke_rounded_rect(cg: *const c_void, rect: Rect, radius: f32, color: Color32, width: f32) {
    unsafe {
        set_stroke(cg, color, width);
        add_rounded_rect_path(cg, rect, radius);
        CGContextStrokePath(cg);
    }
}

fn draw_line(cg: *const c_void, a: Pos2, b: Pos2, color: Color32, width: f32, cap: i32) {
    unsafe {
        set_stroke(cg, color, width);
        CGContextSetLineCap(cg, cap);
        CGContextBeginPath(cg);
        CGContextMoveToPoint(cg, f64::from(a.x), f64::from(a.y));
        CGContextAddLineToPoint(cg, f64::from(b.x), f64::from(b.y));
        CGContextStrokePath(cg);
    }
}

fn draw_polyline(
    cg: *const c_void,
    points: &[Pos2],
    color: Color32,
    width: f32,
    cap: i32,
    closed: bool,
) {
    if points.len() < 2 {
        return;
    }
    unsafe {
        set_stroke(cg, color, width);
        CGContextSetLineCap(cg, cap);
        CGContextSetLineJoin(cg, LINE_JOIN_ROUND);
        CGContextBeginPath(cg);
        CGContextMoveToPoint(cg, f64::from(points[0].x), f64::from(points[0].y));
        for pt in &points[1..] {
            CGContextAddLineToPoint(cg, f64::from(pt.x), f64::from(pt.y));
        }
        if closed {
            CGContextClosePath(cg);
        }
        CGContextStrokePath(cg);
    }
}

fn fill_polygon(cg: *const c_void, points: &[Pos2], color: Color32) {
    if points.len() < 3 {
        return;
    }
    unsafe {
        set_fill(cg, color);
        CGContextBeginPath(cg);
        CGContextMoveToPoint(cg, f64::from(points[0].x), f64::from(points[0].y));
        for pt in &points[1..] {
            CGContextAddLineToPoint(cg, f64::from(pt.x), f64::from(pt.y));
        }
        CGContextClosePath(cg);
        CGContextFillPath(cg);
    }
}

fn draw_checkerboard(cg: *const c_void, rect: Rect) {
    const CELL: f32 = 8.0;
    let light = Color32::from_rgb(240, 240, 242);
    let dark = Color32::from_rgb(212, 212, 216);
    fill_rect(cg, rect, light);
    unsafe {
        CGContextSaveGState(cg);
        CGContextClipToRect(cg, CGRect::from_rect(rect));
    }
    let cols = (rect.width() / CELL).ceil() as i32;
    let rows = (rect.height() / CELL).ceil() as i32;
    set_fill(cg, dark);
    for r in 0..rows {
        for c in 0..cols {
            if (r + c) % 2 == 1 {
                let x = rect.min.x + c as f32 * CELL;
                let y = rect.min.y + r as f32 * CELL;
                unsafe {
                    CGContextFillRect(
                        cg,
                        CGRect::from_rect(Rect::from_min_size(pos2(x, y), Vec2::splat(CELL))),
                    );
                }
            }
        }
    }
    unsafe {
        CGContextRestoreGState(cg);
    }
}

fn draw_handles(cg: *const c_void, sel_pt: Rect) {
    for h in Handle::RESIZE {
        let anchor = h.anchor(sel_pt);
        let box_rect = Rect::from_center_size(anchor, Vec2::splat(HANDLE_SIZE));
        fill_rect(cg, box_rect, Color32::WHITE);
        stroke_rect(cg, box_rect, ACCENT, 1.5);
    }
}

fn draw_mark_selection(cg: *const c_void, rect: Rect) {
    let r = rect.expand(4.0);
    stroke_dashed_rect(cg, r, ACCENT, 1.2, &[4.0, 3.0]);
    for c in [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom()] {
        fill_circle(cg, c, 2.5, Color32::WHITE);
        stroke_circle(cg, c, 2.5, ACCENT, 1.2);
    }
}

fn draw_size_badge(cg: *const c_void, rect_pt: Rect, screen_pt: Rect, rect_px: Rect) {
    let w = rect_px.width().round().max(1.0) as u32;
    let h = rect_px.height().round().max(1.0) as u32;
    let label = format!("{w} × {h}");
    let text_sz = measure_text_line(&label, 12.0, false);
    let badge_sz = vec2(text_sz.x + 12.0, 22.0);
    let mut y = rect_pt.top() - badge_sz.y - 6.0;
    if y < screen_pt.top() + 4.0 {
        y = rect_pt.top() + 6.0;
    }
    let x = rect_pt
        .left()
        .clamp(screen_pt.left() + 4.0, (screen_pt.right() - badge_sz.x - 4.0).max(4.0));
    let badge = Rect::from_min_size(pos2(x, y), badge_sz);
    fill_rounded_rect(cg, badge, 4.0, BADGE_BG);
    draw_text_centered(cg, &label, badge.center(), 12.0, false, Color32::WHITE);
}

fn draw_scroll_badge(cg: *const c_void, hole_pt: Rect, screen_pt: Rect, text: &str) {
    let text_sz = measure_text_line(text, 12.0, false);
    let badge_sz = vec2(text_sz.x + 18.0, 24.0);
    let mut y = hole_pt.top() - badge_sz.y - 6.0;
    if y < screen_pt.top() + 4.0 {
        y = (hole_pt.bottom() + 6.0).min(screen_pt.bottom() - badge_sz.y - 4.0);
    }
    let x = hole_pt
        .left()
        .clamp(screen_pt.left() + 4.0, (screen_pt.right() - badge_sz.x - 4.0).max(4.0));
    let badge = Rect::from_min_size(pos2(x, y), badge_sz);
    fill_rounded_rect(cg, badge, 5.0, BADGE_BG);
    draw_text_centered(cg, text, badge.center(), 12.0, false, Color32::WHITE);
}

fn draw_tip_pill(cg: *const c_void, screen_pt: Rect, sel_pt: Option<Rect>, text: &str) {
    let text_sz = measure_text_line(text, 12.0, false);
    let pill_sz = vec2(text_sz.x + 20.0, 28.0);
    let cx = sel_pt.map_or(screen_pt.center().x, |r| r.center().x);
    let y = sel_pt
        .map_or(screen_pt.top() + 36.0, |r| r.top() + 14.0)
        .clamp(screen_pt.top() + 8.0, screen_pt.bottom() - pill_sz.y - 8.0);
    let x = (cx - pill_sz.x / 2.0)
        .clamp(screen_pt.left() + 8.0, (screen_pt.right() - pill_sz.x - 8.0).max(8.0));
    let pill = Rect::from_min_size(pos2(x, y), pill_sz);
    fill_rounded_rect(cg, pill, 6.0, BADGE_BG);
    draw_text_centered(cg, text, pill.center(), 12.0, false, Color32::WHITE);
}

fn draw_bars(cg: *const c_void, bars: &Bars, state: &BarState, hover: Option<&Hit>) {
    let hover_rect = hover.map(|h| h.button_rect);
    let draw_panel = |r: Rect| {
        fill_rounded_rect(cg, r, RADIUS, BAR_FILL);
        stroke_rounded_rect(cg, r, RADIUS, BAR_STROKE, 1.0);
    };

    draw_panel(bars.main);
    let (main_btns, main_seps) = toolbar::main_buttons(bars, state);
    for sx in main_seps {
        draw_line(
            cg,
            pos2(sx, bars.main.top() + 8.0),
            pos2(sx, bars.main.bottom() - 8.0),
            BAR_STROKE,
            1.0,
            LINE_CAP_BUTT,
        );
    }
    for btn in &main_btns {
        let hovered = btn.enabled && hover_rect == Some(btn.rect);
        if btn.selected {
            fill_rounded_rect(cg, btn.rect.shrink(1.0), 5.0, ACCENT.gamma_multiply(0.16));
        } else if hovered {
            fill_rounded_rect(cg, btn.rect.shrink(1.0), 5.0, HOVER);
        }
        let color = if !btn.enabled {
            ICON_DISABLED
        } else if btn.selected {
            ACCENT
        } else {
            ICON
        };
        let icon_rect = Rect::from_center_size(btn.rect.center(), Vec2::splat(16.0));
        draw_icon(cg, btn.icon, icon_rect, color);
    }

    if let Some(props_rect) = bars.props {
        draw_panel(props_rect);
        let (prop_btns, prop_seps) = toolbar::prop_buttons(bars, state);
        for sx in prop_seps {
            draw_line(
                cg,
                pos2(sx, props_rect.top() + 8.0),
                pos2(sx, props_rect.bottom() - 8.0),
                BAR_STROKE,
                1.0,
                LINE_CAP_BUTT,
            );
        }
        for btn in &prop_btns {
            let hovered = hover_rect == Some(btn.rect);
            match btn.visual {
                PropVisual::Icon(icon) => {
                    if btn.selected {
                        fill_rounded_rect(cg, btn.rect.shrink(1.0), 5.0, ACCENT.gamma_multiply(0.16));
                    } else if hovered {
                        fill_rounded_rect(cg, btn.rect.shrink(1.0), 5.0, HOVER);
                    }
                    let color = if btn.selected { ACCENT } else { ICON };
                    draw_icon(cg, icon, Rect::from_center_size(btn.rect.center(), Vec2::splat(16.0)), color);
                }
                PropVisual::SizeDot(radius) => {
                    if btn.selected {
                        fill_rounded_rect(cg, btn.rect.shrink(1.0), 5.0, ACCENT.gamma_multiply(0.16));
                    } else if hovered {
                        fill_rounded_rect(cg, btn.rect.shrink(1.0), 5.0, HOVER);
                    }
                    let color = if btn.selected { ACCENT } else { ICON };
                    fill_circle(cg, btn.rect.center(), radius, color);
                }
                PropVisual::ColorSwatch(color) => {
                    let r = btn.rect.shrink(2.0);
                    fill_rounded_rect(cg, r, 4.0, color);
                    stroke_rounded_rect(
                        cg,
                        r,
                        4.0,
                        Color32::from_black_alpha(45),
                        0.75,
                    );
                    if btn.selected {
                        stroke_rounded_rect(cg, btn.rect, 5.0, ACCENT, 1.8);
                    } else if hovered {
                        stroke_rounded_rect(cg, btn.rect, 5.0, Color32::from_gray(160), 1.0);
                    }
                }
            }
        }
    }
}

fn draw_tooltip(cg: *const c_void, hover: &Hit, screen_pt: Rect, text: &str) {
    let text_sz = measure_text_line(text, 11.5, false);
    let size = vec2(text_sz.x + 14.0, 22.0);
    let tip = toolbar::tooltip_rect(hover.button_rect, hover.bar_rect, screen_pt, size, hover.prefer_below);
    fill_rounded_rect(cg, tip, TIP_RADIUS, TIP_FILL);
    stroke_rounded_rect(cg, tip, TIP_RADIUS, TIP_STROKE, 1.0);
    draw_text_centered(cg, text, tip.center(), 11.5, false, TIP_TEXT);
}

fn draw_icon(cg: *const c_void, icon: Icon, rect: Rect, color: Color32) {
    let sx = rect.width() / 16.0;
    let sy = rect.height() / 16.0;
    let map = |p: [f32; 2]| pos2(rect.min.x + p[0] * sx, rect.min.y + p[1] * sy);
    let stroke_w = |w: f32| (w * sx.min(sy)).max(0.75);
    let tinted = |alpha: f32| color.gamma_multiply(alpha);

    for prim in icons::primitives(icon) {
        match prim {
            Primitive::Line {
                points,
                stroke,
                alpha,
            } => {
                let pts: Vec<Pos2> = points.into_iter().map(map).collect();
                draw_polyline(cg, &pts, tinted(alpha), stroke_w(stroke), LINE_CAP_ROUND, false);
            }
            Primitive::ClosedLine {
                points,
                stroke,
                alpha,
            } => {
                let pts: Vec<Pos2> = points.into_iter().map(map).collect();
                draw_polyline(cg, &pts, tinted(alpha), stroke_w(stroke), LINE_CAP_ROUND, true);
            }
            Primitive::FillPolygon { points, alpha } => {
                let pts: Vec<Pos2> = points.into_iter().map(map).collect();
                fill_polygon(cg, &pts, tinted(alpha));
            }
            Primitive::RectStroke {
                rect: [x0, y0, x1, y1],
                radius,
                stroke,
                alpha,
            } => {
                let r = Rect::from_min_max(map([x0, y0]), map([x1, y1]));
                stroke_rounded_rect(cg, r, radius * sx.min(sy), tinted(alpha), stroke_w(stroke));
            }
            Primitive::RectFill {
                rect: [x0, y0, x1, y1],
                radius,
                alpha,
            } => {
                let r = Rect::from_min_max(map([x0, y0]), map([x1, y1]));
                fill_rounded_rect(cg, r, radius * sx.min(sy), tinted(alpha));
            }
            Primitive::CircleStroke {
                center,
                radius,
                stroke,
                alpha,
            } => {
                stroke_circle(
                    cg,
                    map(center),
                    radius * sx.min(sy),
                    tinted(alpha),
                    stroke_w(stroke),
                );
            }
            Primitive::CircleFill {
                center,
                radius,
                alpha,
            } => {
                fill_circle(cg, map(center), radius * sx.min(sy), tinted(alpha));
            }
            Primitive::EllipseStroke {
                center,
                radius: [rx, ry],
                stroke,
                alpha,
            } => {
                let c = map(center);
                let r = Rect::from_center_size(c, vec2(rx * 2.0 * sx, ry * 2.0 * sy));
                stroke_ellipse(cg, r, tinted(alpha), stroke_w(stroke));
            }
        }
    }
}

fn draw_magnifier(
    cg: *const c_void,
    image: &RgbaImage,
    scale: f32,
    screen_pt: Rect,
    mag: &MagnifierView,
) {
    let scale = scale.max(0.25);
    let snap_px = |v: f32| (v * scale).round() / scale;

    let half = (MAGNIFIER_PIXELS / 2.0).floor() as i32;
    let cx = mag.pointer_px.x.floor() as i32;
    let cy = mag.pointer_px.y.floor() as i32;
    let (iw, ih) = (image.width() as i32, image.height() as i32);

    // 1. 先按实际文字宽度计算卡片尺寸（与 Windows 原生 / egui 版一致的四行居中排版）。
    let font_size = 11.5;
    let hint_size = 10.5;
    let swatch_side = 12.0;
    let swatch_gap = 6.0;
    let pad_x = 10.0;
    let line_h = 16.5;

    let pos_text = format!("({cx}, {cy})");
    let hint1 = "按 C 复制颜色值";
    let hint2 = "按 ⇧ 切换 RGB/HEX";
    let pos_sz = measure_text_line(&pos_text, font_size, false);
    let color_sz = measure_text_line(&mag.color_text, font_size, false);
    let hint1_sz = measure_text_line(hint1, hint_size, false);
    let hint2_sz = measure_text_line(hint2, hint_size, false);

    let color_row_w = if mag.pixel_rgba.is_some() {
        swatch_side + swatch_gap + color_sz.x
    } else {
        0.0
    };
    let text_w = pos_sz
        .x
        .max(color_row_w)
        .max(hint1_sz.x)
        .max(hint2_sz.x);
    let side = MAGNIFIER_PIXELS * MAGNIFIER_CELL;
    let card_w = snap_px(side.max(text_w + pad_x * 2.0));
    let info_rows = if mag.pixel_rgba.is_some() { 4.0 } else { 3.0 };
    let card_h = snap_px(side + 6.0 + info_rows * line_h + 6.0);

    let ptr_pt = pos2(mag.pointer_px.x / scale, mag.pointer_px.y / scale);
    let offset = 18.0;
    let mut x = ptr_pt.x + offset;
    let mut y = ptr_pt.y + offset;
    if x + card_w > screen_pt.right() - 4.0 {
        x = ptr_pt.x - card_w - offset;
    }
    if y + card_h > screen_pt.bottom() - 4.0 {
        y = ptr_pt.y - card_h - offset;
    }
    // 对齐物理像素，消除缩放与半像素导致的网格深浅不一/黑缝。
    let card = Rect::from_min_size(
        pos2(snap_px(x.max(4.0)), snap_px(y.max(4.0))),
        vec2(card_w, card_h),
    );
    let zoom_x = snap_px(card.center().x - side / 2.0);
    let grid_rect = Rect::from_min_size(pos2(zoom_x, card.min.y), Vec2::splat(side));

    // 2. 整张卡片统一做 6pt 圆角裁剪（放大区与信息区交界保持平直）。
    unsafe {
        CGContextSaveGState(cg);
        add_rounded_rect_path(cg, card, 6.0);
        CGContextClip(cg);
    }
    fill_rect(cg, card, BADGE_BG);

    // 3. 构造 15×15 局部小图并用最近邻一次画完，彻底杜绝单元格抗锯齿接缝。
    let grid_n = MAGNIFIER_PIXELS as u32;
    let mut patch = RgbaImage::from_pixel(grid_n, grid_n, image::Rgba([30, 30, 34, 255]));
    for gy in 0..grid_n as i32 {
        let py = cy + gy - half;
        if py < 0 || py >= ih {
            continue;
        }
        for gx in 0..grid_n as i32 {
            let px = cx + gx - half;
            if px >= 0 && px < iw {
                patch.put_pixel(gx as u32, gy as u32, *image.get_pixel(px as u32, py as u32));
            }
        }
    }
    // 卡片比放大区宽时左右留深底填充。
    fill_rect(
        cg,
        Rect::from_min_size(card.min, vec2(card_w, side)),
        Color32::from_rgb(24, 24, 26),
    );
    if let Some(patch_cg) = OwnedCGImage::from_rgba(&patch, false) {
        draw_cg_image(cg, CGRect::from_rect(grid_rect), patch_cg.as_ptr(), INTERP_NONE);
    }

    // 4. 关闭抗锯齿，绘制物理像素对齐且粗细/深浅完全一致的网格线。
    let px_step = 1.0 / scale;
    unsafe {
        CGContextSetShouldAntialias(cg, false);
        set_stroke(cg, Color32::from_black_alpha(32), px_step);
        CGContextBeginPath(cg);
        for i in 1..grid_n {
            let off = i as f32 * MAGNIFIER_CELL;
            let gx = f64::from(snap_px(grid_rect.min.x + off));
            let gy = f64::from(snap_px(grid_rect.min.y + off));
            CGContextMoveToPoint(cg, gx, f64::from(grid_rect.min.y));
            CGContextAddLineToPoint(cg, gx, f64::from(grid_rect.max.y));
            CGContextMoveToPoint(cg, f64::from(grid_rect.min.x), gy);
            CGContextAddLineToPoint(cg, f64::from(grid_rect.max.x), gy);
        }
        CGContextStrokePath(cg);
        CGContextSetShouldAntialias(cg, true);
    }

    // 5. 放大区与信息区之间的分隔线 + 中心像素高亮框。
    draw_line(
        cg,
        pos2(card.min.x, grid_rect.max.y),
        pos2(card.max.x, grid_rect.max.y),
        Color32::from_white_alpha(35),
        px_step,
        LINE_CAP_BUTT,
    );
    let mid_cell = Rect::from_min_size(
        pos2(
            snap_px(grid_rect.min.x + half as f32 * MAGNIFIER_CELL),
            snap_px(grid_rect.min.y + half as f32 * MAGNIFIER_CELL),
        ),
        Vec2::splat(MAGNIFIER_CELL),
    );
    unsafe {
        CGContextSetShouldAntialias(cg, false);
    }
    stroke_rect(cg, mid_cell.expand(px_step), Color32::from_black_alpha(150), px_step);
    stroke_rect(cg, mid_cell, Color32::WHITE, px_step.max(1.0));
    unsafe {
        CGContextSetShouldAntialias(cg, true);
    }

    // 6. 信息区四行居中排版（色块与色值作为整体居中，绝不重叠或越界）。
    let mut row_y = grid_rect.max.y + 6.0;
    let text_color = Color32::from_gray(238);
    let hint_color = Color32::from_gray(176);

    draw_text_centered(
        cg,
        &pos_text,
        pos2(card.center().x, row_y + line_h / 2.0),
        font_size,
        false,
        text_color,
    );
    row_y += line_h;

    if let Some([r, g, b, _]) = mag.pixel_rgba {
        let row_left = card.center().x - color_row_w / 2.0;
        let row_cy = row_y + line_h / 2.0;
        let swatch = Rect::from_min_size(
            pos2(snap_px(row_left), snap_px(row_cy - swatch_side / 2.0)),
            Vec2::splat(swatch_side),
        );
        fill_rounded_rect(cg, swatch, 2.0, Color32::from_rgb(r, g, b));
        stroke_rounded_rect(cg, swatch, 2.0, Color32::from_white_alpha(200), 0.75);
        draw_text_centered(
            cg,
            &mag.color_text,
            pos2(row_left + swatch_side + swatch_gap + color_sz.x / 2.0, row_cy),
            font_size,
            false,
            text_color,
        );
        row_y += line_h;
    }

    draw_text_centered(
        cg,
        hint1,
        pos2(card.center().x, row_y + line_h / 2.0),
        hint_size,
        false,
        hint_color,
    );
    row_y += line_h;
    draw_text_centered(
        cg,
        hint2,
        pos2(card.center().x, row_y + line_h / 2.0),
        hint_size,
        false,
        hint_color,
    );

    unsafe {
        CGContextRestoreGState(cg);
    }
    stroke_rounded_rect(cg, card, 6.0, Color32::from_white_alpha(60), 1.0);
}

/// 渲染画笔圆圈光标（记号笔 / 马赛克笔刷），返回带精确 `hotSpot` 的 `NSCursor`。
///
/// 采用双环描边（外层半透明暗环 + 内层亮白环）与微小中心点，确保在纯白或纯黑画面上都清晰可见；
/// `tint` 为记号笔半透明色，马赛克笔刷传 `None` 保持中心完全通透。
pub(super) fn build_brush_cursor(
    diameter_pt: f32,
    tint: Option<Color32>,
    scale: f32,
) -> Option<Retained<NSCursor>> {
    let scale = scale.max(1.0);
    let diameter_pt = diameter_pt.max(2.0);
    let pad_pt = 4.0_f32;
    let side_pt = (diameter_pt + pad_pt * 2.0).ceil();
    let side_px = (side_pt * scale).round().max(16.0) as usize;
    let (img, _) = render_brush_cursor_rgba(diameter_pt, tint, scale, side_pt, side_px)?;
    let cg_img = OwnedCGImage::from_rgba(&img, true)?;
    let ns_img = unsafe {
        let cg_ref = &*(cg_img.as_ptr() as *const CGImage);
        NSImage::initWithCGImage_size(
            NSImage::alloc(),
            cg_ref,
            NSSize::new(f64::from(side_pt), f64::from(side_pt)),
        )
    };
    let hotspot = NSPoint::new(f64::from(side_pt) / 2.0, f64::from(side_pt) / 2.0);
    Some(NSCursor::initWithImage_hotSpot(NSCursor::alloc(), &ns_img, hotspot))
}

fn render_brush_cursor_rgba(
    diameter_pt: f32,
    tint: Option<Color32>,
    _scale: f32,
    side_pt: f32,
    side_px: usize,
) -> Option<(RgbaImage, f32)> {
    let mut pixels = vec![0u8; side_px * side_px * 4];
    let cg = unsafe {
        let space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
        let ctx = CGBitmapContextCreate(
            pixels.as_mut_ptr().cast(),
            side_px,
            side_px,
            8,
            side_px * 4,
            space,
            BITMAP_INFO_RGBA_PREMUL,
        );
        CGColorSpaceRelease(space);
        ctx
    };
    if cg.is_null() {
        return None;
    }

    let k = side_px as f64 / f64::from(side_pt);
    let radius = diameter_pt / 2.0;
    let center = pos2(side_pt / 2.0, side_pt / 2.0);
    unsafe {
        CGContextScaleCTM(cg, k, k);
        CGContextSetShouldAntialias(cg, true);
    }

    if let Some(color) = tint {
        let [r, g, b, _] = color.to_srgba_unmultiplied();
        let fill = Color32::from_rgba_unmultiplied(r, g, b, 56);
        fill_circle(cg, center, radius, fill);
    }
    // 外层深色描边 + 内层白色描边，保证浅色/深色背景都有清晰对比度。
    stroke_circle(cg, center, radius + 0.6, Color32::from_black_alpha(145), 1.0);
    stroke_circle(cg, center, radius, Color32::from_white_alpha(235), 1.2);
    // 中心定位小圆点。
    fill_circle(cg, center, 1.4, Color32::from_black_alpha(145));
    fill_circle(cg, center, 0.9, Color32::WHITE);

    unsafe {
        CGContextRelease(cg);
    }

    // 预乘 RGBA 还原为直通 RGBA，避免 `OwnedCGImage::from_rgba(..., true)` 二次预乘。
    for px in pixels.chunks_exact_mut(4) {
        let a = u16::from(px[3]);
        if a > 0 && a < 255 {
            px[0] = ((u16::from(px[0]) * 255 + a / 2) / a).min(255) as u8;
            px[1] = ((u16::from(px[1]) * 255 + a / 2) / a).min(255) as u8;
            px[2] = ((u16::from(px[2]) * 255 + a / 2) / a).min(255) as u8;
        }
    }
    RgbaImage::from_raw(side_px as u32, side_px as u32, pixels).map(|img| (img, side_pt))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn export_annotated_composites_shape_and_preserves_size() {
        let base = RgbaImage::from_pixel(120, 80, Rgba([240, 240, 240, 255]));
        let mut renderer = Renderer::new(&base, None);
        let sel = Rect::from_min_max(pos2(10.0, 10.0), pos2(110.0, 70.0));
        let marks = vec![
            Mark::Shape {
                rect: Rect::from_min_max(pos2(20.0, 20.0), pos2(60.0, 50.0)),
                ellipse: false,
                color: Color32::from_rgb(245, 58, 58),
                width: 4.0,
            },
            Mark::Number {
                center: pos2(80.0, 40.0),
                number: 1,
                color: Color32::from_rgb(10, 132, 255),
                radius: 12.0,
            },
            Mark::Text {
                pos: pos2(24.0, 24.0),
                text: "测试".to_owned(),
                color: Color32::from_rgb(28, 28, 30),
                size: 16.0,
                wrap: 70.0,
                extent: vec2(40.0, 20.0),
            },
        ];
        let out = renderer.export_annotated(sel, None, false, &marks).unwrap();
        assert_eq!(out.width(), 100);
        assert_eq!(out.height(), 60);

        // 左上角 (0, 0) 未被标注覆盖，应保持底图浅灰。
        let bg = out.get_pixel(0, 0).0;
        assert_eq!(bg[3], 255);
        assert!((i32::from(bg[0]) - 240).abs() <= 2, "bg={bg:?}");

        // 矩形左边框 (10, 25)（相对选区原点 (10, 10)）应为红色。
        let edge = out.get_pixel(10, 25).0;
        assert!(edge[0] > 200 && edge[1] < 100, "edge={edge:?}");

        // 序号徽章中心附近 (70, 30) 应为蓝色或白色数字。
        let badge = out.get_pixel(70, 30).0;
        assert!(badge[2] > 180, "badge={badge:?}");
    }

    #[test]
    fn export_annotated_edit_pin_preserves_alpha() {
        let base = RgbaImage::from_pixel(64, 64, Rgba([255, 255, 255, 255]));
        let mut pin = RgbaImage::from_pixel(32, 32, Rgba([0, 0, 0, 0]));
        for y in 8..24 {
            for x in 8..24 {
                pin.put_pixel(x, y, Rgba([10, 132, 255, 255]));
            }
        }
        let mut renderer = Renderer::new(&base, Some((&pin, true)));
        let sel = Rect::from_min_size(pos2(16.0, 16.0), vec2(32.0, 32.0));
        let out = renderer
            .export_annotated(sel, Some(sel), true, &[])
            .unwrap();
        assert_eq!(out.get_pixel(0, 0).0[3], 0, "透明区域应保持 alpha=0");
        let solid = out.get_pixel(16, 16).0;
        assert_eq!(solid[3], 255);
        assert!(solid[2] > 220, "solid={solid:?}");
    }

    #[test]
    fn hover_highlight_clears_dim_mask_inside_window() {
        let base = RgbaImage::from_pixel(100, 80, Rgba([240, 240, 240, 255]));
        let mut renderer = Renderer::new(&base, None);
        let mut pixels = vec![0u8; 100 * 80 * 4];
        let cg = unsafe {
            let space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
            let ctx = CGBitmapContextCreate(
                pixels.as_mut_ptr().cast(),
                100,
                80,
                8,
                100 * 4,
                space,
                BITMAP_INFO_RGBA_PREMUL,
            );
            CGColorSpaceRelease(space);
            ctx
        };
        assert!(!cg.is_null());
        unsafe {
            CGContextTranslateCTM(cg, 0.0, 80.0);
            CGContextScaleCTM(cg, 1.0, -1.0);
        }
        let prev_gc = NSGraphicsContext::currentContext();
        let offscreen_gc = unsafe {
            let cg_ref = &*(cg as *const CGContext);
            NSGraphicsContext::graphicsContextWithCGContext_flipped(cg_ref, true)
        };
        NSGraphicsContext::setCurrentContext(Some(&offscreen_gc));

        let view = FrameView {
            screen_pt: vec2(100.0, 80.0),
            scale: 1.0,
            editing: false,
            edit_rect_px: None,
            edit_has_alpha: false,
            selection_px: None,
            highlight_px: Some(Rect::from_min_max(pos2(20.0, 20.0), pos2(80.0, 60.0))),
            marks: &[],
            draft: None,
            selected_mark: None,
            text_edit_rect_px: None,
            bars: None,
            bar_state: None,
            bar_hover: None,
            tip: None,
            magnifier: None,
            scroll: None,
            base_image: &base,
        };
        renderer.render_into(cg, &view);
        NSGraphicsContext::setCurrentContext(prev_gc.as_deref());
        unsafe { CGContextRelease(cg) };

        let out = RgbaImage::from_raw(100, 80, pixels).unwrap();
        let outside = out.get_pixel(5, 5).0;
        let inside = out.get_pixel(50, 40).0;
        assert!(inside[0] >= 238 && inside[1] >= 238 && inside[2] >= 238, "inside={inside:?}");
        assert!(outside[0] < 190, "outside={outside:?}");
    }

    #[test]
    fn magnifier_grid_is_uniform_and_rgb_text_stays_inside_card() {
        let scale = 2.0_f32;
        let (w_pt, h_pt) = (260_u32, 260_u32);
        let (w_px, h_px) = ((w_pt as f32 * scale) as usize, (h_pt as f32 * scale) as usize);
        let base = RgbaImage::from_pixel(w_px as u32, h_px as u32, Rgba([238, 250, 255, 255]));
        let mut renderer = Renderer::new(&base, None);
        let mut pixels = vec![0u8; w_px * h_px * 4];
        let cg = unsafe {
            let space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
            let ctx = CGBitmapContextCreate(
                pixels.as_mut_ptr().cast(),
                w_px,
                h_px,
                8,
                w_px * 4,
                space,
                BITMAP_INFO_RGBA_PREMUL,
            );
            CGColorSpaceRelease(space);
            ctx
        };
        assert!(!cg.is_null());
        unsafe {
            CGContextTranslateCTM(cg, 0.0, h_px as f64);
            CGContextScaleCTM(cg, f64::from(scale), -f64::from(scale));
        }
        let prev_gc = NSGraphicsContext::currentContext();
        let offscreen_gc = unsafe {
            let cg_ref = &*(cg as *const CGContext);
            NSGraphicsContext::graphicsContextWithCGContext_flipped(cg_ref, true)
        };
        NSGraphicsContext::setCurrentContext(Some(&offscreen_gc));

        let view = FrameView {
            screen_pt: vec2(w_pt as f32, h_pt as f32),
            scale,
            editing: false,
            edit_rect_px: None,
            edit_has_alpha: false,
            selection_px: None,
            highlight_px: None,
            marks: &[],
            draft: None,
            selected_mark: None,
            text_edit_rect_px: None,
            bars: None,
            bar_state: None,
            bar_hover: None,
            tip: None,
            magnifier: Some(MagnifierView {
                // 奇数物理像素：在 2x 屏上是半点坐标（最容易触发抗锯齿黑缝）。
                pointer_px: pos2(101.0, 57.0),
                pixel_rgba: Some([238, 250, 255, 255]),
                color_text: "rgb(238, 250, 255)".to_owned(),
            }),
            scroll: None,
            base_image: &base,
        };
        renderer.render_into(cg, &view);
        NSGraphicsContext::setCurrentContext(prev_gc.as_deref());
        unsafe { CGContextRelease(cg) };

        let out = RgbaImage::from_raw(w_px as u32, h_px as u32, pixels).unwrap();
        // 在放大区上部的一条水平扫描线里（避开中心十字框），收集放大区内部全部竖向网格线像素，
        // 确认 14 条网格线全部存在且亮度完全一致（无抗锯齿深浅接缝）。
        let scan_y = ((28.5 + 18.0 + 16.0) * scale) as u32;
        let x_start = ((50.5 + 18.0) * scale) as u32;
        let mut entered = false;
        let mut line_lumas = Vec::new();
        for x in x_start..(w_px as u32) {
            let p = out.get_pixel(x, scan_y).0;
            if p[0] >= 230 {
                entered = true;
            } else if entered && p[0] < 100 {
                // 到达放大区右边缘的深色卡片边框/衬底，结束扫描。
                break;
            } else if entered {
                line_lumas.push(p[0]);
            }
        }
        assert_eq!(
            line_lumas.len(),
            14,
            "应绘制 14 条竖向网格线，实际检测到 {} 条: {line_lumas:?}",
            line_lumas.len()
        );
        let min_l = *line_lumas.iter().min().unwrap();
        let max_l = *line_lumas.iter().max().unwrap();
        assert_eq!(
            min_l, max_l,
            "网格线深浅应完全一致，实际范围 {min_l}..={max_l}: {line_lumas:?}"
        );
    }

    #[test]
    fn brush_cursor_renders_ring_matching_diameter() {
        let diameter_pt = 26.0_f32;
        let scale = 2.0_f32;
        let side_pt = (diameter_pt + 6.0).ceil();
        let side_px = (side_pt * scale).round() as usize;
        let (img, _) = render_brush_cursor_rgba(
            diameter_pt,
            Some(Color32::from_rgba_unmultiplied(245, 58, 58, 110)),
            scale,
            side_pt,
            side_px,
        )
        .unwrap();
        let mid = side_px as u32 / 2;
        let radius_px = (diameter_pt / 2.0 * scale).round() as u32;
        // 环边（右侧 x = mid + radius_px）应不透明（白/深双环）。
        assert!(img.get_pixel(mid + radius_px, mid).0[3] > 180);
        // 圆内非中心点（记号笔）应有半透明淡着色。
        let inner_a = img.get_pixel(mid + radius_px / 2, mid).0[3];
        assert!(inner_a > 20 && inner_a < 100, "inner_a={inner_a}");
        // 圆外角落应完全透明。
        assert_eq!(img.get_pixel(0, 0).0[3], 0);
    }
}
