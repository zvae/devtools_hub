use crate::{
    HostServices, StorageClearKind, StorageCoordinator, TranslateEvent, TranslateSettings,
    WindowEvent,
};
use anyhow::{Context, Result};
use objc2::{
    define_class, msg_send, rc::Retained, runtime::ProtocolObject, sel, DefinedClass,
    MainThreadMarker, MainThreadOnly,
};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSEvent, NSEventType, NSWindow, NSWindowDelegate,
    NSWindowStyleMask,
};
use objc2_foundation::{
    NSDate, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSProcessInfo, NSRect, NSSet,
    NSSize, NSString, NSUUID,
};
use raw_window_handle::{
    AppKitWindowHandle, HandleError, HasWindowHandle, RawWindowHandle, WindowHandle,
};
use std::{path::Path, ptr::NonNull, sync::Arc};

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
    #[unsafe(super(NSWindow))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Callbacks]
    #[name = "DevToolsTranslateWindow"]
    struct TranslateNSWindow;
    impl TranslateNSWindow {
        #[unsafe(method(sendEvent:))]
        fn send_event(&self, event: &NSEvent) {
            if event.r#type() == NSEventType::KeyDown && event.keyCode() == 53 {
                // Esc 先交给正在组词的输入法，避免取消候选词时关闭窗口。
                let composing = self.firstResponder().is_some_and(|responder| {
                    responder.respondsToSelector(sel!(hasMarkedText)) && unsafe { msg_send![&*responder, hasMarkedText] }
                });
                if !composing { self.ivars().post(WindowEvent::Close); return; }
            }
            unsafe { let _: () = msg_send![super(self), sendEvent: event]; }
        }
    }
);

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
        fn resized(&self, _notification: &NSNotification) {
            self.ivars().post(WindowEvent::GeometryChanged);
        }
        #[unsafe(method(windowDidMove:))]
        fn moved(&self, _notification: &NSNotification) {
            self.ivars().post(WindowEvent::GeometryChanged);
        }
    }
);

pub(super) struct NativeWindow {
    window: Retained<TranslateNSWindow>,
    _delegate: Retained<Delegate>,
}

impl NativeWindow {
    pub fn new(
        settings: &TranslateSettings,
        module_generation: u64,
        generation: u64,
        host: Arc<dyn HostServices>,
    ) -> Result<Self> {
        availability()?;
        let mtm = MainThreadMarker::new().context("翻译窗口必须在主线程创建")?;
        let [width, height] = settings.window_size;
        let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, height));
        let style = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Miniaturizable
            | NSWindowStyleMask::Resizable;
        let allocated = TranslateNSWindow::alloc(mtm).set_ivars(Callbacks {
            host: host.clone(),
            module_generation,
            generation,
        });
        let window: Retained<TranslateNSWindow> = unsafe {
            msg_send![super(allocated), initWithContentRect: rect, styleMask: style, backing: NSBackingStoreType::Buffered, defer: false]
        };
        unsafe {
            window.setReleasedWhenClosed(false);
        }
        window.setTitle(&NSString::from_str("翻译 · DevTools Hub"));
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
        });
        let delegate: Retained<Delegate> = unsafe { msg_send![super(delegate), init] };
        window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        let this = Self {
            window,
            _delegate: delegate,
        };
        this.set_pinned(settings.pinned);
        Ok(this)
    }
    pub fn show(&self) {
        NSApplication::sharedApplication(MainThreadMarker::new().unwrap()).activate();
        self.window.deminiaturize(None);
        self.window.makeKeyAndOrderFront(None);
    }
    pub fn hide(&self) {
        self.window.orderOut(None);
    }
    pub fn minimize(&self) {
        self.window.miniaturize(None);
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
