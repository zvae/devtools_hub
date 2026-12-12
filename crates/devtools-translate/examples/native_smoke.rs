//! 主线程真实 WebView 冒烟检查；不会写系统剪贴板或使用已有登录数据。
//! cargo run -p devtools-translate --example native_smoke
use devtools_translate::{
    ipc::ToolbarMessage, HostServices, StorageClearKind, StorageCoordinator, TranslateEvent,
    TranslateModule, TranslateSettings, WindowEvent,
};
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

struct Host {
    ctx: egui::Context,
    events: Mutex<VecDeque<TranslateEvent>>,
    copied: Mutex<String>,
}
impl HostServices for Host {
    fn post_event(&self, event: TranslateEvent) {
        self.events.lock().unwrap().push_back(event);
        self.ctx.request_repaint_of(egui::ViewportId::ROOT);
    }
    fn request_repaint_after(&self, delay: Duration) {
        self.ctx
            .request_repaint_after_for(delay, egui::ViewportId::ROOT);
    }
    fn write_clipboard_text(&self, text: &str) -> anyhow::Result<()> {
        *self.copied.lock().unwrap() = text.into();
        Ok(())
    }
    fn open_external_url(&self, _: &str) -> anyhow::Result<()> {
        Ok(())
    }
    fn on_window_visibility_changed(&self, _: bool) {}
    fn ensure_edit_menu(&self) {}
    fn cursor_monitor(&self) -> Option<[f64; 4]> {
        None
    }
}

struct Smoke {
    module: TranslateModule,
    storage: Arc<StorageCoordinator>,
    host: Arc<Host>,
    dir: tempfile::TempDir,
    stage: u8,
    started: Instant,
    first_generation: Option<u64>,
    done: Arc<AtomicBool>,
}
const TEXT: &str = "Hello 世界 & + / #\ntranslation smoke test";

