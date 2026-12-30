//! macOS 浮动面板的原生窗口适配。
//!
//! 管理面板样式、层级、焦点、位置和隐藏面板的临时唤醒。
//! 涉及运行时类与 KVO 的处理顺序时，须同时检查窗口创建和销毁路径。

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use super::workspace;
pub use crate::platform::{Anchor, Backdrop, Placement};
use anyhow::{bail, Context, Result};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{define_class, msg_send, sel, AnyThread, ClassType, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationOptions, NSApplicationActivationPolicy,
    NSAutoresizingMaskOptions, NSEvent, NSGlassEffectView, NSGlassEffectViewStyle, NSImage,
    NSPanel, NSPopUpMenuWindowLevel, NSResponder, NSRunningApplication, NSScreen, NSView,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView,
    NSWindow, NSWindowCollectionBehavior, NSWindowOrderingMode, NSWindowStyleMask, NSWorkspace,
    NSWorkspaceIconCreationOptions,
};
use objc2_foundation::{NSData, NSObject, NSPoint, NSRect, NSSize, NSString};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

thread_local! {
    /// 面板窗口（eframe 创建的窗口，绑定后保存在这里，只在主线程访问）。
    static PANEL: RefCell<Option<Retained<NSWindow>>> = const { RefCell::new(None) };
    /// 拖动时鼠标相对窗口左下角的偏移；窗口事件继续由正常事件循环处理。
    static DRAG_OFFSET: RefCell<Option<NSPoint>> = const { RefCell::new(None) };
    /// 弹出面板前的前台应用，收起面板时把焦点还给它。
    static PREVIOUS_APP: RefCell<Option<Retained<NSRunningApplication>>> = const { RefCell::new(None) };
}

/// 面板是否已换成不激活应用的 `NSPanel`。转换失败时退回到激活本应用的旧做法。
static NONACTIVATING: AtomicBool = AtomicBool::new(false);

/// 面板是否是键盘窗口。面板不激活本应用，后台线程（中键监听、剪贴板监听）
/// 不能再用“本应用是否在前台”判断用户是否正在使用面板。
static PANEL_KEY: AtomicBool = AtomicBool::new(false);

define_class!(
    /// 面板窗口的类：绑定时把 winit 的 `WinitWindow` 实例换成这个类（两者都没有实例变量）。
    ///
    /// SAFETY: `NSPanel` 可以被继承；这里没有实例变量，也不需要 `Drop`。
    #[unsafe(super(NSPanel, NSWindow, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "DevToolsHubPanel"]
    struct HubPanel;

    impl HubPanel {
        /// 无边框窗口默认不能成为键盘窗口（winit 的 `WinitWindow` 同样覆盖了这个方法）。
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            true
        }

        /// 面板不做主窗口，与系统面板一致。
        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main_window(&self) -> bool {
            false
        }

        /// 记录面板成为 / 不再是键盘窗口（`is_active` 用）。
        #[unsafe(method(becomeKeyWindow))]
        fn become_key_window(&self) {
            PANEL_KEY.store(true, Ordering::Relaxed);
            // SAFETY: 调用父类的同名方法，无参数、无返回值。
            unsafe { msg_send![super(self), becomeKeyWindow] }
        }

        #[unsafe(method(resignKeyWindow))]
        fn resign_key_window(&self) {
            PANEL_KEY.store(false, Ordering::Relaxed);
            // SAFETY: 同上。
            unsafe { msg_send![super(self), resignKeyWindow] }
        }
    }
);

/// 面板是否是键盘窗口（用户正在面板里操作）。可以在任意线程调用。
pub fn is_key() -> bool {
    PANEL_KEY.load(Ordering::Relaxed)
}

/// 把 winit 创建的窗口换成 `NSPanel` 子类 `to` 并设为不激活应用的面板。返回是否成功。
/// 面板用 [`HubPanel`]，贴图窗口用 `floating` 模块里的类。
///
/// 换类的细节见 [`swap_class`]。
pub(super) fn make_nonactivating(window: &NSWindow, to: &AnyClass) -> bool {
    if !swap_class(window, to) {
        return false;
    }
    window.setStyleMask(window.styleMask() | NSWindowStyleMask::NonactivatingPanel);
    // 只有 init 时带上 NonactivatingPanel，AppKit 才会设置窗口的“阻止激活”属性；
    // 创建后再加这一位，样式里有了，点击面板却仍会激活本应用（实测 `_preventsActivation` 仍为 false）。
    // 没有公开 API，用 NSPanel 初始化时调用的私有方法补上；旧系统上没有这个方法时只能接受点击激活。
    let selector = sel!(_setPreventsActivation:);
    // SAFETY: 先确认方法存在；参数是 BOOL。
    unsafe {
        let responds: bool = msg_send![window, respondsToSelector: selector];
        if responds {
            let _: () = msg_send![window, _setPreventsActivation: true];
        } else {
            tracing::warn!("系统没有 _setPreventsActivation:，点击面板会激活本应用");
        }
    }
    true
}

