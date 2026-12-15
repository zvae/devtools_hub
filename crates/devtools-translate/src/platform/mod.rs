use crate::{HostServices, Request, TranslateSettings};
use anyhow::Result;
use std::{path::Path, sync::Arc};
pub(super) type ResizeCallback = std::rc::Rc<dyn Fn([f64; 2])>;
#[cfg(any(target_os = "macos", windows, test))]
mod layout;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(target_os = "macos", windows))]
mod webview;
#[cfg(any(windows, feature = "windows-typecheck"))]
#[cfg_attr(not(windows), allow(dead_code, unused_imports))]
mod windows;

pub(crate) trait TranslateWindowHost {
    fn show_or_focus(&mut self);
    fn poll_show(&mut self) -> bool;
    fn is_focused(&self) -> bool;
    fn hide(&mut self);
    fn start_drag(&mut self, grab: [f64; 2]) -> bool;
    fn poll_drag(&mut self) -> bool;
    fn toggle_maximize(&mut self);
    #[cfg(windows)]
    fn minimize(&mut self);
    fn set_pinned(&mut self, pinned: bool);
    /// 仅在创建或导航时调用请求工厂，单纯切换显隐保留在途请求。
    fn ensure_tab(
        &mut self,
        engine: crate::engines::Engine<'_>,
        url: &str,
        text_revision: Option<u64>,
        request: &mut dyn FnMut() -> Request,
    ) -> Result<()>;
    fn navigate(&mut self, engine: &str, url: &str, request: Request) -> Result<()>;
    fn reload(&mut self, engine: &str, request: Request) -> Result<()>;
    fn current_url(&self, engine: &str) -> Option<String>;
    fn tab_ready(&self, engine: &str) -> bool;
    fn eval_script(&mut self, engine: &str, script: &str, request: Request) -> Result<()>;
    fn apply_style(&mut self, engine: crate::engines::Engine<'_>, enabled: bool) -> Result<()>;
    fn retain_tabs(&mut self, engines: &[String]);
    fn sync_toolbar(
        &mut self,
        settings: &TranslateSettings,
        text: Option<&str>,
        notice: Option<&str>,
    ) -> Result<()>;
    fn geometry(&self) -> Option<([f64; 2], [f64; 2])>;
    fn engine_menu(
        &mut self,
        settings: &TranslateSettings,
        module_generation: u64,
        generation: u64,
    ) -> Result<()>;
    #[cfg(windows)]
    fn clear_cache(
        &mut self,
        generation: u64,
        storage: Arc<crate::StorageCoordinator>,
        host: Arc<dyn HostServices>,
    ) -> Result<u64>;
}

pub fn availability() -> Result<()> {
    #[cfg(target_os = "macos")]
    return macos::availability();
    #[cfg(windows)]
    return Ok(());
    #[cfg(not(any(target_os = "macos", windows)))]
    anyhow::bail!("网页翻译仅支持 macOS 14+ 和 Windows 10/11")
}

pub(crate) fn create(
    settings: &TranslateSettings,
    dir: &Path,
    module_generation: u64,
    generation: u64,
    host: Arc<dyn HostServices>,
) -> Result<Box<dyn TranslateWindowHost>> {
    #[cfg(any(target_os = "macos", windows))]
    return Ok(Box::new(webview::Window::new(
        settings,
        dir,
        module_generation,
        generation,
        host,
    )?));
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (settings, dir, module_generation, generation, host);
        anyhow::bail!("当前平台不支持网页翻译")
    }
}

#[cfg(target_os = "macos")]
pub(crate) use macos::clear_storage;

pub(crate) fn is_login_url(value: &str, engine: &str) -> bool {
    let Ok(url) = url::Url::parse(value) else {
        return false;
    };
    if url.scheme() != "https" {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let domains: &[&str] = match engine {
        "youdao" => &["youdao.com", "reg.163.com"],
        "tencent" => &["qq.com"],
        "sogou" => &["sogou.com"],
        "bing" => &[
            "login.live.com",
            "login.microsoftonline.com",
            "account.microsoft.com",
        ],
        "deepl" => &["deepl.com"],
        "google" => &["accounts.google.com"],
        "caiyun" => &["caiyunapp.com"],
        "cnki" => &["cnki.net"],
        _ => &[],
    };
    domains
        .iter()
        .any(|domain| host == *domain || host.ends_with(&format!(".{domain}")))
        && (url.path().contains("login")
            || url.path().contains("oauth")
            || url.path().contains("auth")
            || host.starts_with("login.")
            || host.starts_with("accounts.")
            || host.starts_with("reg."))
}
