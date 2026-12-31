//! macOS 原生截屏遮罩（`NSPanel` + CoreGraphics / AppKit + `NSTextView`）：
//!
//! - 直接创建全屏无边框 `NSPanel`（`NSScreenSaverWindowLevel`），按 `display.frame` 精确定位，
//!   无 `winit` / `wgpu` 延迟视口、无首帧闪烁、无 GPU 帧缓冲回读；
//! - 复用纯 Rust 的 `snip/`（选区、窗口自动检测、标注模型、工具栏布局与命中、滚动拼接、敏感信息打码）
//!   以及 `devtools-ui::icons::Primitive`；
//! - 文字标注使用视图内透明无边框 `NSTextView` 子类，原生支持中文 IME 组字与候选框定位；
//! - 带标注导出走 CoreGraphics 离屏位图合成，输出 1:1 物理像素精确 PNG；
//! - 滚动截图在同一面板内透明挖空选区，配合 `setIgnoresMouseEvents` 与
//!   `kCGWindowListOptionOnScreenBelowWindow` 实现选区穿透与排除自身抓取；
//! - 结束时先将焦点交还给原应用（`Copy`/`Pin`/`Cancel` 保留短暂静止帧避免非活跃外观闪屏），
//!   再通过 `AppEvent::SnipFinished` 将结果推回主线程。

mod renderer;
mod scroll;
mod text_input;

use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

use egui::{pos2, vec2, Color32, Pos2, Rect, Vec2};
use image::RgbaImage;
use objc2::rc::Retained;
use objc2::{define_class, msg_send, AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationOptions, NSBackingStoreType, NSColor, NSCursor, NSEvent,
    NSEventModifierFlags, NSPanel, NSResponder, NSRunningApplication, NSScreen,
    NSScreenSaverWindowLevel, NSTrackingArea, NSTrackingAreaOptions, NSView, NSWindow,
    NSWindowAnimationBehavior, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_graphics::CGContext;
use objc2_foundation::{NSObject, NSPoint, NSRect, NSSize};

use crate::platform::macos::{floating, ocr, workspace};
use crate::platform::snip_host::{ScreenRect, SnipMode, SnipOutcome, SnipRequest};
use crate::shared::Shared;
use crate::snip::annotation::{Blur, Mark, Marks, Mosaic, Style, Tool};
use crate::snip::toolbar::{self, BarAction, BarState, Bars, Hit, Mode, Output};
use crate::snip::{self, redact, Capture, Handle};
use renderer::{FrameView, MagnifierView, Renderer, ScrollView};
use scroll::NativeScroll;
use text_input::{TextEvent, TextInput};

const HANDLE_TOLERANCE_PT: f32 = 7.0;
const DRAG_THRESHOLD_PT: f32 = 3.0;
const MOSAIC_BLOCK_PT: f32 = 8.0;
const TIP_DURATION: Duration = Duration::from_millis(1600);
const CLOSE_SETTLE: Duration = Duration::from_millis(60);
const CLOSE_TIMEOUT: Duration = Duration::from_millis(320);
const POLL_MS: u64 = 16;

// macOS 虚拟键码（ANSI）。
const KEY_C: u16 = 8;
const KEY_E: u16 = 14;
const KEY_S: u16 = 1;
const KEY_T: u16 = 17;
const KEY_Y: u16 = 16;
const KEY_Z: u16 = 6;
const KEY_RETURN: u16 = 36;
const KEY_ENTER_NUMPAD: u16 = 76;
const KEY_DELETE: u16 = 51;
const KEY_FORWARD_DELETE: u16 = 117;
const KEY_ESCAPE: u16 = 53;
const KEY_LEFT: u16 = 123;
const KEY_RIGHT: u16 = 124;
const KEY_DOWN: u16 = 125;
const KEY_UP: u16 = 126;

static ACTIVE: AtomicBool = AtomicBool::new(false);
static SESSION_SEQ: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static CURRENT: RefCell<Option<ActiveSession>> = const { RefCell::new(None) };
}

unsafe extern "C" {
    static _dispatch_main_q: c_void;
    fn dispatch_async_f(
        queue: *const c_void,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
    fn dispatch_after_f(
        when: u64,
        queue: *const c_void,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
    fn dispatch_time(when: u64, delta: i64) -> u64;
}

fn schedule_main(delay_ms: u64, f: impl FnOnce() + 'static) {
    let boxed: Box<Box<dyn FnOnce()>> = Box::new(Box::new(f));
    extern "C" fn run(ctx: *mut c_void) {
        let cb = unsafe { Box::from_raw(ctx.cast::<Box<dyn FnOnce()>>()) };
        cb();
    }
    unsafe {
        if delay_ms == 0 {
            dispatch_async_f(&raw const _dispatch_main_q, Box::into_raw(boxed).cast(), run);
        } else {
            let when = dispatch_time(0, (delay_ms as i64) * 1_000_000);
            dispatch_after_f(
                when,
                &raw const _dispatch_main_q,
                Box::into_raw(boxed).cast(),
                run,
            );
        }
    }
}

/// 原生截屏遮罩是否正在显示（宿主据此避免重复进入截屏）。
pub fn is_active() -> bool {
    ACTIVE.load(Ordering::Acquire)
}

/// 启动 macOS 原生截屏遮罩（必须在主线程调用）；已有活跃会话时返回 `false`。
pub fn start(request: SnipRequest, shared: Arc<Shared>) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        tracing::warn!("macOS 原生截屏遮罩必须在主线程启动");
        return false;
    };
    if ACTIVE
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return false;
    }

    let previous_app = workspace::frontmost_other_app();
    let frame_cg = request.capture.display.frame;
    let cocoa_frame = to_cocoa_rect(mtm, frame_cg);
    let screen_pt = vec2(frame_cg[2] as f32, frame_cg[3] as f32);
    let scale = (request.capture.display.scale).max(0.25);

    let (editing, initial_selection) = match request.mode {
        SnipMode::Capture => (None, None),
        SnipMode::EditPin {
            pin_id,
            image,
            frame,
        } => {
            let has_alpha = image.pixels().any(|p| p[3] < 255);
            let rect_px = Rect::from_min_size(
                pos2(
                    ((frame.x - frame_cg[0]) * f64::from(scale)).round() as f32,
                    ((frame.y - frame_cg[1]) * f64::from(scale)).round() as f32,
                ),
                vec2(
                    (frame.width * f64::from(scale)).round().max(1.0) as f32,
                    (frame.height * f64::from(scale)).round().max(1.0) as f32,
                ),
            );
            (
                Some(EditPinState {
                    pin_id,
                    image,
                    has_alpha,
                    rect_px,
                }),
                Some(rect_px),
            )
        }
    };

    let initial_ptr = request.capture.global_to_pixels(request.cursor);
    let pointer = request
        .capture
        .bounds()
        .contains(initial_ptr)
        .then_some(initial_ptr);

    let renderer = Renderer::new(
        &request.capture.image,
        editing.as_ref().map(|e| (e.image.as_ref(), e.has_alpha)),
    );
    let seq = SESSION_SEQ.fetch_add(1, Ordering::Relaxed);

    let state = Rc::new(RefCell::new(SessionState {
        seq,
        shared,
        previous_app,
        panel: None,
        view: None,
        screen_pt,
        scale,
        capture: request.capture,
        editing,
        renderer,
        selection: initial_selection,
        drag: None,
        pointer,
        tool: None,
        style: Style::default(),
        marks: Marks::default(),
        selected_mark: None,
        draft: None,
        text_input: None,
        redact: None,
        redact_gen: 0,
        tip: None,
        tip_gen: 0,
        rgb: false,
        shift_down: false,
        shift_tap: false,
        scroll: None,
        bar_hover: None,
        brush_cursor: None,
        closing: None,
        closed: false,
    }));

    let panel = NativeSnipPanel::new(mtm, cocoa_frame);
    panel.setLevel(NSScreenSaverWindowLevel);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::IgnoresCycle,
    );
    panel.setHasShadow(false);
    panel.setAnimationBehavior(NSWindowAnimationBehavior::None);
    panel.setOpaque(true);
    panel.setBackgroundColor(Some(&NSColor::blackColor()));
    panel.setAcceptsMouseMovedEvents(true);
    // SAFETY: 面板由 `CURRENT` 持有并在 `shutdown` / 关闭流程中显式 `orderOut`，不随关闭自动释放。
    unsafe { panel.setReleasedWhenClosed(false) };
    panel.setIgnoresMouseEvents(false);

    let view_frame = NSRect::new(NSPoint::ZERO, cocoa_frame.size);
    let view = NativeSnipView::new(mtm, view_frame, state.clone());
    view.setWantsLayer(true);
    install_tracking_area(&view);

    panel.setContentView(Some(&view));
    panel.setFrame_display(cocoa_frame, true);

    {
        let mut s = state.borrow_mut();
        s.panel = Some(panel.clone());
        s.view = Some(view.clone());
    }

    #[allow(deprecated)]
    NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
    panel.makeKeyAndOrderFront(None);
    panel.orderFrontRegardless();
    let _ = panel.makeFirstResponder(Some(&view));
    view.setNeedsDisplay(true);

    CURRENT.with(|slot| {
        *slot.borrow_mut() = Some(ActiveSession {
            seq,
            panel,
            state,
        });
    });
    true
}