/// 窗口原来的类（KVO 改写过 `-class`，返回的是原来的类，不是动态生成的 `NSKVONotifying_` 子类）。
/// 换类前记下它，窗口销毁前用 [`swap_class`] 换回去。
pub(super) fn original_class(window: &NSWindow) -> &'static AnyClass {
    // SAFETY: `-class` 没有参数，返回类对象。
    unsafe { msg_send![window, class] }
}

/// 把窗口实例的类换成 `to`（实例布局必须相同）。返回是否换成了。
///
/// winit 创建窗口时用 KVO 观察它的 `effectiveAppearance`（主题变化），KVO 会把实例的类换成动态生成的
/// `NSKVONotifying_WinitWindow`。直接换类会让这条登记失效：窗口销毁时 winit 移除观察者，
/// 系统抛出 `NSRangeException`（“is not registered as an observer”）导致崩溃，主题变化也收不到了。
/// 所以换类前先移除观察者，换类后按 winit 的参数重新登记（KVO 会基于新类再生成动态子类）。
///
/// 系统自己也会观察窗口（例如视图经由 `NSKVOForwarder` 观察 `_windowLayerContext`），这些登记没法移除再加回，
/// 是按原来的类记下的：换类后系统移除它们时同样会抛异常（日志里 “Cannot remove an observer … for the key path
/// "_windowLayerContext"”，异常展开时提前释放了 autorelease pool，随后报 “This pool has already been drained”）。
/// 所以会销毁的窗口（贴图）在销毁前要换回 [`original_class`]。
pub(super) fn swap_class(window: &NSWindow, to: &AnyClass) -> bool {
    let observer = appearance_observer(window);
    let key = NSString::from_str(APPEARANCE_KEY);
    if let Some(observer) = &observer {
        // SAFETY: `appearance_observer` 确认了 winit 的观察者已登记，移除不会抛异常。
        unsafe {
            let _: () = msg_send![window, removeObserver: &**observer, forKeyPath: &*key];
        }
    }
    let from = window.class();
    // 换类要求两个类的实例布局一致：都只有 NSWindow 的实例变量。
    let swapped = from.instance_size() == to.instance_size();
    if swapped {
        // SAFETY: 实例大小相同，WinitWindow 与这里的 NSPanel 子类都没有自己的实例变量；
        // 子类覆盖的方法保留了 WinitWindow 依赖的行为（可以成为键盘窗口）。
        unsafe { AnyObject::set_class(window, to) };
    } else {
        tracing::warn!(
            "无法把窗口换成 NSPanel：{} 实例大小 {}，{} 实例大小 {}",
            from.name().to_string_lossy(),
            from.instance_size(),
            to.name().to_string_lossy(),
            to.instance_size()
        );
    }
    if let Some(observer) = &observer {
        // SAFETY: 与 winit 登记时的参数相同（New | Old，context 为空）；winit 在窗口销毁时移除它。
        unsafe {
            let _: () = msg_send![
                window,
                addObserver: &**observer,
                forKeyPath: &*key,
                options: KVO_OPTIONS_NEW_OLD,
                context: std::ptr::null_mut::<std::ffi::c_void>()
            ];
        }
    }
    swapped
}

/// winit 观察的键（见 [`make_nonactivating`]）。
const APPEARANCE_KEY: &str = "effectiveAppearance";
/// `NSKeyValueObservingOptionNew | NSKeyValueObservingOptionOld`，与 winit 登记时的参数相同。
const KVO_OPTIONS_NEW_OLD: usize = 0x01 | 0x02;

/// winit 登记的 `effectiveAppearance` 观察者（就是窗口的 delegate）。
/// 只有窗口确实处在 KVO 观察之下（实例的类是 `NSKVONotifying_` 开头的动态子类）时才返回，
/// 避免移除一个没有登记的观察者而抛异常。
fn appearance_observer(window: &NSWindow) -> Option<Retained<AnyObject>> {
    // SAFETY: `object_getClass` 返回实例真正的类（`-class` 会被 KVO 改写成原来的类）。
    let class = unsafe { objc2::ffi::object_getClass((window as *const NSWindow).cast()) };
    // SAFETY: 类指针来自运行时，不为空时有效。
    let observed = unsafe { class.as_ref() }
        .is_some_and(|class| class.name().to_bytes().starts_with(b"NSKVONotifying_"));
    if !observed {
        return None;
    }
    // SAFETY: `delegate` 返回窗口的 delegate（winit 的 `WinitWindowDelegate`）或 nil。
    unsafe { msg_send![window, delegate] }
}

/// 窗口圆角半径，与 UI 中背景的圆角一致。
///
/// 与 PasteNow 一致：它的面板是标题栏透明的普通窗口（`Titled | FullSizeContentView`），
/// macOS 26 给这类窗口的圆角是 16pt（`NSWindow._cornerRadius`；带工具栏的窗口是 26pt）。
pub const CORNER_RADIUS: f64 = 16.0;

/// 绑定窗口时实际用上的背景材质。
static BACKDROP: OnceLock<Backdrop> = OnceLock::new();

