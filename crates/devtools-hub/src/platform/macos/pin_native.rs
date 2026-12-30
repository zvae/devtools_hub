//! macOS 原生贴图窗口：直接实例化 `NSPanel` 子类（`NSWindowStyleMask::NonactivatingPanel`）。
//!
//! 相比在 `egui` 延迟视口里运行时把 `WinitWindow` 换类成 `NSPanel`（见 `floating::configure_pin`），
//! 这里从创建起就是真正的 `NSPanel`，不再触碰 winit 的 KVO 观察者登记，也没有 `wgpu` 纹理上限限制。
//!
//! 复用 `platform::snip_host` 的坐标契约与右键菜单定义，以及 `snip::ocr` 的选字计算。

use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use egui::{pos2, vec2, Pos2, Rect};
use image::RgbaImage;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{define_class, msg_send, AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBackingStoreType, NSBezierPath, NSColor, NSCursor, NSEvent,
    NSEventModifierFlags, NSEventType, NSFloatingWindowLevel, NSFont, NSGraphicsContext,
    NSNormalWindowLevel, NSPanel, NSResponder, NSScreen, NSTrackingArea, NSTrackingAreaOptions,
    NSView, NSWindow, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_foundation::{
    NSDictionary, NSObject, NSPoint, NSRect, NSSize, NSString,
};

use crate::platform::snip_host::{self, PinAction, PinCreate, ScreenRect};
use crate::shared::{AppEvent, PinRequest, Shared};
use crate::snip::{self, ocr};
use crate::ui::native_menu::Entry;

const MIN_ZOOM: f32 = 0.05;
const MAX_ZOOM: f32 = 8.0;
const MIN_SIDE: f64 = 16.0;
const ZOOM_STEP: f32 = 1.1;
const OPACITY_STEP: f32 = 0.1;
const POINTS_PER_STEP: f32 = 40.0;
const TIP_DURATION: Duration = Duration::from_millis(1100);
const OCR_HOVER_DELAY: Duration = Duration::from_millis(250);

// 强调色 #307BF6。
const ACCENT_RGBA: (f64, f64, f64, f64) = (0x30 as f64 / 255.0, 0x7b as f64 / 255.0, 0xf6 as f64 / 255.0, 1.0);

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGColorSpaceCreateWithName(name: *const c_void) -> *const c_void;
    fn CGColorSpaceRelease(space: *const c_void);
    static kCGColorSpaceSRGB: *const c_void;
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
    fn CGImageRelease(image: *const c_void);
}

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {
    static NSFontAttributeName: &'static NSString;
    static NSForegroundColorAttributeName: &'static NSString;
}

/// `kCGImageAlphaPremultipliedLast | kCGBitmapByteOrder32Big` (RGBA8)。
const K_CG_IMAGE_ALPHA_LAST: u32 = 1;

/// 贴图后台文字识别状态。
enum PinOcr {
    Idle,
    Running {
        gen: u64,
        receiver: Receiver<anyhow::Result<Vec<ocr::Line>>>,
    },
    Ready(Vec<ocr::Line>),
    Failed,
}

/// 视图与宿主共享的状态（仅主线程访问）。
struct Inner {
    id: u64,
    shared: Arc<Shared>,
    image: Arc<RgbaImage>,
    has_alpha: bool,
    /// GPU 合成用的 `CGImage`（由 `image_view.layer.contents` 持有）。
    cg_image: Option<*const c_void>,
    /// 非翻转的底层视图，仅承载 `CALayer.contents`，缩放/拖动/悬停均走 GPU 合成，零 CPU 重绘。
    image_view: Option<Retained<NSView>>,
    base: [f64; 2],
    zoom: f32,
    opacity: f32,
    topmost: bool,
    shadow: bool,
    hovered: bool,
    hover_since: Option<Instant>,
    ocr: PinOcr,
    ocr_gen: u64,
    text_sel: Option<ocr::Selection>,
    text_dragging: bool,
    drag_grab: Option<NSPoint>,
    tip: Option<(String, Instant)>,
    closed: bool,
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(cg) = self.cg_image.take() {
            // SAFETY: 我们通过 `CGImageRetain` / `CGBitmapContextCreateImage` 持有 +1 引用。
            unsafe { CGImageRelease(cg) };
        }
    }
}

/// 一张原生 macOS `NSPanel` 贴图窗口。
pub struct NativePin {
    pub id: u64,
    panel: Retained<NativePinPanel>,
    view: Retained<NativePinView>,
    inner: Arc<RefCell<Inner>>,
    /// 避免重复警告；目前 OCR 线程走 `shared.shutdown` 或自然结束。
    _ocr_threads: Arc<Mutex<Vec<thread::JoinHandle<()>>>>,
}

