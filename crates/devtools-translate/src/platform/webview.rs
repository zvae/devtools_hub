#[cfg(target_os = "macos")]
use super::macos::NativeWindow;
#[cfg(windows)]
use super::windows::NativeWindow;
use super::TranslateWindowHost;
use crate::{engines, ipc, HostServices, Request, TranslateEvent, TranslateSettings, WindowEvent};
use anyhow::{Context, Result};
use std::{cell::RefCell, collections::HashMap, path::Path, rc::Rc, sync::Arc};
use wry::{
    dpi::{LogicalPosition, LogicalSize},
    NewWindowResponse, Rect, WebContext, WebView, WebViewBuilder,
};

struct Tab {
    webview: WebView,
    url: String,
    request: Rc<RefCell<(String, Request)>>,
}

pub(super) struct Window {
    // 必须先销毁浏览器，再释放 context 和父窗口。
    tabs: HashMap<String, Tab>,
    toolbar: WebView,
    context: WebContext,
    native: NativeWindow,
    #[cfg(target_os = "macos")]
    identifier: [u8; 16],
    host: Arc<dyn HostServices>,
    module_generation: u64,
    generation: u64,
    toolbar_height: f64,
}

fn bounds(y: f64, width: f64, height: f64) -> Rect {
    Rect {
        position: LogicalPosition::new(0.0, y).into(),
        size: LogicalSize::new(width.max(1.0), height.max(1.0)).into(),
    }
}

impl Window {
    pub fn new(
        settings: &TranslateSettings,
        dir: &Path,
        module_generation: u64,
        generation: u64,
        host: Arc<dyn HostServices>,
    ) -> Result<Self> {
        let native = NativeWindow::new(settings, module_generation, generation, host.clone())?;
        let mut context = WebContext::new(Some(dir.join("webview/translate")));
        let [width, _] = native.client_size();
        let ipc_host = host.clone();
        // 顶栏单独构建：内存存储、禁止任何导航、没有外部资源和弹窗。
        let toolbar = WebViewBuilder::new_with_web_context(&mut context)
            .with_html(ipc::HTML)
            .with_incognito(true)
            .with_devtools(false)
            .with_focused(false)
            .with_bounds(bounds(0.0, width, 38.0))
            .with_navigation_handler(|url| url == "about:blank")
            .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
            .with_ipc_handler(move |request| {
                if request.uri().to_string() != "about:blank" {
                    return;
                }
                if let Some(message) = ipc::parse(request.body()) {
                    ipc_host.post_event(TranslateEvent::Window {
                        module_generation,
                        generation,
                        event: WindowEvent::Toolbar(message),
                    });
                }
            })
            .build_as_child(&native)
            .context("创建翻译顶栏失败；Windows 请确认已安装 Microsoft Edge WebView2 Runtime")?;
        #[cfg(windows)]
        super::windows::install_escape(&toolbar, module_generation, generation, host.clone())?;
        #[cfg(target_os = "macos")]
        let identifier = crate::data_store_identifier(dir)?;
        Ok(Self {
            tabs: HashMap::new(),
            toolbar,
            context,
            native,
            #[cfg(target_os = "macos")]
            identifier,
            host,
            module_generation,
            generation,
            toolbar_height: 38.0,
        })
    }
    fn content_bounds(&self) -> Rect {
        let [width, height] = self.native.client_size();
        bounds(self.toolbar_height, width, height - self.toolbar_height)
    }
    fn build_tab(&mut self, engine: &str, url: &str, request: Request) -> Result<Tab> {
        let module_generation = self.module_generation;
        let generation = self.generation;
        let link_host = self.host.clone();
        let load_host = self.host.clone();
        let engine_id = engine.to_string();
        let load_engine = engine.to_string();
        let current_request = Rc::new(RefCell::new((url.to_string(), request)));
        let callback_request = current_request.clone();
        let content_bounds = self.content_bounds();
        // 远程网页绝不注册 IPC handler 或宿主命令初始化脚本。
        let builder = WebViewBuilder::new_with_web_context(&mut self.context)
            .with_url(url)
            .with_bounds(content_bounds)
            .with_devtools(false)
            .with_on_page_load_handler(move |event, url| {
                let current = callback_request.borrow();
                if matches!(event, wry::PageLoadEvent::Finished) && current.0 == url {
                    load_host.post_event(TranslateEvent::Window {
                        module_generation,
                        generation,
                        event: WindowEvent::NavigateFinished {
                            engine_id: load_engine.clone(),
                            request: current.1,
                        },
                    });
                }
            })
            .with_navigation_handler(|url| engines::is_web_url(&url) || url == "about:blank")
            .with_new_window_req_handler(move |url, _| {
                link_host.post_event(TranslateEvent::Window {
                    module_generation,
                    generation,
                    event: WindowEvent::OpenLink {
                        engine_id: engine_id.clone(),
                        url,
                    },
                });
                NewWindowResponse::Deny
            });
        #[cfg(target_os = "macos")]
        let builder = {
            use wry::WebViewBuilderExtDarwin;
            builder.with_data_store_identifier(self.identifier)
        };
        let webview = builder
            .build_as_child(&self.native)
            .context("加载翻译引擎失败；请检查网络与 WebView2 Runtime")?;
        #[cfg(windows)]
        super::windows::install_escape(&webview, module_generation, generation, self.host.clone())?;
        Ok(Tab {
            webview,
            url: url.into(),
            request: current_request,
        })
    }
}