/// 应用退出时立即关闭原生截屏遮罩（不恢复焦点、不弹保存对话框）。
pub fn shutdown() {
    let taken = CURRENT.with(|slot| slot.borrow_mut().take());
    if let Some(session) = taken {
        session.state.borrow_mut().force_teardown(false);
        session.panel.orderOut(None);
        ACTIVE.store(false, Ordering::Release);
    }
}

/// 看门狗紧急撤离（可从任意线程调用）。
#[allow(dead_code)]
pub fn rescue() {
    extern "C" fn work(_: *mut c_void) {
        let taken = CURRENT.with(|slot| slot.borrow_mut().take());
        if let Some(session) = taken {
            let prev = session.state.borrow_mut().previous_app.take();
            session.state.borrow_mut().force_teardown(false);
            session.panel.orderOut(None);
            ACTIVE.store(false, Ordering::Release);
            if let Some(app) = prev.filter(|a| !a.isTerminated()) {
                app.activateWithOptions(NSApplicationActivationOptions::empty());
            }
        }
    }
    unsafe {
        dispatch_async_f(&raw const _dispatch_main_q, std::ptr::null_mut(), work);
    }
}

fn to_cocoa_rect(mtm: MainThreadMarker, frame: [f64; 4]) -> NSRect {
    let main_height = NSScreen::screens(mtm)
        .firstObject()
        .map_or(0.0, |s| s.frame().size.height);
    let [x, y, w, h] = frame;
    NSRect::new(
        NSPoint::new(x, main_height - y - h),
        NSSize::new(w, h),
    )
}

fn install_tracking_area(view: &NSView) {
    let options = NSTrackingAreaOptions::MouseMoved
        | NSTrackingAreaOptions::MouseEnteredAndExited
        | NSTrackingAreaOptions::ActiveAlways
        | NSTrackingAreaOptions::InVisibleRect;
    unsafe {
        let area = NSTrackingArea::initWithRect_options_owner_userInfo(
            NSTrackingArea::alloc(),
            view.bounds(),
            options,
            Some(view),
            None,
        );
        view.addTrackingArea(&area);
    }
}

struct ActiveSession {
    seq: u64,
    panel: Retained<NativeSnipPanel>,
    state: Rc<RefCell<SessionState>>,
}

define_class!(
    #[unsafe(super(NSPanel, NSWindow, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "DevToolsHubNativeSnipPanel"]
    struct NativeSnipPanel;

    impl NativeSnipPanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            true
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main_window(&self) -> bool {
            false
        }

        #[unsafe(method(constrainFrameRect:toScreen:))]
        fn constrain_frame_rect(&self, frame: NSRect, _screen: Option<&NSScreen>) -> NSRect {
            frame
        }
    }
);

impl NativeSnipPanel {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let mask = NSWindowStyleMask::Borderless;
        let this = mtm.alloc::<Self>().set_ivars(());
        // SAFETY: 调用父类 `NSPanel` 的指定初始化器。
        unsafe {
            msg_send![
                super(this),
                initWithContentRect: frame,
                styleMask: mask.0,
                backing: NSBackingStoreType::Buffered.0,
                defer: false
            ]
        }
    }
}

struct ViewIvars {
    state: Rc<RefCell<SessionState>>,
}

define_class!(
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ViewIvars]
    #[name = "DevToolsHubNativeSnipView"]
    struct NativeSnipView;

    impl NativeSnipView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let Some(gc) = objc2_app_kit::NSGraphicsContext::currentContext() else {
                return;
            };
            let cg = Retained::<CGContext>::as_ptr(&gc.CGContext()).cast::<c_void>();
            self.ivars().state.borrow_mut().draw(cg);
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            let pt = self.event_point_px(event);
            self.ivars().state.borrow_mut().on_mouse_moved(pt);
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, event: &NSEvent) {
            let pt = self.event_point_px(event);
            self.ivars().state.borrow_mut().on_mouse_moved(pt);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.ivars().state.borrow_mut().on_mouse_exited();
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let pt = self.event_point_px(event);
            let clicks = event.clickCount();
            self.ivars().state.borrow_mut().on_mouse_down(pt, clicks);
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            let pt = self.event_point_px(event);
            let shift = event
                .modifierFlags()
                .contains(NSEventModifierFlags::Shift);
            self.ivars().state.borrow_mut().on_mouse_dragged(pt, shift);
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            let pt = self.event_point_px(event);
            self.ivars().state.borrow_mut().on_mouse_up(pt);
        }

        #[unsafe(method(rightMouseUp:))]
        fn right_mouse_up(&self, _event: &NSEvent) {
            self.ivars().state.borrow_mut().on_right_click();
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            self.ivars().state.borrow_mut().on_key_down(event);
        }

        #[unsafe(method(flagsChanged:))]
        fn flags_changed(&self, event: &NSEvent) {
            let shift = event
                .modifierFlags()
                .contains(NSEventModifierFlags::Shift);
            self.ivars().state.borrow_mut().on_shift_changed(shift);
        }
    }
);

