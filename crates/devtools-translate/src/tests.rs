use super::*;
use std::sync::Mutex;

#[derive(Default)]
struct Host {
    copies: Mutex<Vec<String>>,
    visibility: Mutex<Vec<bool>>,
    delays: Mutex<Vec<Duration>>,
}
impl HostServices for Host {
    fn post_event(&self, _: TranslateEvent) {}
    fn request_repaint_after(&self, delay: Duration) {
        self.delays.lock().unwrap().push(delay);
    }
    fn write_clipboard_text(&self, text: &str) -> Result<()> {
        self.copies.lock().unwrap().push(text.into());
        Ok(())
    }
    fn open_external_url(&self, _: &str) -> Result<()> {
        Ok(())
    }
    fn on_window_visibility_changed(&self, visible: bool) {
        self.visibility.lock().unwrap().push(visible);
    }
    fn ensure_edit_menu(&self) {}
    fn cursor_monitor(&self) -> Option<[f64; 4]> {
        None
    }
}
#[derive(Default)]
struct Trace {
    engines: Vec<String>,
    text: Option<String>,
    destroyed: bool,
}
struct MockWindow(Arc<Mutex<Trace>>);
impl TranslateWindowHost for MockWindow {
    fn show_or_focus(&mut self) {}
    fn hide(&mut self) {}
    fn minimize(&mut self) {}
    fn set_pinned(&mut self, _: bool) {}
    fn ensure_tab(&mut self, engine: &str, _: &str, _: Request) -> Result<()> {
        self.0.lock().unwrap().engines.push(engine.into());
        Ok(())
    }
    fn navigate(&mut self, _: &str, _: &str, _: Request) -> Result<()> {
        Ok(())
    }
    fn reload(&mut self, _: &str) -> Result<()> {
        Ok(())
    }
    fn current_url(&self, _: &str) -> Option<String> {
        None
    }
    fn retain_tabs(&mut self, _: &[String]) {}
    fn sync_toolbar(
        &mut self,
        _: &TranslateSettings,
        text: Option<&str>,
        _: Option<&str>,
    ) -> Result<()> {
        self.0.lock().unwrap().text = text.map(String::from);
        Ok(())
    }
    fn resize(&mut self) -> Result<()> {
        Ok(())
    }
    fn geometry(&self) -> Option<([f64; 2], [f64; 2])> {
        Some(([960.0, 680.0], [12.0, 34.0]))
    }
    fn engine_menu(&mut self, _: &TranslateSettings, _: u64, _: u64) -> Result<()> {
        Ok(())
    }
    #[cfg(windows)]
    fn clear_cache(
        &mut self,
        _: u64,
        _: Arc<StorageCoordinator>,
        _: Arc<dyn HostServices>,
    ) -> Result<u64> {
        anyhow::bail!("mock")
    }
}
impl Drop for MockWindow {
    fn drop(&mut self) {
        self.0.lock().unwrap().destroyed = true;
    }
}

#[test]
fn lazy_module_keeps_selection_until_explicit_copy_and_idle_releases_window() {
    let dir = tempfile::tempdir().unwrap();
    let host = Arc::new(Host::default());
    let mut module = TranslateModule::new(dir.path(), host.clone(), Arc::default()).unwrap();
    assert!(module.window.is_none());
    assert!(!module.is_visible());
    assert!(host.delays.lock().unwrap().is_empty());
    let trace = Arc::new(Mutex::new(Trace::default()));
    module.window = Some(Box::new(MockWindow(trace.clone())));
    module.show(Some("选中文字 & 中文".into())).unwrap();
    assert_eq!(trace.lock().unwrap().engines, ["youdao"]);
    assert!(
        host.copies.lock().unwrap().is_empty(),
        "打开窗口不能覆盖原剪贴板"
    );
    module.toolbar(ToolbarMessage::CopyText).unwrap();
    assert_eq!(*host.copies.lock().unwrap(), ["选中文字 & 中文"]);
    let request = module.session.request("youdao");
    module
        .handle_event(TranslateEvent::Window {
            module_generation: module.module_generation,
            generation: 0,
            event: WindowEvent::NavigateFinished {
                engine_id: "youdao".into(),
                request,
            },
        })
        .unwrap();
    assert!(module.session.pending.is_some());
    module.settings.idle_seconds = 0;
    module.hide().unwrap();
    module.poll();
    assert!(trace.lock().unwrap().destroyed);
    assert!(module.window.is_none());
    assert!(module.session.pending.is_none());
    assert_eq!(
        TranslateSettings::load(dir.path()).unwrap().window_position,
        Some([12.0, 34.0])
    );
}

#[test]
fn stale_window_events_and_disabled_engine_cannot_change_session() {
    let dir = tempfile::tempdir().unwrap();
    let host = Arc::new(Host::default());
    let mut module = TranslateModule::new(dir.path(), host.clone(), Arc::default()).unwrap();
    module.window = Some(Box::new(MockWindow(Arc::default())));
    module.session.set_text(Some("current".into()));
    for (module_generation, generation) in [
        (module.module_generation - 1, 0),
        (module.module_generation, 100),
    ] {
        module
            .handle_event(TranslateEvent::Window {
                module_generation,
                generation,
                event: WindowEvent::Toolbar(ToolbarMessage::CopyText),
            })
            .unwrap();
    }
    assert!(host.copies.lock().unwrap().is_empty());
    assert!(module
        .toolbar(ToolbarMessage::Select {
            engine_id: "google".into()
        })
        .is_err());
    assert_eq!(module.settings.active_engine, "youdao");
}

#[test]
fn replacement_module_cannot_open_during_old_reset() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(StorageCoordinator::default());
    let host = Arc::new(Host::default());
    let old = TranslateModule::new(dir.path(), host.clone(), storage.clone()).unwrap();
    let (task, _) = storage.begin().unwrap();
    drop(old);
    let mut new = TranslateModule::new(dir.path(), host, storage.clone()).unwrap();
    assert!(new.show(Some("blocked".into())).is_err());
    assert!(new.window.is_none());
    storage.complete(task);
    assert!(!new.storage_busy());
}

#[test]
fn cache_completion_releases_temporary_hidden_window() {
    let dir = tempfile::tempdir().unwrap();
    let mut module =
        TranslateModule::new(dir.path(), Arc::new(Host::default()), Arc::default()).unwrap();
    let trace = Arc::new(Mutex::new(Trace::default()));
    module.window = Some(Box::new(MockWindow(trace.clone())));
    module.clearing = Some(10);
    module
        .handle_event(TranslateEvent::StorageCleared {
            module_generation: module.module_generation,
            task_id: 9,
            kind: StorageClearKind::Cache,
            error: None,
        })
        .unwrap();
    assert!(
        !trace.lock().unwrap().destroyed,
        "过期完成回调不能清理当前资源"
    );
    module
        .handle_event(TranslateEvent::StorageCleared {
            module_generation: module.module_generation,
            task_id: 10,
            kind: StorageClearKind::Cache,
            error: None,
        })
        .unwrap();
    assert!(trace.lock().unwrap().destroyed);
    assert!(module.window.is_none());
}
