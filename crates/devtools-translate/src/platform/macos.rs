use crate::{
    HostServices, StorageClearKind, StorageCoordinator, TranslateEvent, TranslateSettings,
    WindowEvent,
};
use anyhow::{Context, Result};
use objc2::{
    define_class, msg_send, rc::Retained, runtime::ProtocolObject, DefinedClass, MainThreadMarker,
    MainThreadOnly,
};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSEvent, NSScreen, NSWindow, NSWindowButton,
    NSWindowDelegate, NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_foundation::{
    NSDate, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSProcessInfo, NSRect, NSSet,
    NSSize, NSString, NSUserDefaults, NSUUID,
};
use raw_window_handle::{
    AppKitWindowHandle, HandleError, HasWindowHandle, RawWindowHandle, WindowHandle,
};
use std::{cell::Cell, path::Path, ptr::NonNull, sync::Arc};

fn align_window_buttons(window: &NSWindow) {
    let center_y = window.frame().size.height - f64::from(crate::ipc::TITLEBAR_HEIGHT) / 2.0;
    for kind in [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ] {
        let Some(button) = window.standardWindowButton(kind) else {
            continue;
        };
        // 主线程持有 NSWindow；标准按钮及其父视图在本次布局期间保持存活。
        let Some(parent) = (unsafe { button.superview() }) else {
            continue;
        };
        let visual = button.convertRect_toView(button.bounds(), None);
        let delta = center_y - (visual.origin.y + visual.size.height / 2.0);
        let mut origin = button.frame().origin;
        origin.y += if parent.isFlipped() { -delta } else { delta };
        if origin.y >= 0.0
            && origin.y + button.frame().size.height <= parent.bounds().size.height
            && delta.abs() > 0.25
        {
            button.setFrameOrigin(origin);
        }
    }
}

pub fn availability() -> Result<()> {
    anyhow::ensure!(
        NSProcessInfo::processInfo()
            .operatingSystemVersion()
            .majorVersion
            >= 14,
        "网页翻译需要 macOS 14 或更新版本"
    );
    Ok(())
}

struct Callbacks {
    host: Arc<dyn HostServices>,
    module_generation: u64,
    generation: u64,
    resize: super::ResizeCallback,
}
impl Callbacks {
    fn post(&self, event: WindowEvent) {
        self.host.post_event(TranslateEvent::Window {
            module_generation: self.module_generation,
            generation: self.generation,
            event,
        });
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Callbacks]
    #[name = "DevToolsTranslateWindowDelegate"]
    struct Delegate;
    unsafe impl NSObjectProtocol for Delegate {}
    unsafe impl NSWindowDelegate for Delegate {
        #[unsafe(method(windowShouldClose:))]
        fn should_close(&self, _window: &NSWindow) -> bool {
            self.ivars().post(WindowEvent::Close);
            false
        }
        #[unsafe(method(windowDidResize:))]
        fn resized(&self, notification: &NSNotification) {
            if let Some(object) = notification.object() {
                if let Some(window) = object.downcast_ref::<NSWindow>() {
                    align_window_buttons(window);
                    if let Some(view) = window.contentView() {
                        let size = view.bounds().size;
                        (self.ivars().resize)([size.width, size.height]);
                    }
                }
            }
            self.ivars().post(WindowEvent::GeometryChanged);
        }
        #[unsafe(method(windowDidMove:))]
        fn moved(&self, _notification: &NSNotification) {
            self.ivars().post(WindowEvent::GeometryChanged);
        }
    }
);

pub(super) struct NativeWindow {
    window: Retained<NSWindow>,
    _delegate: Retained<Delegate>,
    drag_grab: Cell<Option<[f64; 2]>>,
}