impl NativeSnipView {
    fn new(
        mtm: MainThreadMarker,
        frame: NSRect,
        state: Rc<RefCell<SessionState>>,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(ViewIvars { state });
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    fn event_point_px(&self, event: &NSEvent) -> Pos2 {
        let loc = self.convertPoint_fromView(event.locationInWindow(), None);
        let scale = self.ivars().state.borrow().scale;
        pos2(loc.x as f32 * scale, loc.y as f32 * scale)
    }
}

#[derive(Clone, Copy, Debug)]
enum Drag {
    Pending { start: Pos2 },
    Create { start: Pos2 },
    Adjust { handle: Handle, start: Pos2, rect: Rect },
    MoveMark { index: usize, last: Pos2, checkpointed: bool },
    Draw { start: Pos2 },
    Erase,
}

struct EditPinState {
    pin_id: u64,
    image: Arc<RgbaImage>,
    has_alpha: bool,
    rect_px: Rect,
}

struct RedactJob {
    token: u64,
    receiver: mpsc::Receiver<anyhow::Result<(Arc<RgbaImage>, Vec2, Vec<Rect>)>>,
}

struct ClosingState {
    started: Instant,
    restored: Option<Instant>,
}

struct SessionState {
    seq: u64,
    shared: Arc<Shared>,
    previous_app: Option<Retained<NSRunningApplication>>,
    panel: Option<Retained<NativeSnipPanel>>,
    view: Option<Retained<NativeSnipView>>,
    screen_pt: Vec2,
    scale: f32,
    capture: Capture,
    editing: Option<EditPinState>,
    renderer: Renderer,
    selection: Option<Rect>,
    drag: Option<Drag>,
    pointer: Option<Pos2>,
    tool: Option<Tool>,
    style: Style,
    marks: Marks,
    selected_mark: Option<usize>,
    draft: Option<Mark>,
    text_input: Option<TextInput>,
    redact: Option<RedactJob>,
    redact_gen: u64,
    tip: Option<String>,
    tip_gen: u64,
    rgb: bool,
    shift_down: bool,
    shift_tap: bool,
    scroll: Option<NativeScroll>,
    bar_hover: Option<Hit>,
    /// 缓存的圆圈画笔光标（记号笔 / 马赛克笔刷），按 `(直径位, 色值, 缩放位)` 复用。
    brush_cursor: Option<((u32, Option<[u8; 4]>, u32), Retained<NSCursor>)>,
    closing: Option<ClosingState>,
    closed: bool,
}

impl SessionState {
    fn redraw(&self) {
        if let Some(view) = &self.view {
            view.setNeedsDisplay(true);
        }
    }

    fn bounds_px(&self) -> Rect {
        self.capture.bounds()
    }

    fn screen_rect_pt(&self) -> Rect {
        Rect::from_min_size(Pos2::ZERO, self.screen_pt)
    }

    fn px_to_pt(&self, r: Rect) -> Rect {
        let inv = 1.0 / self.scale.max(0.25);
        Rect::from_min_max(
            pos2(r.min.x * inv, r.min.y * inv),
            pos2(r.max.x * inv, r.max.y * inv),
        )
    }

    fn mode(&self) -> Mode {
        if self.scroll.is_some() {
            Mode::Scroll
        } else if self.editing.is_some() {
            Mode::Edit
        } else {
            Mode::Snip
        }
    }

    fn bar_state(&self) -> BarState {
        let can_scroll = self.editing.is_none()
            && self.marks.is_empty()
            && self
                .selection
                .is_some_and(|s| s.width() >= scroll::MIN_SIZE && s.height() >= scroll::MIN_SIZE);
        BarState {
            tool: self.tool,
            style: self.style,
            can_undo: self.marks.can_undo(),
            can_redo: self.marks.can_redo(),
            mode: self.mode(),
            can_scroll,
            redacting: self.redact.is_some(),
        }
    }

    fn current_bars(&self) -> Option<Bars> {
        let sel = self.selection?;
        if self.closing.is_some() {
            return None;
        }
        // 创建或调整选区过程中隐藏工具栏，避免遮挡拖选体验。
        if matches!(self.drag, Some(Drag::Create { .. } | Drag::Adjust { .. })) {
            return None;
        }
        let tool = if self.scroll.is_some() {
            None
        } else {
            self.tool
        };
        Some(toolbar::layout(
            self.px_to_pt(sel),
            self.screen_rect_pt(),
            tool,
            self.mode(),
        ))
    }

    fn color_text(&self, rgba: [u8; 4]) -> String {
        if self.rgb {
            snip::rgb_color(rgba)
        } else {
            snip::hex_color(rgba)
        }
    }

    fn show_tip(&mut self, msg: impl Into<String>) {
        self.tip_gen += 1;
        let gen = self.tip_gen;
        let seq = self.seq;
        self.tip = Some(msg.into());
        self.redraw();
        schedule_main(TIP_DURATION.as_millis() as u64, move || {
            CURRENT.with(|slot| {
                if let Some(session) = slot.borrow().as_ref() {
                    if session.seq == seq {
                        let mut s = session.state.borrow_mut();
                        if s.tip_gen == gen && !s.closed {
                            s.tip = None;
                            s.redraw();
                        }
                    }
                }
            });
        });
    }

    fn mark_source(&self) -> (&RgbaImage, Vec2) {
        if let Some(editing) = &self.editing {
            (editing.image.as_ref(), editing.rect_px.min.to_vec2())
        } else {
            (&self.capture.image, Vec2::ZERO)
        }
    }

