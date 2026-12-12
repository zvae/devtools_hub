#[cfg(target_os = "macos")]
use super::macos::NativeWindow;
#[cfg(windows)]
use super::windows::NativeWindow;
use super::{
    layout::{Bounds, Layout, Surface},
    TranslateWindowHost,
};
use crate::state::TabNavigation;
use crate::{engines, ipc, HostServices, Request, TranslateEvent, TranslateSettings, WindowEvent};
use anyhow::{Context, Result};
use std::{
    cell::RefCell,
    collections::HashMap,
    path::Path,
    rc::Rc,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};
use wry::{
    dpi::{LogicalPosition, LogicalSize},
    NewWindowResponse, Rect, WebContext, WebView, WebViewBuilder,
};

struct Tab {
    webview: Rc<WebView>,
    navigation: Rc<RefCell<TabNavigation>>,
    document: Arc<AtomicU64>,
}

pub(super) struct Window {
    // 必须先销毁浏览器，再释放 context 和父窗口。
    tabs: HashMap<String, Tab>,
    toolbar: Rc<WebView>,
    #[cfg(windows)]
    _toolbar_surface: Rc<ToolbarSurface>,
    #[cfg(windows)]
    cache_view: Option<Rc<WebView>>,
    context: WebContext,
    native: Rc<NativeWindow>,
    #[cfg(target_os = "macos")]
    identifier: [u8; 16],
    host: Arc<dyn HostServices>,
    module_generation: u64,
    generation: u64,
    layout: Rc<Layout>,
    active_engine: Option<String>,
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
        let layout = Rc::new(Layout::default());
        let callback_layout = layout.clone();
        let resize = Rc::new(move |size| {
            if let Err(error) = callback_layout.apply(size) {
                tracing::warn!("同步调整翻译网页尺寸失败：{error:#}");
            }
        });
        let native = Rc::new(NativeWindow::new(
            settings,
            module_generation,
            generation,
            host.clone(),
            resize,
        )?);
        let mut context = WebContext::new(Some(dir.join("webview/translate")));
        let [width, _] = native.client_size();
        let ipc_host = host.clone();
        #[cfg(windows)]
        let theme_window = Rc::downgrade(&native);
        // 顶栏单独构建：内存存储、禁止外部导航、没有外部资源和弹窗。
        let toolbar = WebViewBuilder::new_with_web_context(&mut context)
            .with_html(ipc::HTML)
            .with_incognito(true)
            .with_devtools(false)
            .with_focused(false)
            .with_accept_first_mouse(true)
            .with_bounds(bounds(0.0, width, f64::from(ipc::TITLEBAR_HEIGHT)))
            .with_navigation_handler(|url| ipc::toolbar_navigation_allowed(&url))
            .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
            .with_ipc_handler(move |request| {
                if request.uri().to_string() != "about:blank" {
                    return;
                }
                if let Some(message) = ipc::parse(request.body()) {
                    #[cfg(windows)]
                    if let ipc::ToolbarMessage::Theme { background } = message {
                        if let Some(native) = theme_window.upgrade() {
                            native.set_theme(background);
                        }
                        return;
                    }
                    ipc_host.post_event(TranslateEvent::Window {
                        module_generation,
                        generation,
                        event: WindowEvent::Toolbar(message),
                    });
                }
            })
            .build_as_child(&*native)
            .context("创建翻译顶栏失败；Windows 请确认已安装 Microsoft Edge WebView2 Runtime")?;
        let toolbar = Rc::new(toolbar);
        #[cfg(windows)]
        let toolbar_surface = Rc::new(ToolbarSurface {
            view: toolbar.clone(),
            native: native.clone(),
        });
        #[cfg(windows)]
        layout.attach(&toolbar_surface, true);
        #[cfg(not(windows))]
        layout.attach(&toolbar, true);
        #[cfg(target_os = "macos")]
        let identifier = crate::data_store_identifier(dir)?;
        Ok(Self {
            tabs: HashMap::new(),
            toolbar,
            #[cfg(windows)]
            _toolbar_surface: toolbar_surface,
            #[cfg(windows)]
            cache_view: None,
            context,
            native,
            #[cfg(target_os = "macos")]
            identifier,
            host,
            module_generation,
            generation,
            layout,
            active_engine: None,
        })
    }
    fn content_bounds(&self) -> Rect {
        webview_bounds(self.layout.content_bounds(self.native.client_size()))
    }
    fn build_tab(
        &mut self,
        engine: engines::Engine<'_>,
        url: &str,
        request: Request,
    ) -> Result<Tab> {
        let module_generation = self.module_generation;
        let generation = self.generation;
        let link_host = self.host.clone();
        let load_host = self.host.clone();
        let engine_id = engine.id.to_string();
        let load_engine = engine.id.to_string();
        let navigation = Rc::new(RefCell::new(TabNavigation::new(
            request,
            engine.accepts_text_url(),
        )));
        let document = Arc::new(AtomicU64::new(0));
        let load_document = document.clone();
        let callback_navigation = navigation.clone();
        let content_bounds = self.content_bounds();
        // 远程网页绝不注册 IPC handler 或宿主命令初始化脚本。
        let builder = WebViewBuilder::new_with_web_context(&mut self.context)
            .with_url(url)
            .with_bounds(content_bounds)
            .with_devtools(false)
            .with_on_page_load_handler(move |event, _url| {
                let request = {
                    let mut navigation = callback_navigation.borrow_mut();
                    match event {
                        wry::PageLoadEvent::Started => {
                            load_document.fetch_add(1, Ordering::Relaxed);
                            Some((true, navigation.started()))
                        }
                        wry::PageLoadEvent::Finished => {
                            navigation.finished().map(|request| (false, request))
                        }
                    }
                };
                if let Some((started, request)) = request {
                    load_host.post_event(TranslateEvent::Window {
                        module_generation,
                        generation,
                        event: if started {
                            WindowEvent::NavigateStarted {
                                engine_id: load_engine.clone(),
                                request,
                            }
                        } else {
                            WindowEvent::NavigateFinished {
                                engine_id: load_engine.clone(),
                                request,
                            }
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
            .build_as_child(&*self.native)
            .context("加载翻译引擎失败；请检查网络与 WebView2 Runtime")?;
        let webview = Rc::new(webview);
        self.layout.attach(&webview, false);
        Ok(Tab {
            webview,
            navigation,
            document,
        })
    }
}

impl TranslateWindowHost for Window {
    fn show_or_focus(&mut self) {
        self.native.show();
        #[cfg(windows)]
        if let Err(error) = self.layout.apply(self.native.client_size()) {
            tracing::warn!("显示翻译窗口后同步网页尺寸失败：{error:#}");
        }
        if let Some(tab) = self.active_engine.as_ref().and_then(|id| self.tabs.get(id)) {
            if let Err(error) = tab.webview.focus() {
                tracing::warn!("聚焦翻译网页失败：{error:#}");
            }
        }
    }
    fn is_focused(&self) -> bool {
        self.native.is_focused()
    }
    fn poll_show(&mut self) -> bool {
        #[cfg(target_os = "macos")]
        return self.native.poll_show();
        #[cfg(windows)]
        return false;
    }
    fn hide(&mut self) {
        self.native.hide();
    }
    fn start_drag(&mut self, grab: [f64; 2]) -> bool {
        self.native.start_drag(grab)
    }
    fn poll_drag(&mut self) -> bool {
        self.native.poll_drag()
    }
    fn toggle_maximize(&mut self) {
        self.native.toggle_maximize();
    }
    #[cfg(windows)]
    fn minimize(&mut self) {
        self.native.minimize();
    }
    fn set_pinned(&mut self, pinned: bool) {
        self.native.set_pinned(pinned);
    }
    fn ensure_tab(
        &mut self,
        engine: engines::Engine<'_>,
        url: &str,
        text_revision: Option<u64>,
        request: &mut dyn FnMut() -> Request,
    ) -> Result<()> {
        let id = engine.id;
        if !self.tabs.contains_key(id) {
            let tab = self.build_tab(engine, url, request())?;
            self.tabs.insert(id.into(), tab);
        } else if self.tabs[id]
            .navigation
            .borrow()
            .needs_text(text_revision, engine.accepts_text_url())
        {
            self.navigate(id, url, request())?;
            self.tabs[id].navigation.borrow_mut().applied(text_revision);
        }
        for (tab_id, tab) in &self.tabs {
            tab.webview.set_visible(tab_id == id)?;
        }
        self.active_engine = Some(id.into());
        self.tabs[id].webview.focus()?;
        Ok(())
    }
    fn navigate(&mut self, engine: &str, url: &str, request: Request) -> Result<()> {
        if let Some(tab) = self.tabs.get_mut(engine) {
            tab.navigation.borrow_mut().issued(request);
            tab.navigation.borrow_mut().ready = false;
            tab.document.fetch_add(1, Ordering::Relaxed);
            tab.webview.load_url(url)?;
        }
        Ok(())
    }
    fn reload(&mut self, engine: &str, request: Request) -> Result<()> {
        if let Some(tab) = self.tabs.get(engine) {
            tab.navigation.borrow_mut().issued(request);
            tab.navigation.borrow_mut().ready = false;
            tab.document.fetch_add(1, Ordering::Relaxed);
            tab.webview.reload()?;
        }
        Ok(())
    }
    fn current_url(&self, engine: &str) -> Option<String> {
        self.tabs.get(engine).and_then(|tab| tab.webview.url().ok())
    }
    fn tab_ready(&self, engine: &str) -> bool {
        self.tabs
            .get(engine)
            .is_some_and(|tab| tab.navigation.borrow().ready)
    }
    fn eval_script(&mut self, engine: &str, script: &str, request: Request) -> Result<()> {
        let tab = self.tabs.get(engine).context("翻译标签已关闭")?;
        tab.navigation.borrow_mut().issued(request);
        let document = tab.document.clone();
        let expected = document.load(Ordering::Relaxed);
        let host = self.host.clone();
        let engine_id = engine.to_string();
        let module_generation = self.module_generation;
        let generation = self.generation;
        tab.webview
            .evaluate_script_with_callback(script, move |result| {
                let filled = document.load(Ordering::Relaxed) == expected
                    && serde_json::from_str::<bool>(&result).unwrap_or(false);
                host.post_event(TranslateEvent::Window {
                    module_generation,
                    generation,
                    event: WindowEvent::ScriptFinished {
                        engine_id: engine_id.clone(),
                        request,
                        filled,
                    },
                });
            })?;
        Ok(())
    }
    fn apply_style(&mut self, engine: engines::Engine<'_>, enabled: bool) -> Result<()> {
        if let (Some(tab), Some(script)) = (
            self.tabs.get(engine.id),
            crate::adapters::style_script(engine, enabled),
        ) {
            tab.webview.evaluate_script(&script)?;
        }
        Ok(())
    }
    fn retain_tabs(&mut self, engines: &[String]) {
        self.tabs.retain(|id, tab| {
            if engines.contains(id) {
                return true;
            }
            // 缓存任务可能还保活该 WebView，关闭时先隐藏，不能覆盖剩余标签。
            if let Err(error) = tab.webview.set_visible(false) {
                tracing::warn!("隐藏已关闭标签失败：{error:#}");
            }
            false
        });
    }
    fn sync_toolbar(
        &mut self,
        settings: &TranslateSettings,
        text: Option<&str>,
        notice: Option<&str>,
    ) -> Result<()> {
        self.layout.set_toolbar_height(
            f64::from(ipc::TITLEBAR_HEIGHT) + if text.is_some() { 38.0 } else { 0.0 },
        );
        let tabs: Vec<_> = settings
            .enabled_engines
            .iter()
            .filter_map(|id| settings.engine(id))
            .map(|engine| serde_json::json!({"id":engine.id,"name":engine.name}))
            .collect();
        let state = serde_json::json!({"platform":if cfg!(target_os = "macos") { "macos" } else { "windows" },"tabs":tabs,"active":settings.active_engine,"pinned":settings.pinned,"text":text.map(|text| text.chars().take(160).collect::<String>()),"notice":notice});
        self.toolbar
            .evaluate_script(&format!("window.render && window.render({state})"))?;
        self.layout.apply(self.native.client_size())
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
        for engine in settings.engines() {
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
        menu.append(&tray_icon::menu::PredefinedMenuItem::separator())?;
        menu.append(&tray_icon::menu::MenuItem::with_id(
            format!("translate-settings:{module_generation}:{generation}"),
            "更多设置…",
            true,
            None,
        ))?;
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
        let webview = if let Some(tab) = self.tabs.values().next() {
            tab.webview.clone()
        } else {
            if self.cache_view.is_none() {
                // 获取持久 profile 不需要访问站点，更不能聚焦隐藏窗口。
                let view = WebViewBuilder::new_with_web_context(&mut self.context)
                    .with_url("about:blank")
                    .with_visible(false)
                    .with_focused(false)
                    .with_navigation_handler(|url| url == "about:blank")
                    .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
                    .build_as_child(&*self.native)?;
                let view = Rc::new(view);
                self.layout.attach(&view, false);
                self.cache_view = Some(view);
            }
            self.cache_view.as_ref().unwrap().clone()
        };
        super::windows::clear_cache(webview, self.native.clone(), generation, storage, host)
    }
}

fn webview_bounds(bounds: Bounds) -> Rect {
    self::bounds(bounds.y, bounds.width, bounds.height)
}
impl Surface for WebView {
    fn set_bounds(&self, bounds: Bounds) -> Result<()> {
        WebView::set_bounds(self, webview_bounds(bounds))?;
        #[cfg(windows)]
        {
            use wry::WebViewExtWindows;
            unsafe {
                self.controller().NotifyParentWindowPositionChanged()?;
            }
        }
        Ok(())
    }
}
#[cfg(windows)]
struct ToolbarSurface {
    view: Rc<WebView>,
    native: Rc<NativeWindow>,
}
#[cfg(windows)]
impl Surface for ToolbarSurface {
    fn set_bounds(&self, bounds: Bounds) -> Result<()> {
        Surface::set_bounds(&*self.view, bounds)?;
        self.native.layout_toolbar(&self.view)
    }
}
impl Drop for Window {
    fn drop(&mut self) {
        self.native.hide();
    }
}