/// 绑定 eframe 创建的窗口，并设置成浮动面板的行为。必须在主线程调用。
///
/// `start_hidden`：eframe 会在第一帧之后强制显示窗口，这里先把窗口设为全透明，
/// 之后由 [`finish_startup_hide`] 收起，避免启动时闪出一个面板。
pub fn attach(handle: &impl HasWindowHandle, start_hidden: bool) -> Result<()> {
    MainThreadMarker::new().context("必须在主线程绑定窗口")?;
    let RawWindowHandle::AppKit(raw) = handle.window_handle()?.as_raw() else {
        bail!("不是 AppKit 窗口");
    };
    // SAFETY: eframe 保证句柄在窗口存活期间有效，NSView 指针来自 winit。
    let view: &NSView = unsafe { raw.ns_view.cast().as_ref() };
    let window = view.window().context("视图不在窗口中")?;
    NONACTIVATING.store(
        make_nonactivating(&window, HubPanel::class()),
        Ordering::Relaxed,
    );
    // 出现在所有桌面（含全屏应用所在的桌面）之上，像系统面板一样。
    window.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::IgnoresCycle,
    );
    window.setLevel(NSPopUpMenuWindowLevel);
    // NSPanel 默认在应用失去激活时隐藏；面板本来就不激活应用，必须关掉。
    window.setHidesOnDeactivate(false);
    if start_hidden {
        window.setAlphaValue(0.0);
    }
    let mtm = MainThreadMarker::from(&*window);
    let backdrop = install_backdrop(mtm, &window);
    let _ = BACKDROP.set(backdrop);
    tracing::debug!(
        "已绑定面板窗口 #{}，背景材质：{backdrop:?}，不激活应用：{}",
        window.windowNumber(),
        NONACTIVATING.load(Ordering::Relaxed)
    );
    PANEL.with(|panel| *panel.borrow_mut() = Some(window));
    Ok(())
}

/// 在内容视图下方插入系统材质作为窗口背景：macOS 26 起是液态玻璃（`NSGlassEffectView`），
/// 更早的系统是 `NSVisualEffectView` 毛玻璃。
///
/// 不能替换 contentView（winit 依赖它），所以放在窗口框架视图里、位于内容视图之下；
/// 窗口本身是透明的，egui 只画半透明的底色，背后的材质就能透出来。
fn install_backdrop(mtm: MainThreadMarker, window: &NSWindow) -> Backdrop {
    let Some(content) = window.contentView() else {
        return Backdrop::Opaque;
    };
    // SAFETY: 只读取父视图引用。
    let Some(frame_view) = (unsafe { content.superview() }) else {
        return Backdrop::Opaque;
    };
    // 旧系统上没有这个类，直接 alloc 会因找不到类而 panic，先在运行时查一下。
    let (view, backdrop): (Retained<NSView>, _) = if AnyClass::get(c"NSGlassEffectView").is_some() {
        let glass =
            NSGlassEffectView::initWithFrame(NSGlassEffectView::alloc(mtm), content.frame());
        glass.setStyle(NSGlassEffectViewStyle::Regular);
        glass.setCornerRadius(CORNER_RADIUS);
        (Retained::into_super(glass), Backdrop::Glass)
    } else {
        let effect =
            NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), content.frame());
        effect.setMaterial(NSVisualEffectMaterial::Popover);
        effect.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        effect.setState(NSVisualEffectState::Active);
        effect.setWantsLayer(true);
        // SAFETY: setWantsLayer(true) 之后 layer 是 CALayer，这几个方法都存在
        // （`cornerCurve` 从 macOS 10.15 起才有，先确认）。
        unsafe {
            let layer: Option<Retained<AnyObject>> = msg_send![&*effect, layer];
            if let Some(layer) = layer {
                let _: () = msg_send![&*layer, setCornerRadius: CORNER_RADIUS];
                let _: () = msg_send![&*layer, setMasksToBounds: true];
                let curve = sel!(setCornerCurve:);
                let responds: bool = msg_send![&*layer, respondsToSelector: curve];
                if responds {
                    // `kCACornerCurveContinuous` 的值就是这个字符串。
                    let continuous = NSString::from_str("continuous");
                    let _: () = msg_send![&*layer, setCornerCurve: &*continuous];
                }
            }
        }
        (Retained::into_super(effect), Backdrop::Vibrancy)
    };
    view.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    frame_view.addSubview_positioned_relativeTo(&view, NSWindowOrderingMode::Below, Some(&content));
    set_window_corner_radius(window);
    window.invalidateShadow();
    backdrop
}

/// 告诉系统窗口的圆角。
///
/// macOS 26 给前台（key）窗口画的阴影和描边按窗口自己的圆角生成，不看窗口内容的形状；
/// 无边框窗口的这个值是系统默认的小圆角，面板在前台时四角外会露出一圈方形的阴影边。
/// 没有公开 API，用私有的 `_setCornerRadius:`，旧系统上没有这个方法时什么也不做。
fn set_window_corner_radius(window: &NSWindow) {
    let selector = sel!(_setCornerRadius:);
    // SAFETY: 先确认方法存在；参数是 CGFloat。
    unsafe {
        let responds: bool = msg_send![window, respondsToSelector: selector];
        if responds {
            let _: () = msg_send![window, _setCornerRadius: CORNER_RADIUS];
        }
    }
}

