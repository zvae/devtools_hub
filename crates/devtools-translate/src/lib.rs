//! 独立窗口的网页聚合翻译。所有窗口和 WebView 只在宿主主线程访问。
pub mod engines;
pub mod ipc;
mod platform;
mod settings;
mod state;
mod storage;
#[cfg(test)]
mod tests;

pub use settings::TranslateSettings;
pub use state::{data_store_identifier, PendingText, Request};
pub use storage::{StorageClearKind, StorageCoordinator};

use anyhow::Result;
use ipc::ToolbarMessage;
use platform::TranslateWindowHost;
use state::Session;
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

pub trait HostServices: Send + Sync {
    fn post_event(&self, event: TranslateEvent);
    fn request_repaint_after(&self, delay: Duration);
    fn write_clipboard_text(&self, text: &str) -> Result<()>;
    fn open_external_url(&self, url: &str) -> Result<()>;
    fn on_window_visibility_changed(&self, visible: bool);
    fn ensure_edit_menu(&self);
    /// 在翻译页抢焦点之前收起宿主的共享浮层。
    fn hide_shared_panel(&self) {}
    /// 平台桌面坐标中的鼠标所在显示器工作区。
    fn cursor_monitor(&self) -> Option<[f64; 4]>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WindowEvent {
    Toolbar(ToolbarMessage),
    Close,
    GeometryChanged,
    NavigateFinished {
        engine_id: String,
        request: Request,
    },
    ScriptFinished {
        engine_id: String,
        request: Request,
        filled: bool,
    },
    OpenLink {
        engine_id: String,
        url: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TranslateEvent {
    Window {
        module_generation: u64,
        generation: u64,
        event: WindowEvent,
    },
    StorageCleared {
        module_generation: u64,
        task_id: u64,
        kind: StorageClearKind,
        error: Option<String>,
    },
}

pub fn availability() -> Result<()> {
    platform::availability()
}

pub struct TranslateModule {
    dir: PathBuf,
    settings: TranslateSettings,
    host: Arc<dyn HostServices>,
    storage: Arc<StorageCoordinator>,
    module_generation: u64,
    session: Session,
    window: Option<Box<dyn TranslateWindowHost>>,
    notice: Option<String>,
    clearing: Option<u64>,
    geometry_save_due: Option<Instant>,
}

impl TranslateModule {
    /// 此处只读取 JSON；首次打开之前不创建窗口、WebContext 或浏览器进程。
    pub fn new(
        dir: &Path,
        host: Arc<dyn HostServices>,
        storage: Arc<StorageCoordinator>,
    ) -> Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Ok(Self {
            dir: dir.into(),
            settings: TranslateSettings::load(dir)?,
            host,
            storage,
            module_generation: NEXT.fetch_add(1, Ordering::Relaxed),
            session: Session::default(),
            window: None,
            notice: None,
            clearing: None,
            geometry_save_due: None,
        })
    }
    pub fn settings(&self) -> &TranslateSettings {
        &self.settings
    }
    pub fn is_visible(&self) -> bool {
        self.session.visible
    }
    pub fn is_focused(&self) -> bool {
        self.window
            .as_ref()
            .is_some_and(|window| window.is_focused())
    }
    pub fn report_error(&mut self, error: &str) {
        self.notice = Some(error.into());
        self.sync_toolbar();
    }
    pub fn pending_text(&self) -> Option<&PendingText> {
        self.session.pending.as_ref()
    }
    pub fn storage_busy(&self) -> bool {
        self.storage.is_busy()
    }
    pub fn storage_message(&self) -> Option<String> {
        self.storage.message()
    }
    pub fn update_settings(&mut self, mut settings: TranslateSettings) -> Result<()> {
        settings.normalize();
        settings.save(&self.dir)?;
        self.settings = settings;
        if let Some(window) = &mut self.window {
            window.retain_tabs(&self.settings.enabled_engines);
            window.set_pinned(self.settings.pinned);
        }
        if self.session.visible {
            self.show_active()?;
        }
        self.sync_toolbar();
        self.poll();
        Ok(())
    }
    fn ensure_window(&mut self) -> Result<()> {
        anyhow::ensure!(
            !self.storage.is_busy(),
            "网页数据正在清理，完成后才能打开翻译"
        );
        if self.window.is_none() {
            availability()?;
            self.host.ensure_edit_menu();
            self.window = Some(platform::create(
                &self.settings,
                &self.dir,
                self.module_generation,
                self.session.generation,
                self.host.clone(),
            )?);
        }
        Ok(())
    }
    pub fn show(&mut self, text: Option<String>) -> Result<()> {
        self.ensure_window()?;
        self.host.hide_shared_panel();
        if text.as_ref().is_some_and(|text| !text.trim().is_empty()) {
            self.notice = None;
        }
        self.session.set_text(text);
        if let Err(error) = self.show_active() {
            if !self.session.visible {
                self.recycle();
            }
            return Err(error);
        }
        self.session.shown();
        self.host.on_window_visibility_changed(true);
        self.window.as_mut().unwrap().show_or_focus();
        self.sync_toolbar();
        Ok(())
    }
    pub fn activate(&mut self, text: Option<String>) -> Result<()> {
        if text.as_ref().is_none_or(|text| text.trim().is_empty())
            && self.is_visible()
            && self.is_focused()
        {
            self.hide()
        } else {
            self.show(text)
        }
    }
    pub fn hide(&mut self) -> Result<()> {
        self.remember_geometry();
        if let Some(window) = &mut self.window {
            window.hide();
        }
        self.session.hidden(Instant::now());
        self.host.on_window_visibility_changed(false);
        self.host
            .request_repaint_after(Duration::from_secs(self.settings.idle_seconds));
        self.settings.save(&self.dir)
    }
    fn show_active(&mut self) -> Result<()> {
        let engine = engines::engine(&self.settings.active_engine).unwrap();
        let url = engine.url(self.session.pending.as_ref().map(|text| text.text.as_str()));
        let text_revision = self.session.pending.as_ref().map(|text| text.revision);
        if let Some(window) = &mut self.window {
            let session = &mut self.session;
            window.ensure_tab(engine.id, &url, text_revision, &mut || {
                session.request(engine.id)
            })?;
        }
        Ok(())
    }
    fn sync_toolbar(&mut self) {
        if let Some(window) = &mut self.window {
            if let Err(error) = window.sync_toolbar(
                &self.settings,
                self.session.pending.as_ref().map(|text| text.text.as_str()),
                self.notice.as_deref(),
            ) {
                tracing::warn!("更新翻译顶栏失败：{error:#}");
            }
        }
    }
    pub fn handle_event(&mut self, event: TranslateEvent) -> Result<()> {
        match event {
            TranslateEvent::Window {
                module_generation,
                generation,
                event,
            } if module_generation == self.module_generation
                && generation == self.session.generation
                && self.window.is_some() =>
            {
                match event {
                    WindowEvent::Toolbar(message) => self.toolbar(message)?,
                    WindowEvent::Close => self.hide()?,
                    WindowEvent::GeometryChanged => {
                        self.remember_geometry();
                        self.geometry_save_due = Some(Instant::now() + Duration::from_millis(200));
                        self.host.request_repaint_after(Duration::from_millis(200));
                    }
                    WindowEvent::NavigateFinished { engine_id, request } => {
                        // 页面加载完成不能证明 URL 参数已经成功填入，始终保留复制兜底。
                        if self.session.accepts(generation, &engine_id, request) {
                            self.sync_toolbar();
                        }
                    }
                    WindowEvent::ScriptFinished {
                        engine_id,
                        request,
                        filled,
                    } => {
                        self.session.filled(generation, &engine_id, request, filled);
                        self.sync_toolbar();
                    }
                    WindowEvent::OpenLink { engine_id, url } => {
                        if self.settings.enabled_engines.contains(&engine_id)
                            && engines::is_web_url(&url)
                        {
                            // OAuth 在原标签内继续；其他新窗口交给默认浏览器。
                            if platform::is_login_url(&url, &engine_id) {
                                let request = self.session.request(&engine_id);
                                self.window
                                    .as_mut()
                                    .unwrap()
                                    .navigate(&engine_id, &url, request)?;
                            } else {
                                self.host.open_external_url(&url)?;
                            }
                        }
                    }
                }
            }
            TranslateEvent::StorageCleared {
                module_generation,
                task_id,
                kind,
                error,
            } if module_generation == self.module_generation && self.clearing == Some(task_id) => {
                self.clearing = None;
                self.notice = Some(error.unwrap_or_else(|| kind.success_message().into()));
                // Windows 从设置页清缓存时可能临时创建隐藏窗口，完成后立即归还资源。
                if !self.session.visible {
                    self.recycle();
                }
                self.sync_toolbar();
            }
            _ => {}
        }
        Ok(())
    }
    fn toolbar(&mut self, message: ToolbarMessage) -> Result<()> {
        match message {
            ToolbarMessage::Ready => self.sync_toolbar(),
            ToolbarMessage::Select { engine_id } => {
                anyhow::ensure!(
                    self.settings.enabled_engines.contains(&engine_id),
                    "引擎未启用"
                );
                self.settings.active_engine = engine_id;
                self.notice = None;
                self.show_active()?;
                self.settings.save(&self.dir)?;
                self.sync_toolbar();
            }
            ToolbarMessage::CloseTab { engine_id } => {
                let mut settings = self.settings.clone();
                if settings.close_engine(&engine_id) {
                    settings.save(&self.dir)?;
                    let closed_active = self.settings.active_engine == engine_id;
                    self.settings = settings;
                    self.session.forget_tab(&engine_id);
                    if let Some(window) = &mut self.window {
                        window.retain_tabs(&self.settings.enabled_engines);
                    }
                    if closed_active && self.session.visible {
                        self.show_active()?;
                    }
                    self.notice = None;
                    self.sync_toolbar();
                }
            }
            ToolbarMessage::Refresh => self
                .window
                .as_mut()
                .unwrap()
                .reload(&self.settings.active_engine)?,
            ToolbarMessage::OpenBrowser => {
                let url = self
                    .window
                    .as_ref()
                    .and_then(|window| window.current_url(&self.settings.active_engine))
                    .unwrap_or_else(|| {
                        engines::engine(&self.settings.active_engine)
                            .unwrap()
                            .home
                            .into()
                    });
                if engines::is_web_url(&url) {
                    self.host.open_external_url(&url)?;
                }
            }
            ToolbarMessage::Settings => self.window.as_mut().unwrap().engine_menu(
                &self.settings,
                self.module_generation,
                self.session.generation,
            )?,
            ToolbarMessage::TogglePin => {
                self.settings.pinned = !self.settings.pinned;
                self.window
                    .as_mut()
                    .unwrap()
                    .set_pinned(self.settings.pinned);
                self.settings.save(&self.dir)?;
                self.sync_toolbar();
            }
            ToolbarMessage::DragWindow { x, y } => {
                if self
                    .window
                    .as_mut()
                    .unwrap()
                    .start_drag([f64::from(x), f64::from(y)])
                {
                    self.host.request_repaint_after(Duration::from_millis(16));
                }
            }
            ToolbarMessage::ToggleMaximize => self.window.as_mut().unwrap().toggle_maximize(),
            #[cfg(windows)]
            ToolbarMessage::Minimize => self.window.as_mut().unwrap().minimize(),
            ToolbarMessage::Close => self.hide()?,
            ToolbarMessage::CopyText => {
                if let Some(text) = &self.session.pending {
                    self.host.write_clipboard_text(&text.text)?;
                    self.notice = Some(
                        if cfg!(target_os = "macos") {
                            "已复制，请按 ⌘V 粘贴"
                        } else {
                            "已复制，请按 Ctrl+V 粘贴"
                        }
                        .into(),
                    );
                    self.sync_toolbar();
                }
            }
            ToolbarMessage::DismissText => {
                self.session.pending = None;
                self.notice = None;
                self.sync_toolbar();
            }
        }
        Ok(())
    }
    pub fn menu_command(&mut self, id: &str) -> Result<bool> {
        let prefix = format!(
            "translate-engine:{}:{}:",
            self.module_generation, self.session.generation
        );
        let Some(engine) = id.strip_prefix(&prefix) else {
            return Ok(false);
        };
        if self.settings.toggle_engine(engine) {
            self.settings.save(&self.dir)?;
            if let Some(window) = &mut self.window {
                window.retain_tabs(&self.settings.enabled_engines);
            }
            if !self.settings.enabled_engines.iter().any(|id| id == engine) {
                self.session.forget_tab(engine);
            }
            self.show_active()?;
            self.sync_toolbar();
        }
        Ok(true)
    }
    fn remember_geometry(&mut self) {
        if let Some(window) = &self.window {
            if let Some((size, position)) = window.geometry() {
                self.settings.window_size = size;
                self.settings.window_position = Some(position);
            }
        }
    }
    pub fn poll(&mut self) {
        if self
            .window
            .as_mut()
            .is_some_and(|window| window.poll_drag())
        {
            self.host.request_repaint_after(Duration::from_millis(16));
        }
        if let Some(due) = self.geometry_save_due {
            if Instant::now() >= due {
                self.geometry_save_due = None;
                if let Err(error) = self.settings.save(&self.dir) {
                    tracing::warn!("保存翻译窗口位置失败：{error:#}");
                }
            } else {
                self.host
                    .request_repaint_after(due.saturating_duration_since(Instant::now()));
            }
        }
        // 特别是 idle_seconds=0，不能抢在 ClearBrowsingData 完成前销毁控制器。
        // 完成回调会唤醒 ROOT，再按隐藏状态释放窗口，无需忙轮询。
        if self.storage.is_busy() {
            return;
        }
        if let Some(delay) = self.session.idle_remaining(
            Instant::now(),
            Duration::from_secs(self.settings.idle_seconds),
        ) {
            if delay.is_zero() {
                self.recycle();
            } else {
                self.host.request_repaint_after(delay);
            }
        }
    }
    fn recycle(&mut self) {
        self.remember_geometry();
        // 字段析构顺序保证 WebView -> WebContext -> 原生窗口。
        self.window.take();
        self.session.recycled();
        self.host.on_window_visibility_changed(false);
    }
    /// All 的二次确认由设置页负责；清理期间协调器阻止任何新窗口实例。
    pub fn clear_storage(&mut self, kind: StorageClearKind) -> Result<()> {
        anyhow::ensure!(!self.storage.is_busy(), "网页数据正在清理");
        #[cfg(target_os = "macos")]
        {
            if kind == StorageClearKind::All {
                self.recycle();
            }
            self.clearing = Some(platform::clear_storage(
                &self.dir,
                kind,
                self.module_generation,
                self.storage.clone(),
                self.host.clone(),
            )?);
        }
        #[cfg(windows)]
        {
            match kind {
                StorageClearKind::All => {
                    self.recycle();
                    self.clearing = Some(self.storage.reset_windows(
                        self.dir.join("webview/translate"),
                        self.module_generation,
                        self.host.clone(),
                    )?);
                }
                StorageClearKind::Cache => {
                    let result = (|| {
                        self.ensure_window()?;
                        self.window.as_mut().unwrap().clear_cache(
                            self.module_generation,
                            self.storage.clone(),
                            self.host.clone(),
                        )
                    })();
                    match result {
                        Ok(task) => self.clearing = Some(task),
                        Err(error) => {
                            if !self.session.visible {
                                self.recycle();
                            }
                            return Err(error);
                        }
                    }
                }
            }
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        anyhow::bail!("当前平台不支持网页翻译");
        #[allow(unreachable_code)]
        Ok(())
    }
    pub fn shutdown(&mut self) -> Result<()> {
        self.remember_geometry();
        self.recycle();
        self.settings.save(&self.dir)
    }
}

impl Drop for TranslateModule {
    fn drop(&mut self) {
        self.window.take();
        if self.session.visible {
            self.host.on_window_visibility_changed(false);
        }
    }
}