define_class!(
    /// 原生不激活面板：从创建起就是 `NSPanel` 子类，无需运行时换类或调整 KVO 观察者。
    #[unsafe(super(NSPanel, NSWindow, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "DevToolsHubNativePinPanel"]
    struct NativePinPanel;

    impl NativePinPanel {
        /// 只在鼠标点中这张贴图时才成为键盘窗口，避免面板收起后误接键盘焦点。
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            current_event_targets_window(self)
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main_window(&self) -> bool {
            false
        }

        /// 允许拖动到菜单栏以上（长截图贴图）。
        #[unsafe(method(constrainFrameRect:toScreen:))]
        fn constrain_frame_rect(&self, frame: NSRect, _screen: Option<&NSScreen>) -> NSRect {
            frame
        }
    }
);

fn current_event_targets_window(window: &NSWindow) -> bool {
    let mtm = MainThreadMarker::from(window);
    objc2_app_kit::NSApplication::sharedApplication(mtm)
        .currentEvent()
        .is_some_and(|event| {
            let kind = event.r#type();
            let mouse_down = kind == NSEventType::LeftMouseDown
                || kind == NSEventType::RightMouseDown
                || kind == NSEventType::OtherMouseDown;
            mouse_down && event.windowNumber() == window.windowNumber()
        })
}

struct PinViewIvars {
    inner: Arc<RefCell<Inner>>,
    tracking: RefCell<Option<Retained<NSTrackingArea>>>,
}

