//! 使用临时隔离数据验证真实翻译站点；只发送固定的公开测试文本，不读取系统剪贴板。
//! 网络 / 登录 / 站点改版均可能导致失败，不作为离线 CI 检查。
//! cargo run -p devtools-translate --example live_fill_smoke --offline
use devtools_translate::{
    ipc::ToolbarMessage, HostServices, TranslateEvent, TranslateModule, TranslateSettings,
    WindowEvent,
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
    fn on_window_visibility_changed(&self, _: bool) {}
    fn ensure_edit_menu(&self) {}
    fn cursor_monitor(&self) -> Option<[f64; 4]> {
        None
    }
}
struct Smoke {
    module: TranslateModule,
    host: Arc<Host>,
    _dir: tempfile::TempDir,
    engine: usize,
    since: Instant,
    envelope: Option<(u64, u64)>,
    done: Arc<AtomicBool>,
    failures: Arc<Mutex<Vec<String>>>,
}
const ENGINES: [&str; 3] = ["youdao", "tencent", "sogou"];
#[cfg(target_os = "macos")]
fn inspect_fields() {
    use objc2::{runtime::AnyObject, MainThreadMarker};
    use objc2_app_kit::NSApplication;
    use objc2_foundation::{NSError, NSString};
    for window in NSApplication::sharedApplication(MainThreadMarker::new().unwrap()).windows() {
        if let Some(content) = window.contentView() {
            for child in content.subviews() {
                if let Some(view) = child.downcast_ref::<objc2_web_kit::WKWebView>() {
                    if unsafe { view.URL() }.is_some_and(|url| {
                        url.absoluteString()
                            .is_some_and(|url| url.to_string().contains("fanyi.youdao.com"))
                    }) {
                        let callback =
                            block2::RcBlock::new(|result: *mut AnyObject, _: *mut NSError| {
                                if !result.is_null() {
                                    let description: objc2::rc::Retained<NSString> =
                                        unsafe { objc2::msg_send![result, description] };
                                    println!("Youdao fields: {description}");
                                }
                            });
                        let script = NSString::from_str("JSON.stringify({url:location.href,fields:Array.from(document.querySelectorAll('textarea,[contenteditable]')).map(e=>({html:e.outerHTML.slice(0,1000),visible:!!e.getClientRects().length}))})");
                        unsafe {
                            view.evaluateJavaScript_completionHandler(&script, Some(&callback));
                        }
                    }
                }
            }
        }
    }
}
impl eframe::App for Smoke {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        if self.done.load(Ordering::SeqCst) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        let events: Vec<_> = self.host.events.lock().unwrap().drain(..).collect();
        for event in events {
            if let TranslateEvent::Window {
                module_generation,
                generation,
                ..
            } = &event
            {
                self.envelope = Some((*module_generation, *generation));
            }
            if let TranslateEvent::Window {
                event:
                    WindowEvent::ScriptFinished {
                        engine_id, filled, ..
                    },
                ..
            } = &event
            {
                println!("script {engine_id}: {filled}");
            }
            self.module.handle_event(event).unwrap();
        }
        self.module.poll();
        let success = self.module.pending_text().is_none();
        if success || self.since.elapsed() > Duration::from_secs(35) {
            if success {
                println!("PASS live: {} filled and confirmed", ENGINES[self.engine]);
            } else {
                println!("FAIL live: {} retained copy fallback", ENGINES[self.engine]);
                #[cfg(target_os = "macos")]
                inspect_fields();
                self.failures
                    .lock()
                    .unwrap()
                    .push(ENGINES[self.engine].into());
            }
            self.engine += 1;
            if self.engine == ENGINES.len() {
                self.module.shutdown().unwrap();
                self.done.store(true, Ordering::SeqCst);
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
            let (module_generation, generation) = self.envelope.unwrap();
            self.module
                .handle_event(TranslateEvent::Window {
                    module_generation,
                    generation,
                    event: WindowEvent::Toolbar(ToolbarMessage::Select {
                        engine_id: ENGINES[self.engine].into(),
                    }),
                })
                .unwrap();
            self.module
                .show(Some("Hello world. 这是自动填词测试。".into()))
                .unwrap();
            self.since = Instant::now();
        }
        ctx.request_repaint_after(Duration::from_millis(100));
    }
    fn ui(&mut self, _: &mut egui::Ui, _: &mut eframe::Frame) {}
}
fn main() -> eframe::Result {
    let done = Arc::new(AtomicBool::new(false));
    let completed = done.clone();
    let failures = Arc::new(Mutex::new(Vec::new()));
    let result = failures.clone();
    eframe::run_native(
        "Live translate fill smoke",
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default().with_visible(false),
            ..Default::default()
        },
        Box::new(move |cc| {
            let dir = tempfile::tempdir().unwrap();
            TranslateSettings::default().save(dir.path()).unwrap();
            let host = Arc::new(Host {
                ctx: cc.egui_ctx.clone(),
                events: Mutex::new(VecDeque::new()),
            });
            let mut module =
                TranslateModule::new(dir.path(), host.clone(), Arc::default()).unwrap();
            module
                .show(Some("Hello world. 这是自动填词测试。".into()))
                .unwrap();
            Ok(Box::new(Smoke {
                module,
                host,
                _dir: dir,
                engine: 0,
                since: Instant::now(),
                envelope: None,
                done,
                failures,
            }))
        }),
    )?;
    assert!(completed.load(Ordering::SeqCst));
    let failures = result.lock().unwrap();
    assert!(failures.is_empty(), "live engines failed: {failures:?}");
    Ok(())
}