/// 收起启动时被 eframe 显示出来的（透明）窗口，并恢复不透明度。
pub fn finish_startup_hide() {
    with_panel(|_, window| {
        window.orderOut(None);
        window.setAlphaValue(1.0);
    });
}

/// 窗口背景用的是哪种材质（UI 据此决定底色的不透明度）。
pub fn backdrop() -> Backdrop {
    BACKDROP.get().copied().unwrap_or_default()
}

/// 在主线程上对已绑定的面板窗口执行 `f`；不在主线程或还没绑定时返回 `None`。
fn with_panel<R>(f: impl FnOnce(MainThreadMarker, &NSWindow) -> R) -> Option<R> {
    let mtm = MainThreadMarker::new()?;
    PANEL.with(|panel| panel.borrow().as_ref().map(|window| f(mtm, window)))
}

/// 面板是否正在显示且是键盘窗口（面板不激活本应用，不能看本应用是否在前台）。
pub fn is_active() -> bool {
    with_panel(|_, window| window.isVisible() && window.isKeyWindow()).unwrap_or(false)
}

/// 让面板重新成为键盘窗口，返回是否成功（面板没显示时失败）。
///
/// 系统的保存对话框关掉之后会把键盘焦点还给它前面的应用，面板跟着失去焦点，看上去就像被关掉了。
/// 这时代码里再让面板成为键盘窗口，用户就能接着用（面板本来就不激活本应用，不会抢前台应用）。
pub fn refocus() -> bool {
    with_panel(|_, window| {
        if !window.isVisible() {
            return false;
        }
        window.makeKeyAndOrderFront(None);
        window.orderFrontRegardless();
        window.isKeyWindow()
    })
    .unwrap_or(false)
}

/// 面板窗口是否可见（不论是否有焦点）。为截屏、贴图临时摆出的透明窗口不算（见 [`wake`]）。
pub fn is_visible() -> bool {
    !is_waking() && with_panel(|_, window| window.isVisible()).unwrap_or(false)
}

/// 面板是否正被 [`wake`] 临时摆在屏幕上。
static WAKING: AtomicBool = AtomicBool::new(false);

/// 让 eframe 运行一次界面：面板窗口隐藏时，eframe 只调用 `logic` 而不运行界面，
/// 也就不能创建新窗口（截屏遮罩、贴图都是 egui 的子视口，只能在界面里创建）。
/// 这里把面板以全透明、不接收鼠标的方式摆到屏幕上，下一帧照常运行界面；
/// 新窗口创建后由 [`finish_wake`] 收起（子视口可见时，即使面板隐藏 eframe 也会运行界面）。
pub fn wake() {
    with_panel(|_, window| {
        if window.isVisible() {
            return;
        }
        window.setAlphaValue(0.0);
        window.setIgnoresMouseEvents(true);
        window.orderFrontRegardless();
        WAKING.store(true, Ordering::Relaxed);
    });
}

/// 面板是否正被 [`wake`] 临时摆在屏幕上（这时不用绘制面板内容）。
pub fn is_waking() -> bool {
    WAKING.load(Ordering::Relaxed)
}

/// 收起 [`wake`] 摆出的透明窗口，恢复原来的状态。
pub fn finish_wake() {
    if !WAKING.swap(false, Ordering::Relaxed) {
        return;
    }
    with_panel(|_, window| {
        window.orderOut(None);
        window.setAlphaValue(1.0);
        window.setIgnoresMouseEvents(false);
    });
}

/// 从标题栏空白处开始拖动面板。返回 false 表示面板尚未绑定，由调用方交给 winit。
///
/// 不在 egui 的绘制回调里调用 `performWindowDragWithEvent:`：它会进入嵌套的原生事件循环，
/// 拖动期间 eframe 无法正常处理窗口更新和鼠标松开。这里只记下当前鼠标与窗口的偏移，
/// 与贴图窗口一样，在正常事件循环里移动窗口，避免拖动后留下变虚的画面或按住状态。
pub fn start_drag() -> bool {
    with_panel(|_, window| {
        if NSEvent::pressedMouseButtons() & 1 != 0 {
            let mouse = NSEvent::mouseLocation();
            let origin = window.frame().origin;
            DRAG_OFFSET.with(|offset| {
                *offset.borrow_mut() = Some(NSPoint::new(mouse.x - origin.x, mouse.y - origin.y));
            });
        }
    })
    .is_some()
}

/// 处理拖动中的移动和松开。返回本帧是否有拖动，宿主据此只在拖动期间安排后续帧。
pub fn update_drag() -> bool {
    let Some(offset) = DRAG_OFFSET.with(|offset| *offset.borrow()) else {
        return false;
    };
    let updated = with_panel(|mtm, window| {
        let mouse = NSEvent::mouseLocation();
        let screen = NSScreen::screens(mtm)
            .iter()
            .find(|screen| contains(screen.frame(), mouse))
            .or_else(|| window.screen());
        let scale = screen.as_ref().map_or_else(
            || window.backingScaleFactor(),
            |screen| screen.backingScaleFactor(),
        );
        let mut frame = window.frame();
        frame.origin = drag_origin(mouse, offset, scale);
        // 保留普通工具窗口不能拖到菜单栏上方的约束，贴图窗口则允许超出屏幕。
        let frame = window.constrainFrameRect_toScreen(frame, screen.as_deref());
        if window.frame().origin != frame.origin {
            window.setFrameOrigin(frame.origin);
        }
        window.isVisible() && NSEvent::pressedMouseButtons() & 1 != 0
    });
    if updated != Some(true) {
        DRAG_OFFSET.with(|offset| offset.borrow_mut().take());
    }
    true
}