define_class!(
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = PinViewIvars]
    #[name = "DevToolsHubNativePinView"]
    struct NativePinView;

    impl NativePinView {
        /// 左上角为原点、y 向下，与 `ScreenRect` 和 `snip::ocr` 一致。
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking_areas(&self) {
            if let Some(old) = self.ivars().tracking.borrow_mut().take() {
                self.removeTrackingArea(&old);
            }
            let opts = NSTrackingAreaOptions::MouseEnteredAndExited
                | NSTrackingAreaOptions::MouseMoved
                | NSTrackingAreaOptions::ActiveAlways
                | NSTrackingAreaOptions::InVisibleRect;
            // SAFETY: owner 为 self，区域随 InVisibleRect 自动同步。
            let area = unsafe {
                NSTrackingArea::initWithRect_options_owner_userInfo(
                    NSTrackingArea::alloc(),
                    self.bounds(),
                    opts,
                    Some(self),
                    None,
                )
            };
            self.addTrackingArea(&area);
            *self.ivars().tracking.borrow_mut() = Some(area);
            // SAFETY: 调用父类 updateTrackingAreas。
            unsafe {
                let _: () = msg_send![super(self), updateTrackingAreas];
            }
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            // 图片本身由下层 GPU CALayer（`image_view`）合成，这里只画极轻量的 OCR 选区与提示胶囊。
            let bounds = self.bounds();
            let mut inner = self.ivars().inner.borrow_mut();
            // OCR 文本选区高亮。
            if let (Some(sel), PinOcr::Ready(lines)) = (inner.text_sel, &inner.ocr) {
                if !sel.is_empty() && inner.image.width() > 0 {
                    let scale = bounds.size.width as f32 / inner.image.width() as f32;
                    let fill = NSColor::colorWithSRGBRed_green_blue_alpha(
                        ACCENT_RGBA.0,
                        ACCENT_RGBA.1,
                        ACCENT_RGBA.2,
                        0.32,
                    );
                    fill.setFill();
                    for (li, line) in lines.iter().enumerate() {
                        let Some(range) = sel.chars_of(li, line.chars.len()) else {
                            continue;
                        };
                        let x0 = line.chars[range.start].left();
                        let x1 = line.chars[range.end - 1].right();
                        let r = NSRect::new(
                            NSPoint::new((x0 * scale) as f64, (line.rect.top() * scale) as f64),
                            NSSize::new(
                                ((x1 - x0) * scale) as f64,
                                (line.rect.height() * scale) as f64,
                            ),
                        );
                        NSBezierPath::fillRect(r);
                    }
                }
            }
            // 底部短暂提示胶囊。
            if let Some((text, until)) = &inner.tip {
                if Instant::now() < *until {
                    draw_tip(bounds, text);
                } else {
                    inner.tip = None;
                }
            }
            let _ = NSGraphicsContext::currentContext();
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            let mut inner = self.ivars().inner.borrow_mut();
            inner.hovered = true;
            let need_ocr_wake = if matches!(inner.ocr, PinOcr::Idle) {
                inner.hover_since = Some(Instant::now());
                true
            } else {
                false
            };
            let shared = need_ocr_wake.then(|| inner.shared.clone());
            drop(inner);
            set_border(self, true);
            if let Some(shared) = shared {
                shared.request_repaint();
            }
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            let mut inner = self.ivars().inner.borrow_mut();
            inner.hovered = false;
            inner.hover_since = None;
            let is_key = self.window().is_some_and(|w| w.isKeyWindow());
            drop(inner);
            NSCursor::arrowCursor().set();
            set_border(self, is_key);
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            let pt = self.convertPoint_fromView(event.locationInWindow(), None);
            let inner = self.ivars().inner.borrow();
            let cmd = event
                .modifierFlags()
                .contains(NSEventModifierFlags::Command);
            let over_text = !cmd && caret_at(&inner, self.bounds(), pt).is_some();
            drop(inner);
            if over_text {
                NSCursor::IBeamCursor().set();
            } else {
                NSCursor::arrowCursor().set();
            }
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            if let Some(window) = self.window() {
                window.makeFirstResponder(Some(self));
            }
            let pt = self.convertPoint_fromView(event.locationInWindow(), None);
            let mut inner = self.ivars().inner.borrow_mut();
            let cmd = event
                .modifierFlags()
                .contains(NSEventModifierFlags::Command);
            if let Some(anchor) = (!cmd)
                .then(|| caret_at(&inner, self.bounds(), pt))
                .flatten()
            {
                inner.text_dragging = true;
                inner.text_sel = Some(ocr::Selection {
                    anchor,
                    head: anchor,
                });
                inner.drag_grab = None;
                self.setNeedsDisplay(true);
                return;
            }
            inner.text_sel = None;
            if event.clickCount() >= 2 {
                inner.closed = true;
                let shared = inner.shared.clone();
                drop(inner);
                if let Some(window) = self.window() {
                    window.orderOut(None);
                }
                shared.request_repaint();
                return;
            }
            inner.drag_grab = Some(pt);
            set_border(self, true);
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            let pt = self.convertPoint_fromView(event.locationInWindow(), None);
            let mut inner = self.ivars().inner.borrow_mut();
            if inner.text_dragging {
                if let Some(head) = caret_at(&inner, self.bounds(), pt) {
                    if let Some(sel) = &mut inner.text_sel {
                        sel.head = head;
                    }
                    self.setNeedsDisplay(true);
                }
                return;
            }
            if let Some(grab) = inner.drag_grab {
                drop(inner);
                if let Some(window) = self.window() {
                    let mouse = NSEvent::mouseLocation();
                    let height = window.frame().size.height;
                    window.setFrameOrigin(NSPoint::new(
                        mouse.x - grab.x,
                        mouse.y + grab.y - height,
                    ));
                }
            }
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _event: &NSEvent) {
            let mut inner = self.ivars().inner.borrow_mut();
            inner.drag_grab = None;
            if inner.text_dragging {
                inner.text_dragging = false;
                if inner.text_sel.is_some_and(ocr::Selection::is_empty) {
                    inner.text_sel = None;
                } else if inner.text_sel.is_some() {
                    show_tip_in(&mut inner, "按 ⌘C 复制选中文字");
                    let shared = inner.shared.clone();
                    drop(inner);
                    shared.request_repaint();
                }
                self.setNeedsDisplay(true);
            }
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, _event: &NSEvent) {
            let inner = self.ivars().inner.borrow();
            let id = inner.id;
            let shared = inner.shared.clone();
            drop(inner);
            shared.post(AppEvent::Pin(id, PinRequest::Menu));
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            let dy = event.scrollingDeltaY() as f32;
            if dy.abs() < 1e-4 {
                return;
            }
            let steps = if event.hasPreciseScrollingDeltas() {
                dy / POINTS_PER_STEP
            } else {
                dy
            };
            let cmd = event
                .modifierFlags()
                .contains(NSEventModifierFlags::Command);
            let anchor = self.convertPoint_fromView(event.locationInWindow(), None);
            let mut inner = self.ivars().inner.borrow_mut();
            if cmd {
                let was_tip_none = inner.tip.is_none();
                inner.opacity = (inner.opacity + steps * OPACITY_STEP).clamp(0.1, 1.0);
                let opacity = inner.opacity;
                show_tip_in(&mut inner, &format!("不透明度 {}%", (opacity * 100.0).round()));
                let shared = was_tip_none.then(|| inner.shared.clone());
                drop(inner);
                if let Some(window) = self.window() {
                    window.setAlphaValue(f64::from(opacity));
                }
                self.setNeedsDisplay(true);
                if let Some(shared) = shared {
                    shared.request_repaint();
                }
            } else {
                let was_tip_none = inner.tip.is_none();
                let factor = ZOOM_STEP.powf(steps);
                apply_zoom(&mut inner, self.window().as_deref(), factor, Some(anchor));
                let shared = was_tip_none.then(|| inner.shared.clone());
                drop(inner);
                // 图片由 GPU CALayer 直接缩放，这里只需重绘轻量的提示胶囊。
                self.setNeedsDisplay(true);
                if let Some(shared) = shared {
                    shared.request_repaint();
                }
            }
        }

        #[unsafe(method(magnifyWithEvent:))]
        fn magnify_with_event(&self, event: &NSEvent) {
            let factor = (1.0 + event.magnification() as f32).max(0.1);
            let anchor = self.convertPoint_fromView(event.locationInWindow(), None);
            let mut inner = self.ivars().inner.borrow_mut();
            let was_tip_none = inner.tip.is_none();
            apply_zoom(&mut inner, self.window().as_deref(), factor, Some(anchor));
            let shared = was_tip_none.then(|| inner.shared.clone());
            drop(inner);
            self.setNeedsDisplay(true);
            if let Some(shared) = shared {
                shared.request_repaint();
            }
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let flags = event.modifierFlags();
            let cmd = flags.contains(NSEventModifierFlags::Command);
            let shift = flags.contains(NSEventModifierFlags::Shift);
            let key_code = event.keyCode();
            let chars = event
                .charactersIgnoringModifiers()
                .map(|s| s.to_string().to_ascii_lowercase())
                .unwrap_or_default();

            let mut inner = self.ivars().inner.borrow_mut();
            let id = inner.id;
            let shared = inner.shared.clone();
            let window = self.window();

            // Esc (53)
            if key_code == 53 && !cmd {
                if inner.text_sel.is_some() {
                    inner.text_sel = None;
                    inner.text_dragging = false;
                    drop(inner);
                    self.setNeedsDisplay(true);
                    return;
                }
                close_inner(&mut inner, window.as_deref());
                shared.request_repaint();
                return;
            }
            // Space (49)
            if key_code == 49 && !cmd {
                drop(inner);
                shared.post(AppEvent::Pin(id, PinRequest::Edit));
                return;
            }
            if cmd {
                match chars.as_str() {
                    "w" => {
                        close_inner(&mut inner, window.as_deref());
                        shared.request_repaint();
                    }
                    "c" => {
                        if let Some(text) = selected_text(&inner) {
                            show_tip_in(&mut inner, "已复制文字");
                            drop(inner);
                            self.setNeedsDisplay(true);
                            shared.post(AppEvent::Pin(id, PinRequest::CopyText(text)));
                        } else {
                            drop(inner);
                            shared.post(AppEvent::Pin(id, PinRequest::Copy));
                        }
                    }
                    "s" => {
                        drop(inner);
                        shared.post(AppEvent::Pin(id, PinRequest::Save));
                    }
                    "e" => {
                        drop(inner);
                        shared.post(AppEvent::Pin(id, PinRequest::Ocr));
                    }
                    _ => {}
                }
                return;
            }
            match chars.as_str() {
                "r" => {
                    apply_rotate(&mut inner, window.as_deref(), !shift);
                    drop(inner);
                    self.setNeedsDisplay(true);
                }
                "0" => {
                    apply_set_zoom(&mut inner, window.as_deref(), 1.0, None);
                    drop(inner);
                    self.setNeedsDisplay(true);
                    shared.request_repaint();
                }
                "=" | "+" => {
                    apply_zoom(&mut inner, window.as_deref(), ZOOM_STEP, None);
                    drop(inner);
                    self.setNeedsDisplay(true);
                    shared.request_repaint();
                }
                "-" => {
                    apply_zoom(&mut inner, window.as_deref(), 1.0 / ZOOM_STEP, None);
                    drop(inner);
                    self.setNeedsDisplay(true);
                    shared.request_repaint();
                }
                _ => {}
            }
        }
    }
);

