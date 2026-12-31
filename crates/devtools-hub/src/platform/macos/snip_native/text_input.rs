//! macOS 原生遮罩的文字标注输入框。
//!
//! 直接在 `NativeSnipView` 内挂载无边框透明 `NSTextView` 子类，
//! 天然支持中文 IME 组字与候选框精准定位（`hasMarkedText` 保护避免组字时误提交/误取消）。

use std::cell::RefCell;
use std::rc::Rc;

use egui::{pos2, vec2, Color32, Pos2, Rect};
use objc2::rc::Retained;
use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSColor, NSEvent, NSEventModifierFlags, NSFont, NSResponder, NSText, NSTextView, NSView};
use objc2_foundation::{NSObject, NSPoint, NSRect, NSSize};

use super::renderer::measure_text_wrapped;

const KEY_ESCAPE: u16 = 53;
const KEY_RETURN: u16 = 36;
const KEY_ENTER_NUMPAD: u16 = 76;

pub(super) type TextCallback = Box<dyn Fn(TextEvent)>;

pub(super) enum TextEvent {
    Changed,
    Commit,
}

struct Ivars {
    callback: RefCell<Option<TextCallback>>,
}

define_class!(
    #[unsafe(super(NSTextView, NSText, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Ivars]
    #[name = "DevToolsHubSnipTextView"]
    struct SnipTextView;

    impl SnipTextView {
        #[unsafe(method(didChangeText))]
        fn did_change_text(&self) {
            unsafe {
                let _: () = msg_send![super(self), didChangeText];
            }
            self.emit(TextEvent::Changed);
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let key_code = event.keyCode();
            let mods = event.modifierFlags();
            let has_marked: bool = unsafe { msg_send![self, hasMarkedText] };
            if !has_marked {
                let cmd = mods.contains(NSEventModifierFlags::Command);
                if key_code == KEY_ESCAPE
                    || (cmd && (key_code == KEY_RETURN || key_code == KEY_ENTER_NUMPAD))
                {
                    self.emit(TextEvent::Commit);
                    return;
                }
            }
            unsafe {
                let _: () = msg_send![super(self), keyDown: event];
            }
        }

        #[unsafe(method(resignFirstResponder))]
        fn resign_first_responder(&self) -> bool {
            let ok: bool = unsafe { msg_send![super(self), resignFirstResponder] };
            if ok {
                self.emit(TextEvent::Commit);
            }
            ok
        }
    }
);

impl SnipTextView {
    fn new(mtm: MainThreadMarker, frame: NSRect, callback: TextCallback) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(Ivars {
            callback: RefCell::new(Some(callback)),
        });
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    fn emit(&self, event: TextEvent) {
        if let Some(cb) = self.ivars().callback.borrow().as_ref() {
            cb(event);
        }
    }
}

/// 挂在 `NativeSnipView` 上的一枚无边框透明文字标注输入框。
pub(super) struct TextInput {
    view: Retained<SnipTextView>,
    /// 文字左上角（物理像素）。
    pub pos_px: Pos2,
    pub color: Color32,
    /// 字号（物理像素）。
    pub size_px: f32,
    /// 所在屏幕/选区的右边界（逻辑点）与缩放比。
    scale: f32,
    max_width_pt: f32,
    /// 防止 `removeFromSuperview` 触发 `resignFirstResponder` 递归提交。
    committing: Rc<RefCell<bool>>,
}

