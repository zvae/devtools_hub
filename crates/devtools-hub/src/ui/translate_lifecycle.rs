use super::HubApp;

impl HubApp {
    pub(super) fn sync_translate_module(&mut self) {
        if self.settings.translate_enabled && devtools_translate::availability().is_ok() {
            if self.translate.is_none() {
                match devtools_translate::TranslateModule::new(
                    &self.data_dir,
                    self.translate_host.clone(),
                    self.translate_storage.clone(),
                ) {
                    Ok(module) => self.translate = Some(module),
                    Err(error) => self.show_toast(format!("初始化翻译失败：{error:#}")),
                }
            }
        } else if let Some(mut module) = self.translate.take() {
            if let Err(error) = module.shutdown() {
                self.show_toast(format!("保存翻译设置失败：{error:#}"));
            }
        }
        self.apply_hotkey(crate::hotkey::HotkeyAction::Translate);
    }
    pub(super) fn open_translate(&mut self, text: Option<String>) {
        if let Err(error) = devtools_translate::availability() {
            self.translate_error(error);
            return;
        }
        if !self.settings.translate_enabled {
            self.translate_error(anyhow::anyhow!("请先在设置中启用翻译"));
            return;
        }
        self.sync_translate_module();
        self.startup_hide_pending = false;
        let result = self.translate.as_mut().map(|module| module.activate(text));
        if let Some(Err(error)) = result {
            self.translate_error(error);
        }
    }
    pub(super) fn translate_event(&mut self, event: devtools_translate::TranslateEvent) {
        if let Some(module) = &mut self.translate {
            if let Err(error) = module.handle_event(event) {
                self.translate_error(error);
            }
        }
    }
    pub(super) fn translate_menu_command(&mut self, id: &str) -> bool {
        if !id.starts_with("translate-engine:") {
            return false;
        }
        if let Some(module) = &mut self.translate {
            if let Err(error) = module.menu_command(id) {
                self.translate_error(error);
            }
        }
        true
    }
    pub(super) fn poll_translate(&mut self) {
        if let Some(module) = &mut self.translate {
            module.poll();
        }
    }
    fn translate_error(&mut self, error: anyhow::Error) {
        tracing::warn!("翻译：{error:#}");
        if let Some(module) = &mut self.translate {
            if module.is_visible() {
                module.report_error(&format!("{error:#}"));
                return;
            }
        }
        crate::controller::show_panel(&self.shared, true);
        self.show_toast(format!("翻译：{error:#}"));
    }
}