impl NativePin {
    /// 创建原生 `NSPanel` 贴图窗口（不抢焦点、不换类、不碰 KVO）。
    pub fn new(spec: PinCreate, shared: Arc<Shared>) -> Option<Self> {
        let mtm = MainThreadMarker::new()?;
        let has_alpha = snip::has_alpha(&spec.image);
        let title = format!("DevTools Hub 原生贴图 {}", spec.id);
        let cocoa_rect = to_cocoa(mtm, spec.frame);
        let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
        let panel: Retained<NativePinPanel> = unsafe {
            msg_send![
                NativePinPanel::alloc(mtm),
                initWithContentRect: cocoa_rect,
                styleMask: style,
                backing: NSBackingStoreType::Buffered,
                defer: false,
            ]
        };
        panel.setTitle(&NSString::from_str(&title));
        panel.setHidesOnDeactivate(false);
        panel.setLevel(NSFloatingWindowLevel);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        panel.setOpaque(!has_alpha);
        let bg = if has_alpha {
            NSColor::whiteColor()
        } else {
            NSColor::blackColor()
        };
        panel.setBackgroundColor(Some(&bg));
        panel.setHasShadow(true);
        panel.setAcceptsMouseMovedEvents(true);

        // 容器视图（非翻转）托管底层 GPU CALayer 图片视图与上层透明交互/提示视图。
        let view_frame = NSRect::new(NSPoint::new(0.0, 0.0), cocoa_rect.size);
        let container = NSView::initWithFrame(NSView::alloc(mtm), view_frame);
        let image_view = NSView::initWithFrame(NSView::alloc(mtm), view_frame);
        image_view.setWantsLayer(true);
        image_view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        let cg_image = rgba_to_cg_image(&spec.image);
        apply_image_to_layer(&image_view, cg_image, has_alpha);
        container.addSubview(&image_view);

        let inner = Arc::new(RefCell::new(Inner {
            id: spec.id,
            shared,
            image: Arc::new(spec.image),
            has_alpha,
            cg_image,
            image_view: Some(image_view),
            base: spec.base_size,
            zoom: spec.zoom,
            opacity: 1.0,
            topmost: true,
            shadow: true,
            hovered: false,
            hover_since: None,
            ocr: PinOcr::Idle,
            ocr_gen: 0,
            text_sel: None,
            text_dragging: false,
            drag_grab: None,
            tip: None,
            closed: false,
        }));

        let this = NativePinView::alloc(mtm).set_ivars(PinViewIvars {
            inner: inner.clone(),
            tracking: RefCell::new(None),
        });
        let view: Retained<NativePinView> = unsafe { msg_send![super(this), initWithFrame: view_frame] };
        view.setWantsLayer(true);
        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        container.addSubview(&view);
        panel.setContentView(Some(&container));
        panel.orderFrontRegardless();
        tracing::info!(
            "原生贴图 #{}：GPU CALayer NSPanel 已创建，frame={:?}",
            spec.id,
            spec.frame
        );
        Some(Self {
            id: spec.id,
            panel,
            view,
            inner,
            _ocr_threads: Arc::new(Mutex::new(Vec::new())),
        })
    }