impl TranslateWindowHost for Window {
    fn show_or_focus(&mut self) {
        self.native.show();
    }
    fn hide(&mut self) {
        self.native.hide();
    }
    fn minimize(&mut self) {
        self.native.minimize();
    }
    fn set_pinned(&mut self, pinned: bool) {
        self.native.set_pinned(pinned);
    }
    fn ensure_tab(&mut self, engine: &str, url: &str, request: Request) -> Result<()> {
        if !self.tabs.contains_key(engine) {
            let tab = self.build_tab(engine, url, request)?;
            self.tabs.insert(engine.into(), tab);
        } else if request.text_revision.is_some() && self.tabs[engine].url != url {
            self.navigate(engine, url, request)?;
        }
        for (id, tab) in &self.tabs {
            tab.webview.set_visible(id == engine)?;
        }
        self.tabs[engine].webview.focus()?;
        Ok(())
    }
    fn navigate(&mut self, engine: &str, url: &str, request: Request) -> Result<()> {
        if let Some(tab) = self.tabs.get_mut(engine) {
            *tab.request.borrow_mut() = (url.into(), request);
            tab.webview.load_url(url)?;
            tab.url = url.into();
        }
        Ok(())
    }
    fn reload(&mut self, engine: &str) -> Result<()> {
        if let Some(tab) = self.tabs.get(engine) {
            tab.webview.reload()?;
        }
        Ok(())
    }
    fn current_url(&self, engine: &str) -> Option<String> {
        self.tabs.get(engine).and_then(|tab| tab.webview.url().ok())
    }
    fn retain_tabs(&mut self, engines: &[String]) {
        self.tabs.retain(|id, _| engines.contains(id));
    }
    fn sync_toolbar(
        &mut self,
        settings: &TranslateSettings,
        text: Option<&str>,
        notice: Option<&str>,
    ) -> Result<()> {
        self.toolbar_height = if text.is_some() { 76.0 } else { 38.0 };
        let tabs: Vec<_> = settings
            .enabled_engines
            .iter()
            .filter_map(|id| engines::engine(id))
            .map(|engine| serde_json::json!({"id":engine.id,"name":engine.name}))
            .collect();
        let state = serde_json::json!({"tabs":tabs,"active":settings.active_engine,"pinned":settings.pinned,"text":text.map(|text| text.chars().take(160).collect::<String>()),"notice":notice});
        self.toolbar
            .evaluate_script(&format!("window.render && window.render({state})"))?;
        self.resize()
    }
    fn resize(&mut self) -> Result<()> {
        let [width, _] = self.native.client_size();
        self.toolbar
            .set_bounds(bounds(0.0, width, self.toolbar_height))?;
        for tab in self.tabs.values() {
            tab.webview.set_bounds(self.content_bounds())?;
        }
        Ok(())
    }
    fn geometry(&self) -> Option<([f64; 2], [f64; 2])> {
        self.native.geometry()
    }
    fn engine_menu(
        &mut self,
        settings: &TranslateSettings,
        module_generation: u64,
        generation: u64,
    ) -> Result<()> {
        use tray_icon::menu::{CheckMenuItem, Menu};
        let menu = Menu::new();
        for engine in &engines::ENGINES {
            let checked = settings.enabled_engines.iter().any(|id| id == engine.id);
            menu.append(&CheckMenuItem::with_id(
                format!(
                    "translate-engine:{module_generation}:{generation}:{}",
                    engine.id
                ),
                engine.name,
                !checked || settings.enabled_engines.len() > 1,
                checked,
                None,
            ))?;
        }
        self.native.menu(&menu);
        Ok(())
    }
    #[cfg(windows)]
    fn clear_cache(
        &mut self,
        generation: u64,
        storage: Arc<crate::StorageCoordinator>,
        host: Arc<dyn HostServices>,
    ) -> Result<u64> {
        super::windows::clear_cache(
            &self
                .tabs
                .values()
                .next()
                .context("请先打开一个翻译引擎")?
                .webview,
            generation,
            storage,
            host,
        )
    }
}
