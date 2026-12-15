//! 本地 HTTP 页面上的真实系统 WebView 适配测试，不访问外站或系统剪贴板。
//! cargo run -p devtools-translate --example adapter_smoke --offline
use devtools_translate::engines::{self, Engine};
#[path = "../src/adapters.rs"]
mod adapters;
use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};
use wry::{WebView, WebViewBuilder};

const TEXT: &str = "中文 & / # + \"; window.injection = true; //\nsecond line";

struct Smoke {
    view: WebView,
    base: String,
    loaded: Arc<AtomicBool>,
    tx: mpsc::Sender<bool>,
    rx: mpsc::Receiver<bool>,
    stage: u8,
    waiting: bool,
    started: Instant,
    done: Arc<AtomicBool>,
}
impl Smoke {
    fn engine(&self, id: &'static str) -> Engine<'_> {
        if let Some(engine) = engines::engine(id) {
            return *engine;
        }
        Engine {
            id,
            name: "fixture",
            home: &self.base,
        }
    }
    fn localize(&self, script: String, id: &str) -> String {
        // 仅测试用：把已验证默认网站脚本的来源改为本地夹具，产品路径不允许覆盖来源。
        let origin = url::Url::parse(engines::engine(id).unwrap().home)
            .unwrap()
            .origin()
            .ascii_serialization();
        let fixture = url::Url::parse(&self.base)
            .unwrap()
            .origin()
            .ascii_serialization();
        script.replace(
            &serde_json::to_string(&origin).unwrap(),
            &serde_json::to_string(&fixture).unwrap(),
        )
    }
    fn eval(&mut self, script: &str) {
        let tx = self.tx.clone();
        self.waiting = true;
        self.view
            .evaluate_script_with_callback(script, move |result| {
                let _ = tx.send(serde_json::from_str(&result).unwrap_or(false));
            })
            .unwrap();
    }
    fn fill(&mut self, id: &'static str, text: &str, verify: bool) {
        let script = adapters::fill_script(self.engine(id), text, verify).unwrap();
        self.eval(&self.localize(script, id));
    }
    fn navigate(&mut self, path: &str, stage: u8) {
        self.loaded.store(false, Ordering::SeqCst);
        self.view.load_url(&format!("{}{path}", self.base)).unwrap();
        self.stage = stage;
    }
}
impl eframe::App for Smoke {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        if self.done.load(Ordering::SeqCst) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        assert!(
            self.started.elapsed() < Duration::from_secs(20),
            "adapter smoke timed out at stage {}",
            self.stage
        );
        ctx.request_repaint_after(Duration::from_millis(20));
        if self.waiting {
            let Ok(result) = self.rx.try_recv() else {
                return;
            };
            self.waiting = false;
            match self.stage {
                0 | 1 | 3 | 4 | 5 | 6 | 8 | 9 | 12 | 13 | 14 | 15 => {
                    assert!(result, "adapter stage {}", self.stage)
                }
                2 | 10 | 11 | 16 => assert!(!result, "adapter stage {} must refuse", self.stage),
                7 if !result => {
                    return;
                } // SPA 延迟挂载，下一帧重试。
                7 => {}
                _ => unreachable!(),
            }
            match self.stage {
                0 => self.stage = 1,
                1 => self.stage = 2,
                2 => {
                    println!(
                        "PASS: textarea native setter, input events, JSON escaping, edit detection"
                    );
                    self.navigate("tencent", 3);
                }
                3 => self.stage = 4,
                4 => {
                    println!("PASS: React-style controlled input and source/output isolation");
                    self.navigate("youdao", 5);
                }
                5 => self.stage = 6,
                6 => {
                    println!("PASS: contenteditable input and verification");
                    self.navigate("delayed", 7);
                }
                7 => self.stage = 8,
                8 => {
                    println!("PASS: SPA delayed mount and retry");
                    self.navigate("hidden", 9);
                }
                9 => self.stage = 10,
                10 => {
                    println!("PASS: hidden-field avoidance and maxlength fallback");
                    self.navigate("login", 11);
                }
                11 => {
                    println!("PASS: login page refuses automatic text injection");
                    self.navigate("sogou", 12);
                }
                12 => self.stage = 13,
                13 => {
                    println!("PASS: compact styles can be added and removed; custom pages have no scripts");
                    assert!(adapters::fill_script(self.engine("custom-ab"), TEXT, false).is_none());
                    self.navigate("youdao-ai", 14);
                }
                14 => self.stage = 15,
                15 => self.stage = 16,
                16 => {
                    println!("PASS: current Youdao editor and origin restriction");
                    self.done.store(true, Ordering::SeqCst);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }
                _ => unreachable!(),
            }
        }
        if !self.loaded.load(Ordering::SeqCst) {
            return;
        }
        match self.stage {
            0 => self.fill("sogou", TEXT, false),
            1 => self.fill("sogou", TEXT, true),
            2 => {
                self.view.evaluate_script("document.querySelector('#trans-input').value='user edit'").unwrap();
                self.fill("sogou", TEXT, true);
            }
            3 => self.fill("tencent", TEXT, false),
            4 => self.eval("document.querySelector('textarea').dataset.input === 'yes' && document.querySelector('#output').value === 'keep' && !window.injection"),
            5 => self.fill("youdao", TEXT, false),
            6 => self.fill("youdao", TEXT, true),
            7 => self.fill("sogou", TEXT, false),
            8 => self.fill("sogou", TEXT, true),
            9 => self.fill("tencent", TEXT, false),
            10 => {
                self.view.evaluate_script("document.querySelectorAll('textarea')[1].maxLength=2").unwrap();
                self.fill("tencent", TEXT, false);
            }
            11 => self.fill("sogou", TEXT, false),
            12 => {
                let style = adapters::style_script(self.engine("sogou"), true).unwrap();
                self.view.evaluate_script(&self.localize(style, "sogou")).unwrap();
                self.eval("!!document.getElementById('devtools-translate-compact')");
            }
            13 => {
                let style = adapters::style_script(self.engine("sogou"), false).unwrap();
                self.view.evaluate_script(&self.localize(style, "sogou")).unwrap();
                self.eval("!document.getElementById('devtools-translate-compact')");
            }
            14 => self.fill("youdao", TEXT, false),
            15 => self.fill("youdao", TEXT, true),
            16 => {
                let script = adapters::fill_script(Engine { id: "youdao", name: "wrong origin", home: "https://fanyi.youdao.com/" }, TEXT, false).unwrap();
                self.eval(&script);
            }
            _ => unreachable!(),
        }
    }
    fn ui(&mut self, _: &mut egui::Ui, _: &mut eframe::Frame) {}
}