    /// 每帧轻量轮询：处理 OCR 防抖与完成、提示胶囊过期。
    pub fn tick(&self, ctx: &egui::Context) {
        let mut inner = self.inner.borrow_mut();
        if inner.closed {
            return;
        }
        let mut needs_redraw = false;
        // 提示过期。
        if let Some((_, until)) = &inner.tip {
            let now = Instant::now();
            if now >= *until {
                inner.tip = None;
                needs_redraw = true;
            } else {
                ctx.request_repaint_after(*until - now);
            }
        }
        // OCR 防抖启动。
        if inner.hovered && !inner.text_dragging && inner.drag_grab.is_none() && matches!(inner.ocr, PinOcr::Idle) {
            if let Some(since) = inner.hover_since {
                let elapsed = since.elapsed();
                if elapsed >= OCR_HOVER_DELAY {
                    inner.hover_since = None;
                    let gen = inner.ocr_gen;
                    let image = inner.image.clone();
                    let shared = inner.shared.clone();
                    let (sender, receiver) = mpsc::channel();
                    let worker = thread::Builder::new()
                        .name("pin-ocr-native".into())
                        .spawn(move || {
                            let result = crate::platform::ocr::recognize(&image);
                            let _ = sender.send(result);
                            shared.request_repaint();
                        })
                        .ok();
                    if worker.is_some() {
                        inner.ocr = PinOcr::Running { gen, receiver };
                    } else {
                        inner.ocr = PinOcr::Failed;
                    }
                } else {
                    ctx.request_repaint_after(OCR_HOVER_DELAY - elapsed);
                }
            }
        }
        // 轮询后台 OCR 结果。
        let next = match &inner.ocr {
            PinOcr::Running { gen, receiver } => match receiver.try_recv() {
                Ok(result) if *gen == inner.ocr_gen => Some(match result {
                    Ok(lines) => PinOcr::Ready(lines),
                    Err(err) => {
                        tracing::debug!("原生贴图 OCR 失败：{err:#}");
                        PinOcr::Failed
                    }
                }),
                Ok(_) | Err(TryRecvError::Disconnected) => Some(PinOcr::Failed),
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(80));
                    None
                }
            },
            _ => None,
        };
        if let Some(state) = next {
            inner.ocr = state;
        }
        drop(inner);
        if needs_redraw {
            self.view.setNeedsDisplay(true);
        }
    }

    pub fn is_closed(&self) -> bool {
        self.inner.borrow().closed
    }

    pub fn image(&self) -> Arc<RgbaImage> {
        self.inner.borrow().image.clone()
    }

    pub fn screen_rect(&self) -> Option<ScreenRect> {
        let mtm = MainThreadMarker::new()?;
        let frame = self.panel.frame();
        Some(from_cocoa(mtm, frame))
    }

    pub fn replace_image(&self, image: RgbaImage, size: [f64; 2]) {
        let mut inner = self.inner.borrow_mut();
        let has_alpha = snip::has_alpha(&image);
        inner.has_alpha = has_alpha;
        inner.image = Arc::new(image);
        inner.base = size;
        inner.zoom = 1.0;
        refresh_image_layer(&mut inner);
        self.panel.setOpaque(!has_alpha);
        reset_ocr(&mut inner);
        drop(inner);
        self.view.setNeedsDisplay(true);
    }

    pub fn tip(&self, ctx: &egui::Context, text: &str) {
        let mut inner = self.inner.borrow_mut();
        show_tip_in(&mut inner, text);
        drop(inner);
        self.view.setNeedsDisplay(true);
        ctx.request_repaint_after(TIP_DURATION);
    }

    pub fn apply(&self, action: PinAction) {
        let mut inner = self.inner.borrow_mut();
        match action {
            PinAction::Rotate(clockwise) => apply_rotate(&mut inner, Some(&self.panel), clockwise),
            PinAction::Flip(horizontal) => {
                inner.image = Arc::new(snip::flip(&inner.image, horizontal));
                refresh_image_layer(&mut inner);
                reset_ocr(&mut inner);
            }
            PinAction::Zoom(percent) => {
                apply_set_zoom(&mut inner, Some(&self.panel), f32::from(percent) / 100.0, None);
            }
            PinAction::Opacity(percent) => {
                inner.opacity = f32::from(percent) / 100.0;
                self.panel.setAlphaValue(f64::from(inner.opacity));
                show_tip_in(&mut inner, &format!("不透明度 {percent}%"));
            }
            PinAction::ToggleTopmost => {
                inner.topmost = !inner.topmost;
                self.panel.setLevel(if inner.topmost {
                    NSFloatingWindowLevel
                } else {
                    NSNormalWindowLevel
                });
                let text = if inner.topmost { "已置顶" } else { "已取消置顶" };
                show_tip_in(&mut inner, text);
            }
            PinAction::ToggleShadow => {
                inner.shadow = !inner.shadow;
                self.panel.setHasShadow(inner.shadow);
            }
            PinAction::Close => close_inner(&mut inner, Some(&self.panel)),
            PinAction::Copy
            | PinAction::Save
            | PinAction::Edit
            | PinAction::Ocr
            | PinAction::CloseAll => {}
        }
        let shared = inner.shared.clone();
        drop(inner);
        self.view.setNeedsDisplay(true);
        shared.request_repaint();
    }

    pub fn menu_entries(&self) -> Vec<Entry<PinAction>> {
        let inner = self.inner.borrow();
        let zoom = (inner.zoom * 100.0).round() as u16;
        let opacity = (inner.opacity * 100.0).round() as u8;
        snip_host::pin_menu_entries(zoom, opacity, inner.topmost, inner.shadow, true)
    }

    pub fn popup_menu(&self, menu: &tray_icon::menu::Menu) -> bool {
        crate::platform::panel::popup_menu_in(&self.view, menu)
    }

    pub fn shutdown(&self) {
        let mut inner = self.inner.borrow_mut();
        close_inner(&mut inner, Some(&self.panel));
        if let Some(cg) = inner.cg_image.take() {
            unsafe { CGImageRelease(cg) };
        }
        inner.image_view = None;
        reset_ocr(&mut inner);
    }
}