/// 按当前显示器的物理像素对齐，避免窗口层在两个像素之间被插值采样。
fn drag_origin(mouse: NSPoint, offset: NSPoint, scale: f64) -> NSPoint {
    NSPoint::new(
        ((mouse.x - offset.x) * scale).round() / scale,
        ((mouse.y - offset.y) * scale).round() / scale,
    )
}

/// 显示面板并让它成为键盘窗口（不激活本应用）。`size` 是内容区大小（逻辑像素）：同一个窗口既用作剪贴板面板，
/// 也用作鼠标中键快捷面板和 JSON 编辑器，各自大小不同。
/// 窗口原本隐藏、或者大小有变化时，按 `anchor` 重新定位。
pub fn show(anchor: Anchor, size: [f32; 2]) -> bool {
    with_panel(|mtm, window| {
        // 正被临时摆在屏幕上（见 `wake`）的透明窗口按隐藏处理，重新定位。
        let waking = WAKING.swap(false, Ordering::Relaxed);
        if waking {
            window.setIgnoresMouseEvents(false);
        }
        let visible = window.isVisible() && !waking;
        // 面板不激活本应用，前台应用就是粘贴目标；面板固定显示时用户可能已经换了应用，每次都更新。
        if let Some(app) = workspace::frontmost_other_app() {
            PREVIOUS_APP.with(|prev| *prev.borrow_mut() = Some(app));
        }
        if resize(window, size) || !visible {
            match anchor {
                Anchor::Placement(placement) => position(mtm, window, placement),
                Anchor::StatusItem(_) => position_below_status_item(mtm, window),
            }
        }
        window.setAlphaValue(1.0);
        if !NONACTIVATING.load(Ordering::Relaxed) {
            #[allow(deprecated)]
            NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
        }
        window.makeKeyAndOrderFront(None);
        window.orderFrontRegardless();
        let frame = window.frame();
        tracing::debug!(
            "显示面板：{anchor:?} 原点 ({:.0}, {:.0}) 尺寸 {:.0}×{:.0}，之前的前台应用 {:?}",
            frame.origin.x,
            frame.origin.y,
            frame.size.width,
            frame.size.height,
            previous_app_name()
        );
    })
    .is_some()
}

/// 把内容区改成 `size`（逻辑像素），左上角不动。返回大小是否有变化。
fn resize(window: &NSWindow, size: [f32; 2]) -> bool {
    let frame = window.frame();
    let content = window.contentRectForFrameRect(frame);
    let (width, height) = (f64::from(size[0]), f64::from(size[1]));
    if (content.size.width - width).abs() < 0.5 && (content.size.height - height).abs() < 0.5 {
        return false;
    }
    let top = frame.origin.y + frame.size.height;
    window.setContentSize(NSSize::new(width, height));
    window.setFrameTopLeftPoint(NSPoint::new(frame.origin.x, top));
    true
}

/// 同步设置窗口的最小内容尺寸（逻辑像素）。
///
/// egui 的 `MinInnerSize` 命令要到帧末才应用，而 macOS 的 `setContentSize` 会按当前
/// `contentMinSize` 钳制尺寸；需要缩小窗口时必须先调用这里，再 [`set_size`]。
pub fn set_min_size(size: [f32; 2]) -> bool {
    with_panel(|_, window| {
        window.setContentMinSize(NSSize::new(f64::from(size[0]), f64::from(size[1])));
    })
    .is_some()
}

/// 只调整已显示面板的大小；若调整后超出当前屏幕可见区域，在同一次 `setFrame` 中拉回可视范围内。
pub fn set_size(size: [f32; 2]) -> bool {
    with_panel(|mtm, window| {
        if WAKING.load(Ordering::Relaxed) {
            resize(window, size);
        } else {
            resize_and_clamp(mtm, window, size);
        }
    })
    .is_some()
}

/// 原子调整内容区尺寸并确保窗口不超出所在屏幕可见区域（保持左上角，仅在溢出时回拉）。
fn resize_and_clamp(mtm: MainThreadMarker, window: &NSWindow, size: [f32; 2]) {
    let frame = window.frame();
    let min = window.contentMinSize();
    let width = f64::from(size[0]).max(min.width);
    let height = f64::from(size[1]).max(min.height);
    let new_size = window
        .frameRectForContentRect(NSRect::new(NSPoint::ZERO, NSSize::new(width, height)))
        .size;
    let top = frame.origin.y + frame.size.height;
    let screens: Vec<NSRect> = NSScreen::screens(mtm)
        .iter()
        .map(|s| s.visibleFrame())
        .collect();
    let origin = if let Some(vf) = frame_screen(&screens, frame) {
        clamped_top_left(frame.origin.x, top, new_size.width, new_size.height, vf)
    } else {
        NSPoint::new(frame.origin.x, top)
    };
    let next = NSRect::new(NSPoint::new(origin.x, origin.y - new_size.height), new_size);
    if (next.origin.x - frame.origin.x).abs() < 0.5
        && (next.origin.y - frame.origin.y).abs() < 0.5
        && (next.size.width - frame.size.width).abs() < 0.5
        && (next.size.height - frame.size.height).abs() < 0.5
    {
        return;
    }
    window.setFrame_display(next, true);
}