    fn draw(&mut self, cg: *const c_void) {
        // 收起等待焦点恢复期间只画干净的静止底图，消除非活跃窗口外观闪烁。
        if self.closing.is_some() {
            let view = FrameView {
                screen_pt: self.screen_pt,
                scale: self.scale,
                editing: false,
                edit_rect_px: None,
                edit_has_alpha: false,
                selection_px: Some(self.bounds_px()),
                highlight_px: None,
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
                base_image: &self.capture.image,
            };
            self.renderer.render_into(cg, &view);
            return;
        }

        if let Some(scroll) = &self.scroll {
            let (status, size, preview) = scroll.snapshot();
            let status_text = NativeScroll::status_text(status, size);
            let preview_rect_px = preview.as_ref().and_then(|(_, img)| {
                NativeScroll::preview_rect_px(
                    scroll.hole_px,
                    self.bounds_px(),
                    self.scale,
                    [img.width(), img.height()],
                )
            });
            let preview_image = preview.as_ref().map(|(v, img)| (*v, img));
            let bars = self.current_bars();
            let bar_state = self.bar_state();
            let view = FrameView {
                screen_pt: self.screen_pt,
                scale: self.scale,
                editing: false,
                edit_rect_px: None,
                edit_has_alpha: false,
                selection_px: Some(scroll.hole_px),
                highlight_px: None,
                marks: &[],
                draft: None,
                selected_mark: None,
                text_edit_rect_px: None,
                bars,
                bar_state: Some(bar_state),
                bar_hover: self.bar_hover.as_ref(),
                tip: None,
                magnifier: None,
                scroll: Some(ScrollView {
                    hole_px: scroll.hole_px,
                    status_text: &status_text,
                    preview_rect_px,
                    preview_image,
                }),
                base_image: &self.capture.image,
            };
            self.renderer.render_into(cg, &view);
            return;
        }

        let highlight_px = if self.selection.is_none() {
            self.pointer.and_then(|p| self.capture.window_at(p))
        } else {
            None
        };
        let bars = self.current_bars();
        let bar_state = bars.as_ref().map(|_| self.bar_state());
        let magnifier = if self.selection.is_none() {
            self.pointer.map(|p| {
                let px = self.capture.pixel(p);
                let color_text = px
                    .map(|c| self.color_text(c))
                    .unwrap_or_else(|| "#000000".to_owned());
                MagnifierView {
                    pointer_px: p,
                    pixel_rgba: px,
                    color_text,
                }
            })
        } else {
            None
        };
        let text_edit_rect_px = self.text_input.as_ref().map(TextInput::rect_px);

        let view = FrameView {
            screen_pt: self.screen_pt,
            scale: self.scale,
            editing: self.editing.is_some(),
            edit_rect_px: self.editing.as_ref().map(|e| e.rect_px),
            edit_has_alpha: self.editing.as_ref().is_some_and(|e| e.has_alpha),
            selection_px: self.selection,
            highlight_px,
            marks: self.marks.items(),
            draft: self.draft.as_ref(),
            selected_mark: self.selected_mark,
            text_edit_rect_px,
            bars,
            bar_state,
            bar_hover: self.bar_hover.as_ref(),
            tip: self.tip.as_deref(),
            magnifier,
            scroll: None,
            base_image: &self.capture.image,
        };
        self.renderer.render_into(cg, &view);
    }

    /// 画笔 / 记号笔 / 马赛克笔刷 / 橡皮擦模式下返回 `(直径逻辑点, 可选半透明着色)`，其余工具返回 `None`。
    fn brush_cursor_spec(&self) -> Option<(f32, Option<Color32>)> {
        match self.tool? {
            Tool::Pen => Some((self.style.size.points(Tool::Pen), None)),
            Tool::Marker => Some((
                self.style.size.points(Tool::Marker),
                Some(self.style.marker_color()),
            )),
            Tool::Mosaic if !self.style.blur => Some((self.style.size.points(Tool::Mosaic), None)),
            Tool::Eraser => Some((self.style.size.points(Tool::Eraser), None)),
            _ => None,
        }
    }

    fn eraser_reach(&self) -> f32 {
        self.style.size.points(Tool::Eraser) * self.scale / 2.0
    }

    fn update_cursor(&mut self, pt_px: Pos2) {
        if self.bar_hover.is_some() {
            NSCursor::pointingHandCursor().set();
            return;
        }
        if let Some(tool) = self.tool {
            if self.selection.is_some_and(|s| s.contains(pt_px)) {
                if let Some((diameter_pt, tint)) = self.brush_cursor_spec() {
                    let key = (
                        diameter_pt.to_bits(),
                        tint.map(|c| c.to_srgba_unmultiplied()),
                        self.scale.to_bits(),
                    );
                    if self
                        .brush_cursor
                        .as_ref()
                        .is_none_or(|(cached, _)| *cached != key)
                    {
                        if let Some(cursor) =
                            renderer::build_brush_cursor(diameter_pt, tint, self.scale)
                        {
                            self.brush_cursor = Some((key, cursor));
                        }
                    }
                    if let Some((_, cursor)) = &self.brush_cursor {
                        cursor.set();
                        return;
                    }
                }
                match tool {
                    Tool::Text => NSCursor::IBeamCursor().set(),
                    _ => NSCursor::crosshairCursor().set(),
                }
                return;
            }
        }
        if let Some(sel) = self.selection.filter(|_| self.editing.is_none()) {
            let tol = HANDLE_TOLERANCE_PT * self.scale;
            if let Some(h) = snip::hit(sel, pt_px, tol) {
                match h {
                    Handle::Move => NSCursor::openHandCursor().set(),
                    Handle::Left | Handle::Right => {
                        #[allow(deprecated)]
                        NSCursor::resizeLeftRightCursor().set();
                    }
                    Handle::Top | Handle::Bottom => {
                        #[allow(deprecated)]
                        NSCursor::resizeUpDownCursor().set();
                    }
                    Handle::TopLeft | Handle::BottomRight | Handle::TopRight | Handle::BottomLeft => {
                        NSCursor::crosshairCursor().set();
                    }
                }
                return;
            }
        }
        NSCursor::crosshairCursor().set();
    }

    fn on_mouse_moved(&mut self, pt_px: Pos2) {
        if self.closed || self.closing.is_some() {
            return;
        }
        self.pointer = Some(pt_px);
        let pt_pt = pos2(pt_px.x / self.scale, pt_px.y / self.scale);
        let new_hover = self
            .current_bars()
            .and_then(|bars| toolbar::hit_test(&bars, &self.bar_state(), pt_pt));
        self.bar_hover = new_hover;
        self.update_cursor(pt_px);
        self.redraw();
    }

    fn on_mouse_exited(&mut self) {
        if self.bar_hover.take().is_some() {
            self.redraw();
        }
    }