#[cfg(target_os = "macos")]
fn verify_native_resize() {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;
    use objc2_foundation::NSSize;
    let windows = NSApplication::sharedApplication(MainThreadMarker::new().unwrap()).windows();
    let window = windows
        .iter()
        .find(|window| window.title().to_string() == "翻译 · DevTools Hub")
        .unwrap();
    assert!(window
        .styleMask()
        .contains(objc2_app_kit::NSWindowStyleMask::FullSizeContentView));
    assert_eq!(
        window.titleVisibility(),
        objc2_app_kit::NSWindowTitleVisibility::Hidden
    );
    for (width, height) in [(1000.0, 720.0), (800.0, 600.0)] {
        window.setContentSize(NSSize::new(width, height));
        // 不推进 ROOT、不消费 GeometryChanged，直接观察原生回调返回后的真实视图。
        let view = window.contentView().unwrap();
        assert!(
            (view.bounds().size.height - window.frame().size.height).abs() < 1.0,
            "网页内容必须覆盖原生标题栏，不留第二行标题"
        );
        for kind in [
            objc2_app_kit::NSWindowButton::CloseButton,
            objc2_app_kit::NSWindowButton::MiniaturizeButton,
            objc2_app_kit::NSWindowButton::ZoomButton,
        ] {
            let button = window.standardWindowButton(kind).unwrap();
            assert!(!button.isHidden());
            let root = unsafe { view.superview() }.unwrap();
            let point = button.convertPoint_toView(
                objc2_foundation::NSPoint::new(
                    button.bounds().size.width / 2.0,
                    button.bounds().size.height / 2.0,
                ),
                None,
            );
            let hit = root.hitTest(point).expect("原生窗口按钮必须可点击");
            assert!(hit.isDescendantOf(&button), "WebView 不能遮挡原生窗口按钮");
        }
        let children = view.subviews();
        let toolbar = children
            .iter()
            .find(|child| (child.frame().size.height - 78.0).abs() < 1.0)
            .unwrap();
        let root = unsafe { view.superview() }.unwrap();
        for x in [120.0, width - 24.0] {
            let hit = root
                .hitTest(objc2_foundation::NSPoint::new(x, height - 20.0))
                .unwrap();
            assert!(hit.isDescendantOf(&toolbar), "标题栏不能挡住标签或设置操作");
        }
        let mut count = 0;
        for child in children
            .iter()
            .filter(|child| child.downcast_ref::<objc2_web_kit::WKWebView>().is_some())
        {
            let frame = child.frame();
            assert!((frame.size.width - width).abs() < 1.0);
            assert!(
                (frame.size.height - 78.0).abs() < 1.0
                    || (frame.size.height - (height - 78.0)).abs() < 1.0
            );
            count += 1;
        }
        assert_eq!(count, 3, "顶栏、活动标签、隐藏标签都要同步缩放");
    }
    println!("PASS: real native resize updates all WebViews before ROOT event processing");
}
impl eframe::App for Smoke {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        assert!(
            self.started.elapsed() < Duration::from_secs(45),
            "native smoke timed out at stage {}",
            self.stage
        );
        let events: Vec<_> = self.host.events.lock().unwrap().drain(..).collect();
        for event in events {
            if let TranslateEvent::Window {
                module_generation,
                generation,
                event: WindowEvent::Toolbar(ToolbarMessage::Ready),
            } = event.clone()
            {
                self.module.handle_event(event.clone()).unwrap();
                if self.stage == 0 {
                    self.first_generation = Some(generation);
                    assert_eq!(self.module.pending_text().unwrap().text, TEXT);
                    for message in [
                        ToolbarMessage::Select {
                            engine_id: "youdao".into(),
                        },
                        ToolbarMessage::CopyText,
                    ] {
                        self.module
                            .handle_event(TranslateEvent::Window {
                                module_generation,
                                generation,
                                event: WindowEvent::Toolbar(message),
                            })
                            .unwrap();
                    }
                    assert_eq!(*self.host.copied.lock().unwrap(), TEXT);
                    #[cfg(target_os = "macos")]
                    verify_native_resize();
                    for engine in ["youdao", "youdao", "bing"] {
                        self.module
                            .handle_event(TranslateEvent::Window {
                                module_generation,
                                generation,
                                event: WindowEvent::Toolbar(ToolbarMessage::CloseTab {
                                    engine_id: engine.into(),
                                }),
                            })
                            .unwrap();
                    }
                    assert_eq!(self.module.settings().enabled_engines, ["bing"]);
                    assert_eq!(self.module.settings().active_engine, "bing");
                    #[cfg(target_os = "macos")]
                    {
                        let windows = objc2_app_kit::NSApplication::sharedApplication(
                            objc2::MainThreadMarker::new().unwrap(),
                        )
                        .windows();
                        let window = windows
                            .iter()
                            .find(|window| window.title().to_string() == "翻译 · DevTools Hub")
                            .unwrap();
                        let views = window.contentView().unwrap().subviews();
                        assert_eq!(
                            views
                                .iter()
                                .filter(|view| view
                                    .downcast_ref::<objc2_web_kit::WKWebView>()
                                    .is_some())
                                .count(),
                            2,
                            "关闭标签应释放其 WebView，保留顶栏和最后一页"
                        );
                    }
                    println!("PASS: closing a tab releases its WebView and protects the last tab");
                    self.module.hide().unwrap();
                    self.module.poll();
                    assert!(self.module.pending_text().is_none());
                    self.module.show(Some(TEXT.into())).unwrap();
                    self.stage = 1;
                    println!("PASS: local toolbar IPC, lazy second engine, copy fallback, hidden recycling");
                } else if self.stage == 1 {
                    assert_ne!(self.first_generation, Some(generation));
                    self.module.clear_storage(StorageClearKind::Cache).unwrap();
                    assert!(self.module.is_visible(), "清缓存保留已打开窗口");
                    assert!(self.storage.is_busy());
                    // 模拟禁用再启用：旧数据任务仍在宿主持有的协调器中。
                    self.module.shutdown().unwrap();
                    self.module = TranslateModule::new(
                        self.dir.path(),
                        self.host.clone(),
                        self.storage.clone(),
                    )
                    .unwrap();
                    assert!(self.module.show(None).is_err());
                    self.stage = 2;
                    println!("PASS: re-created native window and reset exclusion across module replacement");
                }
            } else {
                self.module.handle_event(event).unwrap();
            }
        }
        if self.stage == 2 && !self.storage.is_busy() {
            assert!(self.storage.message().unwrap().contains("缓存已清除"));
            self.module.clear_storage(StorageClearKind::All).unwrap();
            self.stage = 3;
        }
        if self.stage == 3 && !self.storage.is_busy() {
            assert!(self.storage.message().unwrap().contains("已重置"));
            self.module.shutdown().unwrap();
            self.storage
                .shutdown(Instant::now() + Duration::from_secs(1));
            println!("PASS: cache clear, full storage reset, completion while all egui windows hidden, shutdown");
            self.done.store(true, Ordering::Release);
            self.stage = 4;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ctx.request_repaint_after(Duration::from_millis(50));
    }
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        ui.ctx()
            .send_viewport_cmd(egui::ViewportCommand::Visible(false));
    }
}

fn main() -> Result<(), eframe::Error> {
    let done = Arc::new(AtomicBool::new(false));
    let app_done = done.clone();
    eframe::run_native(
        "Translation native smoke",
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default().with_visible(false),
            ..Default::default()
        },
        Box::new(move |cc| {
            let dir = tempfile::tempdir()?;
            let settings = TranslateSettings {
                enabled_engines: vec!["bing".into(), "youdao".into()],
                active_engine: "bing".into(),
                idle_seconds: 0,
                auto_fill: false, // 布局和清理验证不依赖外站填词完成的时序。
                ..Default::default()
            };
            settings.save(dir.path())?;
            let host = Arc::new(Host {
                ctx: cc.egui_ctx.clone(),
                events: Mutex::default(),
                copied: Mutex::default(),
            });
            let storage = Arc::new(StorageCoordinator::default());
            let mut module = TranslateModule::new(dir.path(), host.clone(), storage.clone())?;
            module.show(Some(TEXT.into()))?;
            Ok(Box::new(Smoke {
                module,
                storage,
                host,
                dir,
                stage: 0,
                started: Instant::now(),
                first_generation: None,
                done: app_done,
            }))
        }),
    )?;
    assert!(
        done.load(Ordering::Acquire),
        "native smoke did not complete"
    );
    Ok(())
}