fn main() -> eframe::Result {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/", server.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in server.incoming() {
            let mut stream = stream.unwrap();
            let mut request = [0; 4096];
            let len = stream.read(&mut request).unwrap();
            let request = String::from_utf8_lossy(&request[..len]);
            let path = request.split_whitespace().nth(1).unwrap_or("/");
            let body = match path {
                "/youdao" => "<div id='js_fanyi_input' contenteditable='true' style='white-space:pre-wrap;width:400px;height:150px'></div>",
                "/youdao-ai" => "<div class='prompt-question-normal' contenteditable='true' style='white-space:pre-wrap;width:400px;height:150px'></div>",
                "/tencent" => r#"<div class='content-input input-left'><textarea></textarea></div><textarea id='output'>keep</textarea><script>const el=document.querySelector('textarea');let tracker='';const native=Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,'value');Object.defineProperty(el,'value',{get(){return native.get.call(this)},set(v){tracker=v;native.set.call(this,v)}});el.addEventListener('input',()=>{if(el.value!==tracker)el.dataset.input='yes'});</script>"#,
                "/hidden" => "<div class='content-input input-left'><textarea style='display:none'></textarea><textarea></textarea></div>",
                "/delayed" => "<script>setTimeout(()=>{const t=document.createElement('textarea');t.id='trans-input';document.body.appendChild(t)},250)</script>",
                _ => "<textarea id='trans-input'></textarea>",
            };
            let html = format!("<!doctype html><html><head><meta charset='utf-8'></head><body>{body}</body></html>");
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",html.len(),html).unwrap();
        }
    });
    let done = Arc::new(AtomicBool::new(false));
    let completed = done.clone();
    eframe::run_native(
        "Translate adapter smoke",
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_visible(false)
                .with_inner_size([500.0, 300.0]),
            ..Default::default()
        },
        Box::new(move |cc| {
            let loaded = Arc::new(AtomicBool::new(false));
            let callback_loaded = loaded.clone();
            let view = WebViewBuilder::new()
                .with_url(&format!("{base}sogou"))
                .with_bounds(wry::Rect {
                    position: wry::dpi::LogicalPosition::new(0, 0).into(),
                    size: wry::dpi::LogicalSize::new(500, 300).into(),
                })
                .with_on_page_load_handler(move |event, _| {
                    if matches!(event, wry::PageLoadEvent::Finished) {
                        callback_loaded.store(true, Ordering::SeqCst);
                    }
                })
                .build_as_child(cc)
                .unwrap();
            let (tx, rx) = mpsc::channel();
            Ok(Box::new(Smoke {
                view,
                base,
                loaded,
                tx,
                rx,
                stage: 0,
                waiting: false,
                started: Instant::now(),
                done,
            }))
        }),
    )?;
    assert!(
        completed.load(Ordering::SeqCst),
        "adapter smoke did not finish"
    );
    Ok(())
}