    fn on_mouse_down(&mut self, pt_px: Pos2, clicks: isize) {
        if self.closed || self.closing.is_some() {
            return;
        }
        self.shift_tap = false;
        self.pointer = Some(pt_px);

        // 1. 优先命中工具栏。
        let pt_pt = pos2(pt_px.x / self.scale, pt_px.y / self.scale);
        if let Some(bars) = self.current_bars() {
            if let Some(hit) = toolbar::hit_test(&bars, &self.bar_state(), pt_pt) {
                if hit.enabled {
                    self.apply_bar_action(hit.action);
                    self.redraw();
                }
                return;
            }
        }

        // 2. 滚动模式下点击遮罩区不触发编辑。
        if self.scroll.is_some() {
            return;
        }

        // 3. 点在文字输入框外面时提交文字。
        if let Some(input) = &self.text_input {
            if !input.rect_px().expand(6.0).contains(pt_px) {
                self.commit_text();
            } else {
                return;
            }
        }

        // 4. 已有选区时：双击无工具 → 复制。
        if clicks >= 2 && self.tool.is_none() {
            if let Some(sel) = self.selection {
                if sel.contains(pt_px) {
                    self.execute_output(Output::Copy);
                    return;
                }
            }
        }

        // 5. 激活了标注工具且点在选区内：开始标注。
        if let Some(tool) = self.tool {
            if let Some(sel) = self.selection {
                if sel.contains(pt_px) {
                    self.selected_mark = None;
                    self.begin_mark(tool, pt_px);
                    self.redraw();
                    return;
                }
            }
        }

        // 6. 无工具时：若点在已有标注上，选中并准备拖动。
        if self.tool.is_none() {
            if let Some(sel) = self.selection {
                if sel.contains(pt_px) {
                    let tol = 6.0 * self.scale;
                    if let Some(idx) = self.marks.hit_index(pt_px, tol) {
                        self.selected_mark = Some(idx);
                        self.drag = Some(Drag::MoveMark {
                            index: idx,
                            last: pt_px,
                            checkpointed: false,
                        });
                        self.redraw();
                        return;
                    }
                    self.selected_mark = None;
                }
            }
        }

        // 7. 编辑贴图时不允许更改选区。
        if self.editing.is_some() {
            self.redraw();
            return;
        }

        // 8. 调整已有选区或新建选区。
        if let Some(sel) = self.selection {
            let tol = HANDLE_TOLERANCE_PT * self.scale;
            if let Some(handle) = snip::hit(sel, pt_px, tol) {
                self.drag = Some(Drag::Adjust {
                    handle,
                    start: pt_px,
                    rect: sel,
                });
                return;
            }
        }
        self.drag = Some(Drag::Pending { start: pt_px });
    }

    fn on_mouse_dragged(&mut self, pt_px: Pos2, _shift: bool) {
        if self.closed || self.closing.is_some() || self.scroll.is_some() {
            return;
        }
        self.pointer = Some(pt_px);
        let Some(drag) = self.drag else {
            return;
        };
        let bounds = self.bounds_px();
        match drag {
            Drag::Pending { start } => {
                if (pt_px - start).length() >= DRAG_THRESHOLD_PT * self.scale {
                    self.selected_mark = None;
                    self.selection = Some(snip::rect_between(start, pt_px, bounds));
                    self.drag = Some(Drag::Create { start });
                }
            }
            Drag::Create { start } => {
                self.selection = Some(snip::rect_between(start, pt_px, bounds));
            }
            Drag::Adjust {
                handle,
                start,
                rect,
            } => {
                self.selection = Some(snip::drag_handle(rect, handle, pt_px - start, bounds));
            }
            Drag::MoveMark {
                index,
                last,
                checkpointed,
            } => {
                let delta = pt_px - last;
                if delta.length() > 0.0 {
                    if !checkpointed {
                        self.marks.checkpoint();
                    }
                    if let Some(mark) = self.marks.items_mut().get_mut(index) {
                        mark.translate(delta);
                    }
                    self.drag = Some(Drag::MoveMark {
                        index,
                        last: pt_px,
                        checkpointed: true,
                    });
                }
            }
            Drag::Draw { start } => {
                self.update_mark(start, pt_px);
            }
            Drag::Erase => {
                let reach = self.eraser_reach();
                self.marks.erase_at(pt_px, reach);
            }
        }
        self.redraw();
    }

    fn on_mouse_up(&mut self, pt_px: Pos2) {
        if self.closed || self.closing.is_some() || self.scroll.is_some() {
            return;
        }
        self.pointer = Some(pt_px);
        let Some(drag) = self.drag.take() else {
            return;
        };
        match drag {
            Drag::Pending { start } => {
                self.selection = Some(self.capture.window_at(start).unwrap_or_else(|| self.bounds_px()));
                self.selected_mark = None;
            }
            Drag::Draw { .. } => {
                self.commit_mark();
            }
            Drag::Create { .. } | Drag::Adjust { .. } | Drag::MoveMark { .. } | Drag::Erase => {}
        }
        self.update_cursor(pt_px);
        self.redraw();
    }

    fn on_right_click(&mut self) {
        if self.closed || self.closing.is_some() {
            return;
        }
        if self.scroll.is_some() {
            self.finish_scroll(Output::Cancel);
            return;
        }
        if self.text_input.is_some() {
            self.commit_text();
            self.redraw();
            return;
        }
        if self.editing.is_none() && self.selection.is_some() {
            self.selection = None;
            self.tool = None;
            self.draft = None;
            self.selected_mark = None;
            self.bar_hover = None;
            self.redraw();
            return;
        }
        self.finish_with(SnipOutcome::Cancel, true);
    }

    fn on_shift_changed(&mut self, shift: bool) {
        if shift && !self.shift_down {
            self.shift_tap = true;
        }
        let tapped = !shift && self.shift_down && self.shift_tap;
        self.shift_down = shift;
        if tapped && self.selection.is_none() && self.closing.is_none() {
            self.rgb = !self.rgb;
            self.redraw();
        }
    }