fn close_inner(inner: &mut Inner, window: Option<&NSWindow>) {
    inner.closed = true;
    reset_ocr(inner);
    if let Some(window) = window {
        window.orderOut(None);
    }
}

fn reset_ocr(inner: &mut Inner) {
    inner.ocr_gen = inner.ocr_gen.wrapping_add(1);
    inner.hover_since = None;
    inner.ocr = PinOcr::Idle;
    inner.text_sel = None;
    inner.text_dragging = false;
}

fn show_tip_in(inner: &mut Inner, text: &str) {
    inner.tip = Some((text.to_string(), Instant::now() + TIP_DURATION));
}

fn zoom_range(base: [f64; 2]) -> (f32, f32) {
    let min_side = base[0].min(base[1]).max(1.0);
    let min = MIN_ZOOM.max((MIN_SIDE / min_side) as f32);
    (min.min(MAX_ZOOM), MAX_ZOOM)
}

fn apply_zoom(inner: &mut Inner, window: Option<&NSWindow>, factor: f32, anchor: Option<NSPoint>) {
    apply_set_zoom(inner, window, inner.zoom * factor, anchor);
}

fn apply_set_zoom(
    inner: &mut Inner,
    window: Option<&NSWindow>,
    zoom: f32,
    anchor: Option<NSPoint>,
) {
    let (min, max) = zoom_range(inner.base);
    let new_zoom = zoom.clamp(min, max);
    let new_w = (inner.base[0] * f64::from(new_zoom)).round().max(MIN_SIDE);
    let new_h = (inner.base[1] * f64::from(new_zoom)).round().max(MIN_SIDE);
    if let Some(window) = window {
        let old = window.frame();
        // flipped 锚点距离窗口左上角。
        let (ax, ay) = anchor.map_or((old.size.width / 2.0, old.size.height / 2.0), |p| (p.x, p.y));
        let kx = if old.size.width > 0.0 { new_w / old.size.width } else { 1.0 };
        let ky = if old.size.height > 0.0 { new_h / old.size.height } else { 1.0 };
        let old_top = old.origin.y + old.size.height;
        let new_x = old.origin.x + ax - ax * kx;
        let new_top = old_top - ay + ay * ky;
        let frame = NSRect::new(NSPoint::new(new_x, new_top - new_h), NSSize::new(new_w, new_h));
        // 关闭 CoreAnimation 隐式动画并使用 display: false，交由 GPU/WindowServer 按显示刷新率直接合成。
        with_disabled_ca_actions(|| {
            window.setFrame_display(frame, false);
        });
    }
    inner.zoom = new_zoom;
    show_tip_in(inner, &format!("{}%", (inner.zoom * 100.0).round()));
}