/// 隐藏面板；`restore_focus` 为 true 时确保弹出面板之前的前台应用拿回键盘焦点。
pub fn hide(restore_focus: bool) {
    DRAG_OFFSET.with(|offset| offset.borrow_mut().take());
    with_panel(|mtm, window| {
        window.orderOut(None);
        if WAKING.swap(false, Ordering::Relaxed) {
            window.setAlphaValue(1.0);
            window.setIgnoresMouseEvents(false);
        }
        PANEL_KEY.store(false, Ordering::Relaxed);
        let previous = PREVIOUS_APP.with(|prev| prev.borrow_mut().take());
        let app = NSApplication::sharedApplication(mtm);
        tracing::debug!(
            "隐藏面板，恢复焦点：{restore_focus}，本应用在前台：{}",
            app.isActive()
        );
        // 本应用没有被激活时，前台应用一直没变，面板收起后键盘焦点自动回到它。
        if !restore_focus || !app.isActive() {
            return;
        }
        match previous {
            Some(previous) if !previous.isTerminated() => {
                previous.activateWithOptions(NSApplicationActivationOptions::empty());
            }
            // 找不到之前的应用时，隐藏自身让系统激活下一个应用。
            _ => app.hide(None),
        }
    });
}

/// 在鼠标位置弹出原生右键菜单，菜单关闭后才返回；返回是否选中了菜单项。
pub fn popup_menu(menu: &tray_icon::menu::Menu) -> bool {
    // 先取出视图再弹出：菜单跟踪期间会继续绘制界面，不能一直借用着 PANEL。
    let Some(view) = with_panel(|_, window| window.contentView()).flatten() else {
        return false;
    };
    popup_menu_in(&view, menu)
}

/// 在鼠标位置、以 `view` 为依托弹出菜单，菜单关闭后才返回。
pub(super) fn popup_menu_in(view: &NSView, menu: &tray_icon::menu::Menu) -> bool {
    use tray_icon::menu::ContextMenu as _;
    // SAFETY: 调用方持有 view 的引用，菜单弹出期间一直有效。
    unsafe { menu.show_context_menu_for_nsview((view as *const NSView).cast(), None) }
}

/// 之前的前台应用名称（面板标题里显示“粘贴到 xxx”）。
pub fn previous_app_name() -> Option<String> {
    PREVIOUS_APP.with(|prev| {
        prev.borrow()
            .as_ref()
            .and_then(|app| app.localizedName())
            .map(|name| name.to_string())
    })
}

/// 按出现位置摆放窗口，并限制在鼠标所在屏幕的可见区域内；
/// “上次的位置”保持不动，只有窗口已不在任何屏幕上时才改到屏幕中央。
fn position(mtm: MainThreadMarker, window: &NSWindow, placement: Placement) {
    let frame = window.frame();
    let mouse = NSEvent::mouseLocation();
    let screen_frames: Vec<NSRect> = NSScreen::screens(mtm)
        .iter()
        .map(|screen| screen.visibleFrame())
        .collect();
    let Some(vf) = mouse_frame(&screen_frames, mouse) else {
        return;
    };

    let (x, top) = match placement {
        Placement::NearCursor => (mouse.x + 6.0, mouse.y - 6.0),
        Placement::ScreenCenter => (
            vf.origin.x + (vf.size.width - frame.size.width) / 2.0,
            vf.origin.y + (vf.size.height + frame.size.height) / 2.0 + vf.size.height * 0.08,
        ),
        Placement::LastPosition => {
            let visible_somewhere = screen_frames.iter().any(|vf| intersects(*vf, frame));
            if visible_somewhere {
                return;
            }
            return position(mtm, window, Placement::ScreenCenter);
        }
    };
    place_inside(window, frame, vf, x, top);
}

/// 鼠标所在的屏幕，找不到时用第一块屏幕。
fn mouse_frame(frames: &[NSRect], mouse: NSPoint) -> Option<NSRect> {
    frames
        .iter()
        .copied()
        .find(|vf| contains(*vf, mouse))
        .or_else(|| frames.first().copied())
}

/// 找到窗口所在的屏幕：优先包含窗口中心的屏幕，其次与窗口相交的屏幕，最后退回第一块。
fn frame_screen(frames: &[NSRect], frame: NSRect) -> Option<NSRect> {
    let center = NSPoint::new(
        frame.origin.x + frame.size.width / 2.0,
        frame.origin.y + frame.size.height / 2.0,
    );
    frames
        .iter()
        .copied()
        .find(|vf| contains(*vf, center))
        .or_else(|| frames.iter().copied().find(|vf| intersects(*vf, frame)))
        .or_else(|| frames.first().copied())
}