    fn on_key_down(&mut self, event: &NSEvent) {
        if self.closed || self.closing.is_some() {
            return;
        }
        self.shift_tap = false;
        let key = event.keyCode();
        let mods = event.modifierFlags();
        let cmd = mods.contains(NSEventModifierFlags::Command);
        let shift = mods.contains(NSEventModifierFlags::Shift);

        if self.scroll.is_some() {
            match key {
                KEY_ESCAPE => self.finish_scroll(Output::Cancel),
                KEY_RETURN | KEY_ENTER_NUMPAD => self.finish_scroll(Output::Copy),
                KEY_C if cmd => self.finish_scroll(Output::Copy),
                KEY_S if cmd => self.finish_scroll(Output::Save),
                KEY_T if cmd => self.finish_scroll(Output::Pin),
                KEY_E if cmd => self.finish_scroll(Output::Ocr),
                _ => {}
            }
            return;
        }

        match key {
            KEY_ESCAPE => {
                if self.text_input.is_some() {
                    self.commit_text();
                    self.redraw();
                } else if self.selected_mark.take().is_some() {
                    self.redraw();
                } else {
                    self.finish_with(SnipOutcome::Cancel, true);
                }
            }
            KEY_DELETE | KEY_FORWARD_DELETE => {
                if let Some(idx) = self.selected_mark.take() {
                    self.marks.remove(idx);
                    self.redraw();
                }
            }
            KEY_Z if cmd && shift => {
                self.commit_text();
                self.marks.redo();
                self.selected_mark = None;
                self.redraw();
            }
            KEY_Y if cmd => {
                self.commit_text();
                self.marks.redo();
                self.selected_mark = None;
                self.redraw();
            }
            KEY_Z if cmd => {
                self.commit_text();
                self.marks.undo();
                self.selected_mark = None;
                self.redraw();
            }
            KEY_RETURN | KEY_ENTER_NUMPAD => self.execute_output(Output::Copy),
            KEY_C if cmd => self.execute_output(Output::Copy),
            KEY_S if cmd => self.execute_output(Output::Save),
            KEY_T if cmd => self.execute_output(Output::Pin),
            KEY_E if cmd && self.editing.is_none() => self.execute_output(Output::Ocr),
            KEY_C if !cmd && self.selection.is_none() => {
                if let Some(rgba) = self.pointer.and_then(|p| self.capture.pixel(p)) {
                    self.finish_with(SnipOutcome::CopyColor(self.color_text(rgba)), true);
                }
            }
            KEY_LEFT | KEY_RIGHT | KEY_UP | KEY_DOWN => {
                let delta = match key {
                    KEY_LEFT => vec2(-1.0, 0.0),
                    KEY_RIGHT => vec2(1.0, 0.0),
                    KEY_UP => vec2(0.0, -1.0),
                    _ => vec2(0.0, 1.0),
                };
                if let Some(idx) = self.selected_mark {
                    self.marks.checkpoint();
                    let step = if shift { delta * 10.0 } else { delta };
                    if let Some(mark) = self.marks.items_mut().get_mut(idx) {
                        mark.translate(step);
                    }
                    self.redraw();
                } else if self.editing.is_none() {
                    if let Some(sel) = self.selection {
                        self.selection = Some(snip::nudge(sel, delta, shift, self.bounds_px()));
                        self.redraw();
                    }
                }
            }
            _ => {}
        }
    }

    fn begin_mark(&mut self, tool: Tool, point: Pos2) {
        let width = self.style.size.points(tool) * self.scale;
        let color = self.style.color;
        if tool == Tool::Number {
            let number = self.marks.next_number();
            self.marks.push(Mark::Number {
                center: point,
                number,
                color,
                radius: width,
            });
            return;
        }
        if tool == Tool::Text {
            self.open_text_input(point, color, width);
            return;
        }
        if tool == Tool::Eraser {
            let reach = self.eraser_reach();
            self.marks.erase_at(point, reach);
            self.drag = Some(Drag::Erase);
            return;
        }
        self.draft = Some(match tool {
            Tool::Shape => Mark::Shape {
                rect: Rect::from_two_pos(point, point),
                ellipse: self.style.ellipse,
                color,
                width,
            },
            Tool::Arrow => Mark::Arrow {
                from: point,
                to: point,
                color,
                width,
            },
            Tool::Pen => Mark::Stroke {
                points: vec![point],
                color,
                width,
            },
            Tool::Marker => Mark::Stroke {
                points: vec![point],
                color: self.style.marker_color(),
                width,
            },
            Tool::Mosaic if self.style.blur => Mark::Shape {
                rect: Rect::from_two_pos(point, point),
                ellipse: false,
                color: toolbar::ACCENT,
                width: 1.5 * self.scale,
            },
            Tool::Mosaic => {
                let block = (MOSAIC_BLOCK_PT * self.scale).round();
                let (source, offset) = self.mark_source();
                Mark::Mosaic(Mosaic::new(source, point - offset, width, block)).shifted(offset)
            }
            Tool::Number | Tool::Text | Tool::Eraser => unreachable!(),
        });
        self.drag = Some(Drag::Draw { start: point });
    }

    fn update_mark(&mut self, start: Pos2, point: Pos2) {
        let Some(sel) = self.selection else {
            return;
        };
        let point = point.clamp(sel.min, sel.max);
        match &mut self.draft {
            Some(Mark::Shape { rect, .. }) => *rect = Rect::from_two_pos(start, point),
            Some(Mark::Arrow { to, .. }) => *to = point,
            Some(Mark::Stroke { points, .. })
                if points
                    .last()
                    .is_none_or(|last| (point - *last).length() >= 1.0) =>
            {
                points.push(point);
            }
            Some(Mark::Mosaic(mosaic))
                if mosaic
                    .points
                    .last()
                    .is_none_or(|last| (point - *last).length() >= 1.0) =>
            {
                let (source, offset) = match &self.editing {
                    Some(e) => (e.image.as_ref(), e.rect_px.min.to_vec2()),
                    None => (&self.capture.image, Vec2::ZERO),
                };
                let prev_len = mosaic.cells.len();
                mosaic.points.iter_mut().for_each(|p| *p -= offset);
                mosaic.extend(source, point - offset);
                mosaic.points.iter_mut().for_each(|p| *p += offset);
                for (cell, _) in &mut mosaic.cells[prev_len..] {
                    *cell = cell.translate(offset);
                }
            }
            _ => {}
        }
    }

    fn commit_mark(&mut self) {
        let Some(mark) = self.draft.take() else {
            return;
        };
        if self.tool == Some(Tool::Mosaic) && self.style.blur {
            if let Mark::Shape { rect, .. } = mark {
                if rect.width() >= 4.0 && rect.height() >= 4.0 {
                    let (source, offset) = self.mark_source();
                    let sigma = self.style.size.blur_sigma() * self.scale;
                    self.marks
                        .push(Mark::Blur(Blur::new(source, rect, sigma, offset)));
                }
            }
            return;
        }
        let keep = match &mark {
            Mark::Shape { rect, .. } => rect.width() >= 2.0 && rect.height() >= 2.0,
            Mark::Arrow { from, to, .. } => (*to - *from).length() >= 4.0,
            _ => true,
        };
        if keep {
            self.marks.push(mark);
        }
    }

    fn open_text_input(&mut self, pos_px: Pos2, color: Color32, size_px: f32) {
        self.commit_text();
        let (Some(view), Some(sel)) = (&self.view, self.selection) else {
            return;
        };
        let mtm = MainThreadMarker::from(&**view);
        let seq = self.seq;
        let cb: text_input::TextCallback = Box::new(move |ev| {
            // 延迟一拍执行，避免在 AppKit 回调栈内重入借用 `RefCell`。
            schedule_main(0, move || {
                CURRENT.with(|slot| {
                    if let Some(session) = slot.borrow().as_ref() {
                        if session.seq == seq {
                            let mut s = session.state.borrow_mut();
                            if s.closed {
                                return;
                            }
                            match ev {
                                TextEvent::Changed => {
                                    if let Some(input) = &s.text_input {
                                        input.sync_size();
                                    }
                                    s.redraw();
                                }
                                TextEvent::Commit => {
                                    s.commit_text();
                                    if let (Some(panel), Some(view)) = (&s.panel, &s.view) {
                                        let _ = panel.makeFirstResponder(Some(&**view));
                                    }
                                    s.redraw();
                                }
                            }
                        }
                    }
                });
            });
        });
        let input = TextInput::open(mtm, view, pos_px, sel, color, size_px, self.scale, cb);
        self.text_input = Some(input);
        self.redraw();
    }