fn apply_rotate(inner: &mut Inner, window: Option<&NSWindow>, clockwise: bool) {
    inner.image = Arc::new(snip::rotate(&inner.image, clockwise));
    inner.base = [inner.base[1], inner.base[0]];
    refresh_image_layer(inner);
    reset_ocr(inner);
    let zoom = inner.zoom;
    apply_set_zoom(inner, window, zoom, None);
}

fn with_disabled_ca_actions(f: impl FnOnce()) {
    let tx = AnyClass::get(c"CATransaction");
    if let Some(tx) = tx {
        unsafe {
            let _: () = msg_send![tx, begin];
            let _: () = msg_send![tx, setDisableActions: true];
        }
        f();
        unsafe {
            let _: () = msg_send![tx, commit];
        }
    } else {
        f();
    }
}

fn refresh_image_layer(inner: &mut Inner) {
    if let Some(old) = inner.cg_image.take() {
        unsafe { CGImageRelease(old) };
    }
    let cg = rgba_to_cg_image(&inner.image);
    inner.cg_image = cg;
    if let Some(view) = &inner.image_view {
        apply_image_to_layer(view, cg, inner.has_alpha);
    }
}

fn apply_image_to_layer(view: &NSView, cg_image: Option<*const c_void>, has_alpha: bool) {
    with_disabled_ca_actions(|| {
        unsafe {
            let layer: Option<Retained<AnyObject>> = msg_send![view, layer];
            let Some(layer) = layer else {
                return;
            };
            let bg = if has_alpha {
                NSColor::whiteColor()
            } else {
                NSColor::clearColor()
            };
            let cg_bg: *const c_void = msg_send![&*bg, CGColor];
            let _: () = msg_send![&*layer, setBackgroundColor: cg_bg];
            let gravity = NSString::from_str("resize");
            let _: () = msg_send![&*layer, setContentsGravity: &*gravity];
            // 始终保持平滑缩放滤波。
            let linear = NSString::from_str("linear");
            let _: () = msg_send![&*layer, setMagnificationFilter: &*linear];
            let trilinear = NSString::from_str("trilinear");
            let _: () = msg_send![&*layer, setMinificationFilter: &*trilinear];
            if let Some(cg) = cg_image {
                let _: () = msg_send![&*layer, setContents: cg];
            } else {
                let _: () = msg_send![&*layer, setContents: ptr::null::<AnyObject>()];
            }
        }
    });
}

fn set_border(view: &NSView, visible: bool) {
    with_disabled_ca_actions(|| {
        unsafe {
            let layer: Option<Retained<AnyObject>> = msg_send![view, layer];
            let Some(layer) = layer else {
                return;
            };
            if visible {
                let accent = NSColor::colorWithSRGBRed_green_blue_alpha(
                    ACCENT_RGBA.0,
                    ACCENT_RGBA.1,
                    ACCENT_RGBA.2,
                    1.0,
                );
                let cg_color: *const c_void = msg_send![&*accent, CGColor];
                let _: () = msg_send![&*layer, setBorderColor: cg_color];
                let _: () = msg_send![&*layer, setBorderWidth: 1.0f64];
            } else {
                let _: () = msg_send![&*layer, setBorderWidth: 0.0f64];
            }
        }
    });
}

