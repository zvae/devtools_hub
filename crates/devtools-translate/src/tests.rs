use super::*;
use std::sync::Mutex;

#[derive(Default)]
struct Host {
    copies: Mutex<Vec<String>>,
    visibility: Mutex<Vec<bool>>,
    delays: Mutex<Vec<Duration>>,
    panel_hides: Mutex<usize>,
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
    fn hide_shared_panel(&self) {
        *self.panel_hides.lock().unwrap() += 1;
    }
    fn cursor_monitor(&self) -> Option<[f64; 4]> {
        None
    }
}
#[derive(Default)]
struct Trace {
    engines: Vec<String>,
    text: Option<String>,
    destroyed: bool,
    focused: bool,
    notice: Option<String>,
    tabs: std::collections::HashMap<String, state::TabNavigation>,
    requests: Vec<(String, Request)>,
    toolbar_syncs: usize,
    scripts: Vec<(String, Request, String)>,
}
struct MockWindow(Arc<Mutex<Trace>>);
impl TranslateWindowHost for MockWindow {
    fn show_or_focus(&mut self) {
        self.0.lock().unwrap().focused = true;
    }
    fn is_focused(&self) -> bool {
        self.0.lock().unwrap().focused
    }
    fn poll_show(&mut self) -> bool {
        false
    }
    fn hide(&mut self) {
        self.0.lock().unwrap().focused = false;
    }
    fn start_drag(&mut self, _: [f64; 2]) -> bool {
        false
    }
    fn poll_drag(&mut self) -> bool {
        false
    }
    fn toggle_maximize(&mut self) {}
    #[cfg(windows)]
    fn minimize(&mut self) {}
    fn set_pinned(&mut self, _: bool) {}
    fn ensure_tab(
        &mut self,
        descriptor: engines::Engine<'_>,
        _: &str,
        revision: Option<u64>,
        request: &mut dyn FnMut() -> Request,
    ) -> Result<()> {
        let mut trace = self.0.lock().unwrap();
        let engine = descriptor.id;
        let accepts_text = descriptor.accepts_text_url();
        if trace
            .tabs
            .get(engine)
            .is_none_or(|tab| tab.needs_text(revision, accepts_text))
        {
            let request = request();
            trace.requests.push((engine.into(), request));
            trace.tabs.insert(
                engine.into(),
                state::TabNavigation::new(request, accepts_text),
            );
        }
        trace.engines.push(engine.into());
        Ok(())
    }
    fn navigate(&mut self, _: &str, _: &str, _: Request) -> Result<()> {
        Ok(())
    }
    fn reload(&mut self, engine: &str, request: Request) -> Result<()> {
        let mut trace = self.0.lock().unwrap();
        if let Some(tab) = trace.tabs.get_mut(engine) {
            tab.issued(request);
            tab.ready = false;
        }
        trace.requests.push((engine.into(), request));
        Ok(())
    }
    fn current_url(&self, _: &str) -> Option<String> {
        None
    }
    fn tab_ready(&self, engine: &str) -> bool {
        self.0
            .lock()
            .unwrap()
            .tabs
            .get(engine)
            .is_some_and(|tab| tab.ready)
    }
    fn eval_script(&mut self, engine: &str, script: &str, request: Request) -> Result<()> {
        self.0
            .lock()
            .unwrap()
            .scripts
            .push((engine.into(), request, script.into()));
        Ok(())
    }
    fn apply_style(&mut self, _: engines::Engine<'_>, _: bool) -> Result<()> {
        Ok(())
    }
    fn retain_tabs(&mut self, engines: &[String]) {
        self.0
            .lock()
            .unwrap()
            .tabs
            .retain(|id, _| engines.contains(id));
    }
    fn sync_toolbar(
        &mut self,
        _: &TranslateSettings,
        text: Option<&str>,
        notice: Option<&str>,
    ) -> Result<()> {
        let mut trace = self.0.lock().unwrap();
        trace.text = text.map(String::from);
        trace.notice = notice.map(String::from);
        trace.toolbar_syncs += 1;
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

#[test]
fn activation_hides_panel_and_toggles_only_focused_textless_window() {
    let dir = tempfile::tempdir().unwrap();
    let host = Arc::new(Host::default());
    let mut module = TranslateModule::new(dir.path(), host.clone(), Arc::default()).unwrap();
    let trace = Arc::new(Mutex::new(Trace::default()));
    module.window = Some(Box::new(MockWindow(trace.clone())));
    module.activate(None).unwrap();
    assert!(module.is_visible());
    assert_eq!(*host.panel_hides.lock().unwrap(), 1);
    module.activate(None).unwrap();
    assert!(!module.is_visible());
    module.activate(None).unwrap();
    trace.lock().unwrap().focused = false;
    module.activate(None).unwrap();
    assert!(module.is_visible(), "失焦窗口应该前置");
    module.activate(Some("new selection".into())).unwrap();
    assert!(module.is_visible(), "新选区不执行热键收起");
    assert_eq!(module.pending_text().unwrap().text, "new selection");
}

#[test]
fn idle_expiry_does_not_drop_window_while_cache_task_is_pending() {
    let dir = tempfile::tempdir().unwrap();
    let host = Arc::new(Host::default());
    let storage = Arc::new(StorageCoordinator::default());
    let mut module = TranslateModule::new(dir.path(), host.clone(), storage.clone()).unwrap();
    let trace = Arc::new(Mutex::new(Trace::default()));
    module.window = Some(Box::new(MockWindow(trace.clone())));
    module.settings.idle_seconds = 0;
    let (task, _) = storage.begin().unwrap();
    module.clearing = Some(task);
    module.hide().unwrap();
    module.poll();
    assert!(!trace.lock().unwrap().destroyed);
    assert!(storage.is_busy());
    storage.complete(task);
    module
        .handle_event(TranslateEvent::StorageCleared {
            module_generation: module.module_generation,
            task_id: task,
            kind: StorageClearKind::Cache,
            error: None,
        })
        .unwrap();
    assert!(trace.lock().unwrap().destroyed);
    assert_eq!(
        module.notice.as_deref(),
        Some(StorageClearKind::Cache.success_message())
    );
}

#[test]
fn visible_error_is_shown_in_toolbar_without_hiding_window() {
    let dir = tempfile::tempdir().unwrap();
    let mut module =
        TranslateModule::new(dir.path(), Arc::new(Host::default()), Arc::default()).unwrap();
    let trace = Arc::new(Mutex::new(Trace::default()));
    module.window = Some(Box::new(MockWindow(trace.clone())));
    module.show(None).unwrap();
    module.report_error("复制失败，请重试");
    assert!(module.is_visible());
    assert_eq!(
        trace.lock().unwrap().notice.as_deref(),
        Some("复制失败，请重试")
    );
}

#[test]
fn switching_back_to_loading_tab_preserves_expected_request_and_completion() {
    let dir = tempfile::tempdir().unwrap();
    let mut module =
        TranslateModule::new(dir.path(), Arc::new(Host::default()), Arc::default()).unwrap();
    let trace = Arc::new(Mutex::new(Trace::default()));
    module.window = Some(Box::new(MockWindow(trace.clone())));
    module.settings.enabled_engines = vec!["bing".into(), "youdao".into()];
    module.settings.active_engine = "bing".into();
    module.show(Some("hello".into())).unwrap();
    let first = trace.lock().unwrap().requests[0].1;
    for engine in ["youdao", "bing"] {
        module
            .toolbar(ToolbarMessage::Select {
                engine_id: engine.into(),
            })
            .unwrap();
    }
    assert_eq!(
        trace.lock().unwrap().requests.len(),
        2,
        "切回加载中的标签不应分配新请求"
    );
    let syncs = trace.lock().unwrap().toolbar_syncs;
    module
        .handle_event(TranslateEvent::Window {
            module_generation: module.module_generation,
            generation: module.session.generation,
            event: WindowEvent::NavigateFinished {
                engine_id: "bing".into(),
                request: first,
            },
        })
        .unwrap();
    assert_eq!(
        trace.lock().unwrap().toolbar_syncs,
        syncs + 1,
        "最初导航的完成事件必须被接受"
    );
    module.show(Some("hello".into())).unwrap();
    let second = trace.lock().unwrap().requests[2].1;
    assert_ne!(first, second, "同文新选区仍要产生新的导航请求");
    let mut settings = module.settings().clone();
    settings.idle_seconds += 1;
    module.update_settings(settings).unwrap();
    assert_eq!(
        trace.lock().unwrap().requests.len(),
        3,
        "仅更新设置也不能覆盖在途请求"
    );
    assert!(module
        .session
        .accepts(module.session.generation, "bing", second));
    assert!(!module
        .session
        .accepts(module.session.generation, "bing", first));
}

#[test]
fn closing_active_tab_switches_neighbor_and_rejects_closed_tab_callbacks() {
    let dir = tempfile::tempdir().unwrap();
    let mut module =
        TranslateModule::new(dir.path(), Arc::new(Host::default()), Arc::default()).unwrap();
    let trace = Arc::new(Mutex::new(Trace::default()));
    module.window = Some(Box::new(MockWindow(trace.clone())));
    module.show(Some("保留这段原文".into())).unwrap();
    let old = trace.lock().unwrap().requests[0].1;
    module
        .toolbar(ToolbarMessage::CloseTab {
            engine_id: "youdao".into(),
        })
        .unwrap();
    assert_eq!(module.settings.active_engine, "tencent");
    assert!(!trace.lock().unwrap().tabs.contains_key("youdao"));
    assert!(trace.lock().unwrap().tabs.contains_key("tencent"));
    module
        .handle_event(TranslateEvent::Window {
            module_generation: module.module_generation,
            generation: module.session.generation,
            event: WindowEvent::ScriptFinished {
                engine_id: "youdao".into(),
                request: old,
                filled: true,
            },
        })
        .unwrap();
    assert_eq!(module.pending_text().unwrap().text, "保留这段原文");
    assert_eq!(
        TranslateSettings::load(dir.path()).unwrap(),
        module.settings
    );
}

#[test]
fn closing_background_tab_is_idempotent_and_last_tab_is_protected_in_backend() {
    let dir = tempfile::tempdir().unwrap();
    let mut module =
        TranslateModule::new(dir.path(), Arc::new(Host::default()), Arc::default()).unwrap();
    let trace = Arc::new(Mutex::new(Trace::default()));
    module.window = Some(Box::new(MockWindow(trace.clone())));
    module.show(None).unwrap();
    module
        .toolbar(ToolbarMessage::Select {
            engine_id: "tencent".into(),
        })
        .unwrap();
    let active_request = trace.lock().unwrap().requests[1].1;
    let focus_changes = trace.lock().unwrap().engines.len();
    for engine in ["youdao", "youdao", "sogou", "tencent", "tencent"] {
        module
            .toolbar(ToolbarMessage::CloseTab {
                engine_id: engine.into(),
            })
            .unwrap();
    }
    assert_eq!(module.settings.enabled_engines, ["tencent"]);
    assert_eq!(module.settings.active_engine, "tencent");
    assert_eq!(
        trace.lock().unwrap().engines.len(),
        focus_changes,
        "关闭后台标签不切换页面"
    );
    assert_eq!(
        trace.lock().unwrap().requests.len(),
        2,
        "不能打断剩余标签的请求"
    );
    assert!(trace.lock().unwrap().tabs.contains_key("tencent"));
    assert!(module
        .session
        .accepts(module.session.generation, "tencent", active_request));
    assert_eq!(
        TranslateSettings::load(dir.path()).unwrap().enabled_engines,
        ["tencent"]
    );
}

fn script_event(module: &mut TranslateModule, engine: &str, request: Request, filled: bool) {
    module
        .handle_event(TranslateEvent::Window {
            module_generation: module.module_generation,
            generation: module.session.generation,
            event: WindowEvent::ScriptFinished {
                engine_id: engine.into(),
                request,
                filled,
            },
        })
        .unwrap();
}
fn ready_for_fill(
    module: &mut TranslateModule,
    trace: &Arc<Mutex<Trace>>,
    engine: &str,
) -> Request {
    trace.lock().unwrap().tabs.get_mut(engine).unwrap().ready = true;
    module.queue_fill(engine);
    let request = module.fills[engine].request;
    module.poll();
    request
}

#[test]
fn spa_fill_requires_confirmation_and_preserves_source_for_other_tabs() {
    let dir = tempfile::tempdir().unwrap();
    let mut module =
        TranslateModule::new(dir.path(), Arc::new(Host::default()), Arc::default()).unwrap();
    let trace = Arc::new(Mutex::new(Trace::default()));
    module.window = Some(Box::new(MockWindow(trace.clone())));
    module.show(Some("自动填入的原文".into())).unwrap();
    assert!(module.fills.is_empty(), "加载完成之前不注入");
    let request = ready_for_fill(&mut module, &trace, "youdao");
    script_event(&mut module, "youdao", request, true);
    assert!(
        module.pending_text().is_some(),
        "写入回调不能直接当成确认成功"
    );
    module.fills.get_mut("youdao").unwrap().next = Instant::now();
    module.poll();
    script_event(&mut module, "youdao", request, true);
    assert!(module.pending_text().is_none());
    assert_eq!(
        module.session.source.as_ref().unwrap().text,
        "自动填入的原文"
    );
    assert_eq!(trace.lock().unwrap().scripts.len(), 2);
    module
        .toolbar(ToolbarMessage::Select {
            engine_id: "tencent".into(),
        })
        .unwrap();
    assert!(
        module.pending_text().is_some(),
        "换到尚未填入的引擎继续提供原文"
    );
    module
        .toolbar(ToolbarMessage::Select {
            engine_id: "youdao".into(),
        })
        .unwrap();
    assert!(module.pending_text().is_none());
    assert!(
        module.fills.is_empty(),
        "同版本的已填标签不能重写用户后续编辑"
    );
}

#[test]
fn delayed_spa_callbacks_cannot_clear_new_text_and_timeout_retains_copy_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let host = Arc::new(Host::default());
    let mut module = TranslateModule::new(dir.path(), host.clone(), Arc::default()).unwrap();
    let trace = Arc::new(Mutex::new(Trace::default()));
    module.window = Some(Box::new(MockWindow(trace.clone())));
    module.show(Some("old".into())).unwrap();
    let old = ready_for_fill(&mut module, &trace, "youdao");
    module.show(Some("new".into())).unwrap();
    let current = module.fills["youdao"].request;
    script_event(&mut module, "youdao", old, true);
    assert_eq!(module.pending_text().unwrap().text, "new");
    module.poll();
    script_event(&mut module, "youdao", current, false);
    module.fills.get_mut("youdao").unwrap().deadline = Instant::now();
    module.poll();
    assert!(module.fills.is_empty());
    module.toolbar(ToolbarMessage::CopyText).unwrap();
    assert_eq!(*host.copies.lock().unwrap(), ["new"]);
    module.toolbar(ToolbarMessage::DismissText).unwrap();
    script_event(&mut module, "youdao", current, true);
    assert!(module.session.source.is_none());
    assert!(module.pending_text().is_none());
}

#[test]
fn background_fill_cannot_hide_active_tab_fallback_and_custom_url_edits_drop_stale_tabs() {
    let dir = tempfile::tempdir().unwrap();
    let mut module =
        TranslateModule::new(dir.path(), Arc::new(Host::default()), Arc::default()).unwrap();
    let trace = Arc::new(Mutex::new(Trace::default()));
    module.window = Some(Box::new(MockWindow(trace.clone())));
    module.show(Some("text".into())).unwrap();
    let request = ready_for_fill(&mut module, &trace, "youdao");
    script_event(&mut module, "youdao", request, true);
    module.fills.get_mut("youdao").unwrap().next = Instant::now();
    module.poll();
    module
        .toolbar(ToolbarMessage::Select {
            engine_id: "tencent".into(),
        })
        .unwrap();
    script_event(&mut module, "youdao", request, true);
    assert!(module.pending_text().is_some());
    let mut config = module.settings.clone();
    let custom = config
        .save_website(None, "test", "https://example.org/?q={text}")
        .unwrap();
    config.active_engine = custom.clone();
    module.update_settings(config.clone()).unwrap();
    assert!(trace.lock().unwrap().tabs.contains_key(&custom));
    let old = trace.lock().unwrap().requests.last().unwrap().1;
    config
        .save_website(Some(&custom), "renamed", "https://example.net/?q={text}")
        .unwrap();
    module.update_settings(config).unwrap();
    assert!(!module.session.accepts(0, &custom, old));
    assert_eq!(trace.lock().unwrap().requests.last().unwrap().0, custom);
    assert!(
        module.fills.get(&custom).is_none(),
        "自定义网站不会获得 DOM 脚本"
    );
}

#[test]
fn navigation_and_disabling_autofill_cancel_inflight_jobs_without_losing_original() {
    let dir = tempfile::tempdir().unwrap();
    let mut module =
        TranslateModule::new(dir.path(), Arc::new(Host::default()), Arc::default()).unwrap();
    let trace = Arc::new(Mutex::new(Trace::default()));
    module.window = Some(Box::new(MockWindow(trace.clone())));
    module.show(Some("original".into())).unwrap();
    let old = ready_for_fill(&mut module, &trace, "youdao");
    trace.lock().unwrap().tabs.get_mut("youdao").unwrap().ready = false;
    module
        .handle_event(TranslateEvent::Window {
            module_generation: module.module_generation,
            generation: 0,
            event: WindowEvent::NavigateStarted {
                engine_id: "youdao".into(),
                request: old,
            },
        })
        .unwrap();
    assert!(module.fills.is_empty());
    script_event(&mut module, "youdao", old, true);
    assert!(module.pending_text().is_some());
    trace.lock().unwrap().tabs.get_mut("youdao").unwrap().ready = true;
    module
        .handle_event(TranslateEvent::Window {
            module_generation: module.module_generation,
            generation: 0,
            event: WindowEvent::NavigateFinished {
                engine_id: "youdao".into(),
                request: old,
            },
        })
        .unwrap();
    let current = module.fills["youdao"].request;
    assert_ne!(old, current);
    let mut settings = module.settings.clone();
    settings.auto_fill = false;
    module.update_settings(settings).unwrap();
    script_event(&mut module, "youdao", current, true);
    assert!(module.fills.is_empty());
    assert_eq!(module.pending_text().unwrap().text, "original");
    let count = trace.lock().unwrap().scripts.len();
    module.show(Some("new selection".into())).unwrap();
    module.poll();
    assert_eq!(trace.lock().unwrap().scripts.len(), count);
}

#[test]
fn deleting_the_last_website_closes_window_and_prevents_reopening() {
    let dir = tempfile::tempdir().unwrap();
    let mut module =
        TranslateModule::new(dir.path(), Arc::new(Host::default()), Arc::default()).unwrap();
    let trace = Arc::new(Mutex::new(Trace::default()));
    module.window = Some(Box::new(MockWindow(trace.clone())));
    module.show(Some("text".into())).unwrap();
    let mut settings = module.settings.clone();
    settings.websites.clear();
    module.update_settings(settings).unwrap();
    assert!(!module.is_visible());
    assert!(trace.lock().unwrap().destroyed);
    assert!(module.window.is_none());
    assert!(!module.settings.can_enable());
    assert!(module.show(Some("text".into())).is_err());
    assert!(module.window.is_none(), "空目录不得创建原生窗口或 WebView");
    assert!(!TranslateSettings::load(dir.path()).unwrap().can_enable());
}

#[test]
fn editing_a_default_site_drops_its_old_view_and_disables_original_dom_adapter() {
    let dir = tempfile::tempdir().unwrap();
    let mut module =
        TranslateModule::new(dir.path(), Arc::new(Host::default()), Arc::default()).unwrap();
    let trace = Arc::new(Mutex::new(Trace::default()));
    module.window = Some(Box::new(MockWindow(trace.clone())));
    module.show(Some("text".into())).unwrap();
    let old = ready_for_fill(&mut module, &trace, "youdao");
    let count = trace.lock().unwrap().scripts.len();
    let mut settings = module.settings.clone();
    settings
        .save_website(Some("youdao"), "新网站", "https://example.org/?q={text}")
        .unwrap();
    module.update_settings(settings).unwrap();
    trace.lock().unwrap().tabs.get_mut("youdao").unwrap().ready = true;
    module.queue_fill("youdao");
    assert!(module.fills.is_empty());
    assert_eq!(trace.lock().unwrap().scripts.len(), count);
    assert!(!module.session.accepts(0, "youdao", old));
    assert_eq!(module.pending_text().unwrap().text, "text");
}
