//! macOS 菜单栏应用冷启动与 Dock 策略切换后的原生窗口激活验证。
//! cargo run -p devtools-translate --example activation_smoke --offline
#[cfg(target_os = "macos")]
mod smoke {
    use devtools_translate::{HostServices, TranslateEvent, TranslateModule, TranslateSettings};
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSWorkspace};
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
        fn write_clipboard_text(&self, _: &str) -> anyhow::Result<()> {
            Ok(())
        }
        fn open_external_url(&self, _: &str) -> anyhow::Result<()> {
            Ok(())
        }
        fn on_window_visibility_changed(&self, visible: bool) {
            let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
            let policy = if visible {
                NSApplicationActivationPolicy::Regular
            } else {
                NSApplicationActivationPolicy::Accessory
            };
            if app.activationPolicy() != policy {
                assert!(app.setActivationPolicy(policy));
                if visible {
                    app.activate();
                }
            }
        }
        fn ensure_edit_menu(&self) {}
        fn cursor_monitor(&self) -> Option<[f64; 4]> {
            None
        }
    }
    struct Smoke {
        module: TranslateModule,
        host: Arc<Host>,
        _dir: tempfile::TempDir,
        stage: u8,
        since: Instant,
        done: Arc<AtomicBool>,
    }
    fn window_visible() -> bool {
        NSApplication::sharedApplication(MainThreadMarker::new().unwrap())
            .windows()
            .iter()
            .any(|window| window.title().to_string() == "翻译 · DevTools Hub" && window.isVisible())
    }
    impl eframe::App for Smoke {
        fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            if self.done.load(Ordering::SeqCst) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
            for event in self
                .host
                .events
                .lock()
                .unwrap()
                .drain(..)
                .collect::<Vec<_>>()
            {
                self.module.handle_event(event).unwrap();
            }
            self.module.poll();
            let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
            match self.stage {
                0 if self.since.elapsed() > Duration::from_millis(400) => {
                    assert_eq!(
                        app.activationPolicy(),
                        NSApplicationActivationPolicy::Accessory
                    );
                    println!(
                        "cold start: active={}, hidden={}, foreground={:?}",
                        app.isActive(),
                        app.isHidden(),
                        NSWorkspace::sharedWorkspace()
                            .frontmostApplication()
                            .map(|app| app.processIdentifier())
                    );
                    self.module.activate(None).unwrap();
                    self.stage = 1;
                    self.since = Instant::now();
                }
                1 | 3 | 7 => {
                    if self.module.is_focused() && window_visible() {
                        println!(
                            "PASS: stage {} became visible and focused after {} ms",
                            self.stage,
                            self.since.elapsed().as_millis()
                        );
                        assert_eq!(
                            app.activationPolicy(),
                            NSApplicationActivationPolicy::Regular
                        );
                        self.module.hide().unwrap();
                        self.stage += 1;
                        self.since = Instant::now();
                    } else if self.since.elapsed() > Duration::from_secs(3) {
                        panic!("stage {} failed: app active={}, hidden={}, window visible={}, module visible={}",self.stage,app.isActive(),app.isHidden(),window_visible(),self.module.is_visible());
                    }
                }
                2 if self.since.elapsed() > Duration::from_millis(200) => {
                    assert!(!window_visible());
                    self.module.activate(None).unwrap();
                    self.stage = 3;
                    self.since = Instant::now();
                }
                4 if self.since.elapsed() > Duration::from_millis(200) => {
                    self.module.activate(None).unwrap();
                    self.module.hide().unwrap();
                    self.stage = 5;
                    self.since = Instant::now();
                }
                5 if self.since.elapsed() > Duration::from_millis(400) => {
                    assert!(!window_visible(), "延迟激活不能重新打开已关闭的窗口");
                    println!("PASS: close cancels pending activation");
                    let mut config = self.module.settings().clone();
                    config.idle_seconds = 0;
                    self.module.update_settings(config).unwrap();
                    self.module.poll();
                    self.stage = 6;
                    self.since = Instant::now();
                }
                6 if self.since.elapsed() > Duration::from_millis(200) => {
                    assert!(!window_visible());
                    self.module.activate(None).unwrap();
                    self.stage = 7;
                    self.since = Instant::now();
                }
                8 => {
                    self.module.shutdown().unwrap();
                    self.done.store(true, Ordering::SeqCst);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                _ => {}
            }
            // 仅排测试阶段的截止检查；激活过程必须靠产品自身的 ROOT 唤醒推进。
            let wait = match self.stage {
                0 | 5 => Duration::from_millis(400),
                1 | 3 | 7 => Duration::from_secs(3),
                2 | 4 | 6 => Duration::from_millis(200),
                _ => Duration::ZERO,
            };
            ctx.request_repaint_after(wait.saturating_sub(self.since.elapsed()));
        }
        fn ui(&mut self, _: &mut egui::Ui, _: &mut eframe::Frame) {}
    }
    pub fn run() -> eframe::Result {
        let done = Arc::new(AtomicBool::new(false));
        let completed = done.clone();
        eframe::run_native(
            "Translation activation smoke",
            eframe::NativeOptions {
                viewport: egui::ViewportBuilder::default().with_visible(false),
                event_loop_builder: Some(Box::new(|builder| {
                    use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
                    builder
                        .with_activation_policy(ActivationPolicy::Accessory)
                        .with_activate_ignoring_other_apps(false);
                })),
                ..Default::default()
            },
            Box::new(move |cc| {
                let dir = tempfile::tempdir().unwrap();
                let mut config = TranslateSettings {
                    auto_fill: false,
                    ..Default::default()
                };
                let id = config
                    .save_website(None, "blank fixture", "http://127.0.0.1:9/")
                    .unwrap();
                config.active_engine = id.clone();
                config.enabled_engines = vec![id];
                config.save(dir.path()).unwrap();
                let host = Arc::new(Host {
                    ctx: cc.egui_ctx.clone(),
                    events: Mutex::new(VecDeque::new()),
                });
                let module =
                    TranslateModule::new(dir.path(), host.clone(), Arc::default()).unwrap();
                Ok(Box::new(Smoke {
                    module,
                    host,
                    _dir: dir,
                    stage: 0,
                    since: Instant::now(),
                    done,
                }))
            }),
        )?;
        assert!(completed.load(Ordering::SeqCst));
        Ok(())
    }
}
#[cfg(target_os = "macos")]
fn main() -> eframe::Result {
    smoke::run()
}
#[cfg(not(target_os = "macos"))]
fn main() {
    println!("activation_smoke requires macOS");
}