fn caret_at(inner: &Inner, bounds: NSRect, pt: NSPoint) -> Option<(usize, usize)> {
    let PinOcr::Ready(lines) = &inner.ocr else {
        return None;
    };
    if inner.image.width() == 0 {
        return None;
    }
    let scale = bounds.size.width as f32 / inner.image.width() as f32;
    ocr::caret_at(lines, Pos2::ZERO, scale, pos2(pt.x as f32, pt.y as f32))
}

fn selected_text(inner: &Inner) -> Option<String> {
    let sel = inner.text_sel?;
    if sel.is_empty() {
        return None;
    }
    let PinOcr::Ready(lines) = &inner.ocr else {
        return None;
    };
    let text = ocr::selected_text(lines, sel);
    (!text.is_empty()).then_some(text)
}

fn draw_tip(bounds: NSRect, text: &str) {
    let font = NSFont::systemFontOfSize(12.0);
    let color = NSColor::whiteColor();
    // SAFETY: NSFontAttributeName / NSForegroundColorAttributeName 是 AppKit 导出的全局常量。
    let keys: [&NSString; 2] = unsafe { [NSFontAttributeName, NSForegroundColorAttributeName] };
    let font_obj: &AnyObject = font.as_ref();
    let color_obj: &AnyObject = color.as_ref();
    let vals: [&AnyObject; 2] = [font_obj, color_obj];
    let attrs: Retained<NSDictionary<NSString, AnyObject>> =
        NSDictionary::from_slices(&keys, &vals);
    let ns_text = NSString::from_str(text);
    let size: NSSize = unsafe { msg_send![&*ns_text, sizeWithAttributes: &*attrs] };
    let badge_w = size.width + 16.0;
    let badge_h = size.height + 8.0;
    let cx = bounds.origin.x + bounds.size.width / 2.0;
    let cy = (bounds.origin.y + bounds.size.height - 8.0 - badge_h / 2.0)
        .max(bounds.origin.y + bounds.size.height / 2.0);
    let rect = NSRect::new(
        NSPoint::new(cx - badge_w / 2.0, cy - badge_h / 2.0),
        NSSize::new(badge_w, badge_h),
    );
    NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.0, 0.0, 0.75).setFill();
    let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
        rect,
        badge_h / 2.0,
        badge_h / 2.0,
    );
    path.fill();
    let text_pt = NSPoint::new(cx - size.width / 2.0, cy - size.height / 2.0);
    unsafe {
        let _: () = msg_send![&*ns_text, drawAtPoint: text_pt, withAttributes: &*attrs];
    }
}

fn rgba_to_cg_image(image: &RgbaImage) -> Option<*const c_void> {
    let (w, h) = (image.width() as usize, image.height() as usize);
    if w == 0 || h == 0 {
        return None;
    }
    // CoreGraphics 预乘 RGBA 缓冲区（仅针对有透明像素的图片做预乘）。
    let mut bytes = image.as_raw().clone();
    for px in bytes.chunks_exact_mut(4) {
        let a = u16::from(px[3]);
        if a < 255 {
            px[0] = ((u16::from(px[0]) * a + 127) / 255) as u8;
            px[1] = ((u16::from(px[1]) * a + 127) / 255) as u8;
            px[2] = ((u16::from(px[2]) * a + 127) / 255) as u8;
        }
    }
    // SAFETY: 缓冲区在 CGBitmapContextCreateImage 期间一直有效；创建的 CG 资源全部释放。
    unsafe {
        let space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
        if space.is_null() {
            return None;
        }
        let ctx = CGBitmapContextCreate(
            bytes.as_mut_ptr().cast(),
            w,
            h,
            8,
            w * 4,
            space,
            K_CG_IMAGE_ALPHA_LAST,
        );
        if ctx.is_null() {
            CGColorSpaceRelease(space);
            return None;
        }
        let cg_img = CGBitmapContextCreateImage(ctx);
        CGContextRelease(ctx);
        CGColorSpaceRelease(space);
        if cg_img.is_null() {
            None
        } else {
            Some(cg_img)
        }
    }
}

fn to_cocoa(mtm: MainThreadMarker, rect: ScreenRect) -> NSRect {
    let main_height = NSScreen::screens(mtm)
        .firstObject()
        .map_or(0.0, |s| s.frame().size.height);
    NSRect::new(
        NSPoint::new(rect.x, main_height - rect.y - rect.height),
        NSSize::new(rect.width, rect.height),
    )
}

fn from_cocoa(mtm: MainThreadMarker, frame: NSRect) -> ScreenRect {
    let main_height = NSScreen::screens(mtm)
        .firstObject()
        .map_or(0.0, |s| s.frame().size.height);
    ScreenRect::new(
        frame.origin.x,
        main_height - frame.origin.y - frame.size.height,
        frame.size.width,
        frame.size.height,
    )
}

#[allow(unused_imports)]
use {vec2 as _vec2, Rect as _Rect};