impl NativeWindow {
    pub fn new(
        settings: &TranslateSettings,
        module_generation: u64,
        generation: u64,
        host: Arc<dyn HostServices>,
        resize: super::ResizeCallback,
    ) -> Result<Self> {
        availability()?;
        let mtm = MainThreadMarker::new().context("翻译窗口必须在主线程创建")?;
        let [width, height] = settings.window_size;
        let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, height));
        let style = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Miniaturizable
            | NSWindowStyleMask::Resizable
            | NSWindowStyleMask::FullSizeContentView;
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                rect,
                style,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe {
            window.setReleasedWhenClosed(false);
        }
        window.setTitle(&NSString::from_str("翻译 · DevTools Hub"));
        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        window.setTitlebarAppearsTransparent(true);
        window.setMovableByWindowBackground(false);
        window.setContentMinSize(NSSize::new(640.0, 460.0));
        let size = window.frame().size;
        let area = host.cursor_monitor();
        let position = settings.window_position.filter(|position| {
            use objc2_app_kit::NSScreen;
            NSScreen::screens(mtm).iter().any(|screen| {
                let frame = screen.visibleFrame();
                position[0] + size.width > frame.origin.x + 80.0
                    && position[0] < frame.origin.x + frame.size.width - 80.0
                    && position[1] + size.height > frame.origin.y + 80.0
                    && position[1] < frame.origin.y + frame.size.height - 80.0
            })
        });
        if let Some([x, y]) = position {
            window.setFrameOrigin(NSPoint::new(x, y));
        } else if let Some([x, y, width, height]) = area {
            window.setFrameOrigin(NSPoint::new(
                x + (width - size.width) / 2.0,
                y + (height - size.height) / 2.0,
            ));
        } else {
            window.center();
        }
        let delegate = Delegate::alloc(mtm).set_ivars(Callbacks {
            host,
            module_generation,
            generation,
            resize,
        });
        let delegate: Retained<Delegate> = unsafe { msg_send![super(delegate), init] };
        window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        let this = Self {
            window,
            _delegate: delegate,
            drag_grab: Cell::new(None),
        };
        this.set_pinned(settings.pinned);
        Ok(this)
    }
    pub fn show(&self) {
        NSApplication::sharedApplication(MainThreadMarker::new().unwrap()).activate();
        self.window.deminiaturize(None);
        self.window.makeKeyAndOrderFront(None);
        align_window_buttons(&self.window);
    }
    pub fn is_focused(&self) -> bool {
        !self.window.isMiniaturized()
            && self.window.isKeyWindow()
            && NSApplication::sharedApplication(MainThreadMarker::new().unwrap()).isActive()
    }
    pub fn hide(&self) {
        self.drag_grab.set(None);
        self.window.orderOut(None);
    }
    pub fn start_drag(&self, grab: [f64; 2]) -> bool {
        if NSEvent::pressedMouseButtons() & 1 == 0 || !self.window.isVisible() {
            return false;
        }
        self.drag_grab.set(Some(grab));
        self.poll_drag()
    }
    pub fn poll_drag(&self) -> bool {
        let Some([x, y]) = self.drag_grab.get() else {
            return false;
        };
        if NSEvent::pressedMouseButtons() & 1 == 0 || !self.window.isVisible() {
            self.drag_grab.set(None);
            return false;
        }
        let mouse = NSEvent::mouseLocation();
        let mtm = MainThreadMarker::new().unwrap();
        let screen = NSScreen::screens(mtm)
            .iter()
            .find(|screen| {
                let rect = screen.frame();
                mouse.x >= rect.origin.x
                    && mouse.x < rect.origin.x + rect.size.width
                    && mouse.y >= rect.origin.y
                    && mouse.y < rect.origin.y + rect.size.height
            })
            .or_else(|| self.window.screen());
        let scale = screen
            .as_ref()
            .map_or(self.window.backingScaleFactor(), |screen| {
                screen.backingScaleFactor()
            });
        let mut frame = self.window.frame();
        frame.origin = NSPoint::new(
            ((mouse.x - x) * scale).round() / scale,
            ((mouse.y + y - frame.size.height) * scale).round() / scale,
        );
        let frame = self
            .window
            .constrainFrameRect_toScreen(frame, screen.as_deref());
        if self.window.frame().origin != frame.origin {
            self.window.setFrameOrigin(frame.origin);
        }
        true
    }
    pub fn toggle_maximize(&self) {
        self.drag_grab.set(None);
        let action = NSUserDefaults::standardUserDefaults()
            .stringForKey(&NSString::from_str("AppleActionOnDoubleClick"))
            .map(|action| action.to_string());
        match action.as_deref() {
            Some("Minimize") => self.window.miniaturize(None),
            Some("None") => {}
            _ => self.window.performZoom(None),
        }
    }
    pub fn set_pinned(&self, pinned: bool) {
        self.window.setLevel(if pinned { 3 } else { 0 });
    }
    pub fn client_size(&self) -> [f64; 2] {
        let size = self.window.contentView().unwrap().bounds().size;
        [size.width, size.height]
    }
    pub fn geometry(&self) -> Option<([f64; 2], [f64; 2])> {
        let origin = self.window.frame().origin;
        Some((self.client_size(), [origin.x, origin.y]))
    }
    pub fn menu(&self, menu: &tray_icon::menu::Menu) {
        use tray_icon::menu::ContextMenu;
        let view = self.window.contentView().unwrap();
        unsafe {
            menu.show_context_menu_for_nsview(
                (&*view as *const objc2_app_kit::NSView).cast(),
                None,
            );
        }
    }
}
impl HasWindowHandle for NativeWindow {
    fn window_handle(&self) -> std::result::Result<WindowHandle<'_>, HandleError> {
        let view = self.window.contentView().ok_or(HandleError::Unavailable)?;
        let ptr = NonNull::from(&*view).cast();
        // window 保持 contentView 存活，借用句柄不超过 &self 生命周期。
        Ok(unsafe {
            WindowHandle::borrow_raw(RawWindowHandle::AppKit(AppKitWindowHandle::new(ptr)))
        })
    }
}
impl Drop for NativeWindow {
    fn drop(&mut self) {
        self.window.setDelegate(None);
        self.window.orderOut(None);
        self.window.close();
    }
}

pub(crate) fn clear_storage(
    dir: &Path,
    kind: StorageClearKind,
    module_generation: u64,
    storage: Arc<StorageCoordinator>,
    host: Arc<dyn HostServices>,
) -> Result<u64> {
    availability()?;
    let identifier = crate::data_store_identifier(dir)?;
    let mtm = MainThreadMarker::new().context("清理网页数据必须在主线程执行")?;
    let (id, _) = storage.begin()?;
    // WKWebsiteDataStore 的异步完成块持有协调器，模块禁用不会解除互斥。
    unsafe {
        let uuid = NSUUID::from_bytes(identifier);
        let store = objc2_web_kit::WKWebsiteDataStore::dataStoreForIdentifier(&uuid, mtm);
        let types = match kind {
            StorageClearKind::All => objc2_web_kit::WKWebsiteDataStore::allWebsiteDataTypes(mtm),
            StorageClearKind::Cache => NSSet::from_slice(&[
                objc2_web_kit::WKWebsiteDataTypeDiskCache,
                objc2_web_kit::WKWebsiteDataTypeMemoryCache,
                objc2_web_kit::WKWebsiteDataTypeFetchCache,
            ]),
        };
        let done = block2::RcBlock::new(move || {
            storage.finish(id, module_generation, kind, &host, None);
        });
        store.removeDataOfTypes_modifiedSince_completionHandler(
            &types,
            &NSDate::distantPast(),
            &done,
        );
    }
    Ok(id)
}