/// 把窗口左上角 `(x, top)` 限制在 `vf` 内（窗口比 `vf` 还大时贴左上角）。
fn clamped_top_left(x: f64, top: f64, width: f64, height: f64, vf: NSRect) -> NSPoint {
    let x = x.clamp(vf.origin.x, (vf.origin.x + vf.size.width - width).max(vf.origin.x));
    let min_top = (vf.origin.y + height).min(vf.origin.y + vf.size.height);
    let top = top.clamp(min_top, vf.origin.y + vf.size.height);
    NSPoint::new(x, top)
}

/// 把窗口左上角放到 `(x, top)`，并限制在 `vf` 内。
fn place_inside(window: &NSWindow, frame: NSRect, vf: NSRect, x: f64, top: f64) {
    window.setFrameTopLeftPoint(clamped_top_left(x, top, frame.size.width, frame.size.height, vf));
}

/// 贴在菜单栏图标正下方，左边缘与图标大致对齐（与 PasteNow 一致）。
fn position_below_status_item(mtm: MainThreadMarker, window: &NSWindow) {
    let app = NSApplication::sharedApplication(mtm);
    let status_frame = app
        .windows()
        .iter()
        .filter(|w| {
            w.class()
                .name()
                .to_bytes()
                .starts_with(b"NSStatusBarWindow")
        })
        .map(|w| w.frame())
        // 刚创建、尚未布局的状态栏窗口高度为 0，不能用来定位。
        .find(|frame| frame.size.height > 0.0 && frame.size.width > 0.0);
    // 找不到状态栏窗口时退回到鼠标位置（点击菜单栏图标时鼠标就在图标上）。
    let anchor = status_frame.unwrap_or_else(|| {
        let mouse = NSEvent::mouseLocation();
        NSRect::new(
            NSPoint::new(mouse.x - 12.0, mouse.y - 12.0),
            NSSize::new(24.0, 24.0),
        )
    });
    tracing::debug!(
        "状态栏图标位置：{:?}（{}）",
        (
            anchor.origin.x,
            anchor.origin.y,
            anchor.size.width,
            anchor.size.height
        ),
        if status_frame.is_some() {
            "NSStatusBarWindow"
        } else {
            "鼠标位置"
        }
    );
    let center = NSPoint::new(anchor.origin.x + anchor.size.width / 2.0, anchor.origin.y);
    let screens: Vec<NSRect> = NSScreen::screens(mtm)
        .iter()
        .map(|s| s.visibleFrame())
        .collect();
    let Some(vf) = screens
        .iter()
        .copied()
        .find(|vf| center.x >= vf.origin.x && center.x <= vf.origin.x + vf.size.width)
        .or_else(|| screens.first().copied())
    else {
        return;
    };
    let frame = window.frame();
    let x = (anchor.origin.x - 10.0).clamp(
        vf.origin.x + 4.0,
        (vf.origin.x + vf.size.width - frame.size.width - 4.0).max(vf.origin.x),
    );
    let top = (anchor.origin.y - 4.0)
        .min(vf.origin.y + vf.size.height - 4.0)
        .max(vf.origin.y + frame.size.height);
    window.setFrameTopLeftPoint(NSPoint::new(x, top));
}

/// 点是否在矩形内（含边界）。
fn contains(rect: NSRect, point: NSPoint) -> bool {
    point.x >= rect.origin.x
        && point.x <= rect.origin.x + rect.size.width
        && point.y >= rect.origin.y
        && point.y <= rect.origin.y + rect.size.height
}

/// 两个矩形是否相交。
fn intersects(a: NSRect, b: NSRect) -> bool {
    a.origin.x < b.origin.x + b.size.width
        && b.origin.x < a.origin.x + a.size.width
        && a.origin.y < b.origin.y + b.size.height
        && b.origin.y < a.origin.y + a.size.height
}

/// 激活本应用，让新建的搜索窗口成为键盘窗口。
///
/// 浮动 / 固定模式的应用仍是 Accessory（没有 Dock 图标），但搜索窗口是普通 `NSWindow`，
/// 需要应用成为前台才能接收键盘输入；普通模式在 `set_search_dock_visible` 里已经激活过。
pub fn activate_search_window() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    NSApplication::sharedApplication(mtm).activate();
}

/// 搜索页的窗口行为（§4.2：由宿主平台层实现）。
///
/// 面板本身就是 101 层级、并跟随共享窗口，这里不需要调整层级；宿主也没有全局绑定空格键，
/// 空格在搜索框里照常输入。保留这个入口，方便以后接入原生空格/焦点处理。
pub fn set_search_space_behavior(_searching: bool) {}