    fn commit_text(&mut self) {
        let Some(input) = self.text_input.take() else {
            return;
        };
        let pos = input.pos_px;
        let color = input.color;
        let size = input.size_px;
        let wrap = input.wrap_width_px();
        let text = input.close();
        if !text.trim().is_empty() {
            let extent = renderer::measure_text_wrapped(&text, size, wrap);
            self.marks.push(Mark::Text {
                pos,
                text,
                color,
                size,
                wrap,
                extent,
            });
        }
    }

    fn start_redact(&mut self) {
        if self.redact.is_some() {
            return;
        }
        let Some(sel) = self.selection else {
            return;
        };
        let (source, offset) = match &self.editing {
            Some(e) => (e.image.clone(), e.rect_px.min.to_vec2()),
            None => (Arc::new(self.capture.crop(sel)), sel.min.to_vec2()),
        };
        self.redact_gen += 1;
        let token = self.redact_gen;
        let seq = self.seq;
        let (tx, rx) = mpsc::channel();
        self.redact = Some(RedactJob {
            token,
            receiver: rx,
        });
        self.show_tip("正在检测敏感信息…");
        thread::Builder::new()
            .name("macos-snip-redact".into())
            .spawn(move || {
                let res = ocr::recognize(&source).map(|lines| {
                    let bounds = Rect::from_min_size(
                        Pos2::ZERO,
                        vec2(source.width() as f32, source.height() as f32),
                    );
                    let rects = redact::find_sensitive_rects(&lines, bounds);
                    (source, offset, rects)
                });
                let _ = tx.send(res);
                schedule_main(0, move || {
                    CURRENT.with(|slot| {
                        if let Some(session) = slot.borrow().as_ref() {
                            if session.seq == seq {
                                session.state.borrow_mut().poll_redact(token);
                            }
                        }
                    });
                });
            })
            .ok();
    }

    fn poll_redact(&mut self, token: u64) {
        if self.closed {
            return;
        }
        let result = match self.redact.as_ref() {
            Some(job) if job.token == token => job.receiver.try_recv().ok(),
            _ => return,
        };
        let Some(result) = result else {
            return;
        };
        self.redact = None;
        match result {
            Ok((source, offset, rects)) => {
                if rects.is_empty() {
                    self.show_tip("未检测到邮箱 / 手机 / IP / 密钥");
                } else {
                    let block = (MOSAIC_BLOCK_PT * self.scale).round();
                    let count = rects.len();
                    self.marks
                        .push(Mark::Mosaic(Mosaic::from_rects_offset(&source, &rects, block, offset)));
                    self.show_tip(format!("已自动打码 {count} 处敏感信息"));
                }
            }
            Err(err) => {
                tracing::warn!("自动打码失败：{err:#}");
                self.show_tip("自动打码识别失败");
            }
        }
        self.redraw();
    }