impl TextInput {
    pub(super) fn open(
        mtm: MainThreadMarker,
        parent: &NSView,
        pos_px: Pos2,
        area_px: Rect,
        color: Color32,
        size_px: f32,
        scale: f32,
        callback: TextCallback,
    ) -> Self {
        let scale = scale.max(0.25);
        let font_pt = (size_px / scale).max(6.0);
        let x_pt = pos_px.x / scale;
        let y_pt = pos_px.y / scale;
        let max_width_pt = (area_px.right() / scale - x_pt - 2.0).max(font_pt * 2.0);
        let init_w = (font_pt * 4.0).min(max_width_pt);
        let init_h = font_pt * 1.4;
        let frame = NSRect::new(
            NSPoint::new(f64::from(x_pt), f64::from(y_pt)),
            NSSize::new(f64::from(init_w), f64::from(init_h)),
        );

        let view = SnipTextView::new(mtm, frame, callback);
        view.setDrawsBackground(false);
        view.setRichText(false);
        view.setAllowsUndo(true);
        view.setTextContainerInset(NSSize::new(0.0, 0.0));
        // 去掉默认 5pt 的行内左右留白，确保提交前后文字位置 1:1 对齐。
        unsafe {
            let container: *mut objc2::runtime::AnyObject = msg_send![&*view, textContainer];
            if !container.is_null() {
                let _: () = msg_send![container, setLineFragmentPadding: 0.0f64];
                let _: () = msg_send![
                    container,
                    setContainerSize: NSSize::new(f64::from(max_width_pt), 10000.0)
                ];
                let _: () = msg_send![container, setWidthTracksTextView: false];
            }
            let _: () = msg_send![&*view, setHorizontallyResizable: false];
            let _: () = msg_send![&*view, setVerticallyResizable: true];
            let _: () = msg_send![&*view, setAutomaticQuoteSubstitutionEnabled: false];
            let _: () = msg_send![&*view, setAutomaticDashSubstitutionEnabled: false];
            let _: () = msg_send![&*view, setAutomaticTextReplacementEnabled: false];
        }

        let input = Self {
            view,
            pos_px,
            color,
            size_px,
            scale,
            max_width_pt,
            committing: Rc::new(RefCell::new(false)),
        };
        input.apply_style();
        parent.addSubview(&input.view);
        if let Some(win) = parent.window() {
            let _ = win.makeFirstResponder(Some(&input.view));
        }
        input
    }

    pub(super) fn update_style(&mut self, color: Color32, size_px: f32) {
        self.color = color;
        self.size_px = size_px;
        self.apply_style();
        self.sync_size();
    }

    fn apply_style(&self) {
        let font_pt = f64::from((self.size_px / self.scale).max(6.0));
        let font = NSFont::systemFontOfSize(font_pt);
        let [r, g, b, a] = self.color.to_srgba_unmultiplied();
        let ns_color = NSColor::colorWithSRGBRed_green_blue_alpha(
            f64::from(r) / 255.0,
            f64::from(g) / 255.0,
            f64::from(b) / 255.0,
            f64::from(a) / 255.0,
        );
        self.view.setFont(Some(&font));
        self.view.setTextColor(Some(&ns_color));
        self.view.setInsertionPointColor(Some(&ns_color));
    }

    pub(super) fn text(&self) -> String {
        self.view.string().to_string()
    }

    /// 返回当前输入框的物理像素包围盒（用于绘制虚线外框与命中判断）。
    pub(super) fn rect_px(&self) -> Rect {
        let f = self.view.frame();
        Rect::from_min_size(
            pos2(f.origin.x as f32 * self.scale, f.origin.y as f32 * self.scale),
            vec2(f.size.width as f32 * self.scale, f.size.height as f32 * self.scale),
        )
    }

    pub(super) fn sync_size(&self) {
        let text = self.text();
        let font_pt = (self.size_px / self.scale).max(6.0);
        let sample = if text.is_empty() { " " } else { &text };
        let measured = measure_text_wrapped(sample, font_pt, self.max_width_pt);
        let w = (measured.x + font_pt).clamp(font_pt * 2.0, self.max_width_pt);
        let h = measured.y.max(font_pt * 1.35);
        let f = self.view.frame();
        self.view.setFrame(NSRect::new(
            f.origin,
            NSSize::new(f64::from(w), f64::from(h)),
        ));
    }

    pub(super) fn wrap_width_px(&self) -> f32 {
        self.max_width_pt * self.scale
    }

    /// 移除子视图并返回最终文字（同时清空回调避免重入）。
    pub(super) fn close(self) -> String {
        *self.committing.borrow_mut() = true;
        *self.view.ivars().callback.borrow_mut() = None;
        let text = self.text();
        self.view.removeFromSuperview();
        text
    }
}