/// 搜索页普通窗口是否出现在 Dock。
///
/// 应用平时以 Accessory 运行（只在菜单栏常驻）；普通窗口打开时临时切到 Regular，
/// 这样窗口有 Dock 图标、可按 ⌘Tab 切换，关闭后恢复 Accessory。
pub fn set_search_dock_visible(visible: bool) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let policy = if visible {
        NSApplicationActivationPolicy::Regular
    } else {
        NSApplicationActivationPolicy::Accessory
    };
    if app.activationPolicy() != policy {
        if !app.setActivationPolicy(policy) {
            tracing::warn!("切换应用激活策略失败（Dock 图标）");
        } else if visible {
            // 普通窗口要像独立应用窗口一样成为前台；窗口本身随后由 eframe 创建。
            app.activate();
        }
    }
    if visible {
        // 切到 Regular 之后系统才会创建 Dock 图标：这时再设置，避免被应用包 / 可执行文件的
        // 默认图标覆盖。直接运行 target/debug 下的可执行文件时没有 .app 包，不设置就是通用的
        // “exec” 图标。
        set_application_icon(&app);
    }
}

/// 启动时先装好应用图标：Dock 图标可能在应用第一次成为前台前就按可执行文件生成。
pub fn install_application_icon() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    set_application_icon(&NSApplication::sharedApplication(mtm));
}

/// 设置 Dock / 应用切换器里的图标（只影响运行时，不写回 .app 包）。
fn set_application_icon(app: &NSApplication) {
    static ICON_BYTES: &[u8] = include_bytes!("../../../assets/AppIcon.icns");
    let data = NSData::with_bytes(ICON_BYTES);
    let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) else {
        tracing::warn!("无法解码应用图标 AppIcon.icns");
        return;
    };
    // SAFETY: 在主线程设置应用图标，image 在调用期间一直有效。
    unsafe { app.setApplicationIconImage(Some(&image)) };
    // 没有 .app 包时（`cargo run` / target 下的可执行文件），Dock 的通用图标来自可执行文件本身：
    // 把图标写到可执行文件上，正在运行的 Dock 图标也会立即更新；带 .app 包时用包里的图标即可。
    let bundled = std::env::current_exe()
        .map(|exe| exe.to_string_lossy().contains(".app/Contents/MacOS/"))
        .unwrap_or(false);
    if !bundled {
        if let Ok(exe) = std::env::current_exe() {
            let path = NSString::from_str(&exe.to_string_lossy());
            let workspace = NSWorkspace::sharedWorkspace();
            if !workspace.setIcon_forFile_options(
                Some(&image),
                &path,
                NSWorkspaceIconCreationOptions::empty(),
            ) {
                tracing::warn!("无法设置可执行文件图标（Dock 会显示通用图标）");
            }
        }
    }
}

#[cfg(test)]
mod drag_tests {
    use super::*;

    #[test]
    fn dragging_preserves_grab_point_on_both_sides_of_screen_origin() {
        let offset = NSPoint::new(80.0, 240.0);
        for (mouse, expected) in [
            (NSPoint::new(200.0, 500.0), NSPoint::new(120.0, 260.0)),
            (NSPoint::new(-350.0, 100.0), NSPoint::new(-430.0, -140.0)),
        ] {
            assert_eq!(drag_origin(mouse, offset, 1.0), expected);
            assert_eq!(drag_origin(mouse, offset, 2.0), expected);
        }
    }

    #[test]
    fn dragging_snaps_to_current_screen_pixels() {
        let mouse = NSPoint::new(100.3, -50.3);
        let offset = NSPoint::new(10.0, 20.0);
        assert_eq!(drag_origin(mouse, offset, 1.0), NSPoint::new(90.0, -70.0));
        assert_eq!(drag_origin(mouse, offset, 2.0), NSPoint::new(90.5, -70.5));
    }

    #[test]
    fn missing_window_cancels_drag_and_stops_requesting_frames() {
        let _guard = crate::platform::lock_system_ui_test();
        DRAG_OFFSET.with(|offset| *offset.borrow_mut() = Some(NSPoint::new(10.0, 20.0)));
        assert!(update_drag());
        assert!(!update_drag());
        assert!(DRAG_OFFSET.with(|offset| offset.borrow().is_none()));
    }

    #[test]
    fn resizing_near_edges_clamps_panel_inside_visible_frame() {
        let vf = NSRect::new(NSPoint::new(0.0, 40.0), NSSize::new(1440.0, 860.0));
        // 屏幕内切换尺寸：保持原左上角不动。
        assert_eq!(
            clamped_top_left(200.0, 700.0, 820.0, 640.0, vf),
            NSPoint::new(200.0, 700.0)
        );
        // 右下角切到更大的设置页：向右和向下都拉回可视区域。
        assert_eq!(
            clamped_top_left(1050.0, 600.0, 820.0, 640.0, vf),
            NSPoint::new(620.0, 680.0)
        );
        // 窗口比屏幕还大：贴左上角，不 panic。
        assert_eq!(
            clamped_top_left(100.0, 500.0, 2000.0, 1200.0, vf),
            NSPoint::new(0.0, 900.0)
        );
        // 多屏时优先选择包含窗口中心的屏幕。
        let second = NSRect::new(NSPoint::new(1440.0, 0.0), NSSize::new(1920.0, 1080.0));
        let on_second = NSRect::new(NSPoint::new(1500.0, 100.0), NSSize::new(400.0, 500.0));
        assert_eq!(frame_screen(&[vf, second], on_second), Some(second));
    }
}