    fn start_scroll(&mut self) {
        let Some(sel) = self.selection else {
            return;
        };
        let Some(window_id) = self
            .panel
            .as_ref()
            .and_then(|p| u32::try_from(p.windowNumber()).ok())
            .filter(|id| *id != 0)
        else {
            return;
        };
        self.commit_text();
        self.tool = None;
        self.draft = None;
        self.drag = None;
        self.bar_hover = None;

        // 切换成透明窗口，选区内直接显示真实底层应用。
        if let Some(panel) = &self.panel {
            panel.setOpaque(false);
            panel.setBackgroundColor(Some(&NSColor::clearColor()));
        }

        let seq = self.seq;
        let on_update: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            CURRENT.with(|slot| {
                if let Some(session) = slot.borrow().as_ref() {
                    if session.seq == seq {
                        session.state.borrow().redraw();
                    }
                }
            });
        });
        self.scroll = Some(NativeScroll::start(window_id, &self.capture, sel, on_update));
        self.redraw();
        Self::schedule_scroll_passthrough(seq);
    }

    fn schedule_scroll_passthrough(seq: u64) {
        schedule_main(POLL_MS, move || {
            let keep_going = CURRENT.with(|slot| {
                let borrow = slot.borrow();
                let Some(session) = borrow.as_ref() else {
                    return false;
                };
                if session.seq != seq {
                    return false;
                }
                let s = session.state.borrow();
                if s.closed || s.closing.is_some() {
                    return false;
                }
                let Some(scroll) = &s.scroll else {
                    if let Some(panel) = &s.panel {
                        panel.setIgnoresMouseEvents(false);
                    }
                    return false;
                };
                if let Some(panel) = &s.panel {
                    let mouse_cocoa = NSEvent::mouseLocation();
                    let wf = panel.frame();
                    let local_pt = pos2(
                        (mouse_cocoa.x - wf.origin.x) as f32,
                        ((wf.origin.y + wf.size.height) - mouse_cocoa.y) as f32,
                    );
                    let hole_pt = s.px_to_pt(scroll.hole_px);
                    let on_bar = s.current_bars().is_some_and(|b| b.contains(local_pt));
                    let pass = hole_pt.contains(local_pt) && !on_bar;
                    panel.setIgnoresMouseEvents(pass);
                }
                true
            });
            if keep_going {
                Self::schedule_scroll_passthrough(seq);
            }
        });
    }

    fn finish_scroll(&mut self, output: Output) {
        let Some(sel) = self.selection else {
            self.finish_with(SnipOutcome::Cancel, true);
            return;
        };
        let stitched = self.scroll.as_mut().and_then(NativeScroll::finish);
        self.scroll = None;
        if let Some(panel) = &self.panel {
            panel.setIgnoresMouseEvents(false);
            panel.setOpaque(true);
            panel.setBackgroundColor(Some(&NSColor::blackColor()));
        }
        if output == Output::Cancel {
            self.finish_with(SnipOutcome::Cancel, true);
            return;
        }
        let image = stitched.unwrap_or_else(|| self.capture.crop(sel));
        let rect_px = Rect::from_min_size(sel.min, vec2(image.width() as f32, image.height() as f32));
        self.emit_output(output, image, rect_px);
    }

    fn apply_bar_action(&mut self, action: BarAction) {
        match action {
            BarAction::Tool(tool) => {
                self.commit_text();
                self.tool = (self.tool != Some(tool)).then_some(tool);
                self.selected_mark = None;
            }
            BarAction::Undo => {
                self.commit_text();
                self.marks.undo();
                self.selected_mark = None;
            }
            BarAction::Redo => {
                self.commit_text();
                self.marks.redo();
                self.selected_mark = None;
            }
            BarAction::AutoRedact => {
                self.commit_text();
                self.start_redact();
            }
            BarAction::Scroll => self.start_scroll(),
            BarAction::Output(output) => {
                if self.scroll.is_some() {
                    self.finish_scroll(output);
                } else {
                    self.execute_output(output);
                }
            }
            BarAction::Size(size) => {
                self.style.size = size;
                if let Some(input) = &mut self.text_input {
                    input.update_style(self.style.color, size.points(Tool::Text) * self.scale);
                }
            }
            BarAction::Ellipse(e) => self.style.ellipse = e,
            BarAction::Blur(b) => self.style.blur = b,
            BarAction::Color(color) => {
                self.style.color = color;
                if let Some(input) = &mut self.text_input {
                    input.update_style(color, input.size_px);
                }
            }
        }
    }

    fn execute_output(&mut self, output: Output) {
        if output == Output::Cancel {
            self.finish_with(SnipOutcome::Cancel, true);
            return;
        }
        self.commit_text();
        self.commit_mark();
        self.selected_mark = None;
        let rect_px = self.selection.unwrap_or_else(|| {
            self.pointer
                .and_then(|p| self.capture.window_at(p))
                .unwrap_or_else(|| self.bounds_px())
        });

        if let Some(editing) = self.editing.as_ref().filter(|_| self.marks.is_empty()) {
            crate::diagnostics::record_snip_export(false);
            let image = (*editing.image).clone();
            self.emit_output(output, image, rect_px);
            return;
        }
        if self.selection.is_some() && !self.marks.is_empty() {
            crate::diagnostics::record_snip_export(true);
            match self.renderer.export_annotated(
                rect_px,
                self.editing.as_ref().map(|e| e.rect_px),
                self.editing.as_ref().is_some_and(|e| e.has_alpha),
                self.marks.items(),
            ) {
                Ok(image) => self.emit_output(output, image, rect_px),
                Err(err) => {
                    tracing::warn!("CoreGraphics 离屏标注导出失败，回退无标注裁剪：{err:#}");
                    let image = self.capture.crop(rect_px);
                    self.emit_output(output, image, rect_px);
                }
            }
            return;
        }
        crate::diagnostics::record_snip_export(false);
        let image = self.capture.crop(rect_px);
        self.emit_output(output, image, rect_px);
    }

    fn emit_output(&mut self, output: Output, image: RgbaImage, rect_px: Rect) {
        let [fx, fy, _, _] = self.capture.display.frame;
        let scale = f64::from(self.scale.max(0.25));
        let outcome = match output {
            Output::Cancel => SnipOutcome::Cancel,
            Output::Copy => SnipOutcome::Copy(image),
            Output::Save => SnipOutcome::Save(image),
            Output::Ocr => SnipOutcome::Ocr(image),
            Output::Pin => {
                let frame = ScreenRect::new(
                    fx + f64::from(rect_px.min.x.floor()) / scale,
                    fy + f64::from(rect_px.min.y.floor()) / scale,
                    f64::from(rect_px.width().round().max(1.0)) / scale,
                    f64::from(rect_px.height().round().max(1.0)) / scale,
                );
                SnipOutcome::Pin {
                    image,
                    frame,
                    scale: self.scale,
                }
            }
        };
        let settle = !matches!(output, Output::Save | Output::Ocr);
        self.finish_with(outcome, settle);
    }

    fn finish_with(&mut self, outcome: SnipOutcome, settle: bool) {
        if self.closed || self.closing.is_some() {
            return;
        }
        self.commit_text();
        self.scroll = None;
        let edit_pin = self
            .editing
            .as_ref()
            .map(|e| (e.pin_id, !self.marks.is_empty()));

        if let Some(panel) = &self.panel {
            panel.setIgnoresMouseEvents(false);
        }

        if !settle {
            // 保存 / OCR：先同步记录 previous_app 供保存对话框结束后还焦点，并立即隐藏遮罩。
            if let Some(app) = self.previous_app.take() {
                floating::remember_previous_app(app);
            }
            self.force_teardown(false);
            if let Some(panel) = &self.panel {
                panel.orderOut(None);
            }
            self.shared.post_snip_finished(outcome, edit_pin);
            CURRENT.with(|slot| {
                if slot.borrow().as_ref().is_some_and(|s| s.seq == self.seq) {
                    slot.borrow_mut().take();
                }
            });
            ACTIVE.store(false, Ordering::Release);
            return;
        }

        // 先还焦点，保留静止截图片刻避免非活跃窗口外观闪一下。
        if let Some(app) = self.previous_app.as_ref().filter(|a| !a.isTerminated()) {
            app.activateWithOptions(NSApplicationActivationOptions::empty());
        }
        self.closing = Some(ClosingState {
            started: Instant::now(),
            restored: None,
        });
        self.redraw();
        self.shared.post_snip_finished(outcome, edit_pin);

        let seq = self.seq;
        Self::schedule_close_poll(seq);
    }

    fn schedule_close_poll(seq: u64) {
        schedule_main(POLL_MS, move || {
            let mut close_now = false;
            CURRENT.with(|slot| {
                let borrow = slot.borrow();
                let Some(session) = borrow.as_ref() else {
                    return;
                };
                if session.seq != seq {
                    return;
                }
                let mut s = session.state.borrow_mut();
                if s.closing.is_none() {
                    return;
                }
                let active_back = s
                    .previous_app
                    .as_ref()
                    .is_none_or(|a| a.isTerminated() || a.isActive());
                let Some(closing) = &mut s.closing else {
                    return;
                };
                if active_back && closing.restored.is_none() {
                    closing.restored = Some(Instant::now());
                }
                let settled = closing
                    .restored
                    .is_some_and(|t| t.elapsed() >= CLOSE_SETTLE);
                if settled || closing.started.elapsed() >= CLOSE_TIMEOUT {
                    close_now = true;
                }
            });
            if close_now {
                let taken = CURRENT.with(|slot| {
                    let is_same = slot.borrow().as_ref().is_some_and(|s| s.seq == seq);
                    if is_same {
                        slot.borrow_mut().take()
                    } else {
                        None
                    }
                });
                if let Some(session) = taken {
                    session.state.borrow_mut().force_teardown(false);
                    session.panel.orderOut(None);
                    ACTIVE.store(false, Ordering::Release);
                }
            } else {
                Self::schedule_close_poll(seq);
            }
        });
    }

    fn force_teardown(&mut self, _restore_focus: bool) {
        self.closed = true;
        self.text_input.take().map(TextInput::close);
        self.scroll = None;
        self.redact = None;
        self.draft = None;
        self.drag = None;
        if let Some(panel) = &self.panel {
            panel.setIgnoresMouseEvents(false);
        }
    }
}
