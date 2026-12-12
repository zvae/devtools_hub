use super::HubApp;

impl HubApp {
    pub(super) fn on_translate_hotkey(&mut self) {
        use crate::{
            hotkey::HotkeyAction,
            platform::{keyboard, workspace},
            selection,
        };
        // 聚焦时仍是收起快捷键，不能先复制网页中的选区而变成一次新的翻译。
        if !self.settings.translate_enabled
            || self
                .translate
                .as_ref()
                .is_some_and(|module| module.is_focused() || module.storage_busy())
            || workspace::is_self_active()
        {
            self.open_translate(None);
            return;
        }
        self.accessibility_ok = keyboard::accessibility_trusted(false);
        let text = if self.accessibility_ok {
            let keycode = keyboard::copy_keycode();
            // 用户可以把翻译热键设成 ⌘C / Ctrl+C，临时注销以免模拟复制递归触发自身。
            if let Some(hotkeys) = &mut self.hotkeys {
                hotkeys.suspend(HotkeyAction::Translate);
            }
            let text = selection::capture_text(&self.shared, &self.pasteboard(), || {
                keyboard::post_copy(keycode)
            });
            self.apply_hotkey(HotkeyAction::Translate);
            text
        } else {
            None
        };
        // capture 完成并恢复剪贴板之后才允许窗口 / Dock 激活策略改变焦点。
        self.open_translate(text);
    }
    pub(super) fn sync_translate_module(&mut self) {
        if self.settings.translate_enabled {
            let has_websites = self
                .translate
                .as_ref()
                .map(|module| module.settings().can_enable())
                .unwrap_or_else(|| {
                    devtools_translate::TranslateSettings::load(&self.data_dir)
                        .is_ok_and(|settings| settings.can_enable())
                });
            if !has_websites {
                self.settings.translate_enabled = false;
                self.shared.apply_settings(&self.settings);
                if let Some(tray) = &self.tray {
                    tray.sync(&self.settings);
                }
                if let Err(error) = self.settings.save(&self.data_dir) {
                    self.show_toast(format!("保存翻译开关失败：{error:#}"));
                }
            }
        }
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
        if !self.settings.translate_enabled {
            self.translate_error(anyhow::anyhow!("请先添加翻译网站后再启用翻译"));
            return;
        }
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
        if !id.starts_with("translate-engine:") && !id.starts_with("translate-settings:") {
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
        if self.settings.translate_enabled
            && self
                .translate
                .as_ref()
                .is_some_and(|module| !module.settings().can_enable())
        {
            self.sync_translate_module();
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn empty_website_catalog_turns_off_persisted_enable_flag_and_can_be_repopulated_while_off() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = devtools_translate::TranslateSettings::default();
        config.websites.clear();
        config.normalize();
        config.save(dir.path()).unwrap();
        let settings = crate::settings::Settings {
            translate_enabled: true,
            ..Default::default()
        };
        let shared = crate::shared::Shared::new(&settings);
        let mut app = HubApp::build(
            egui::Context::default(),
            shared,
            devtools_clipboard::Store::open(dir.path()).unwrap(),
            dir.path().into(),
            settings,
        );
        app.sync_translate_module();
        assert!(!app.settings.translate_enabled);
        assert!(app.translate.is_none());
        assert!(
            !crate::settings::Settings::load(dir.path())
                .unwrap()
                .translate_enabled
        );
        config
            .save_website(None, "新的翻译网站", "https://example.org/?text={text}")
            .unwrap();
        config.save(dir.path()).unwrap();
        app.sync_translate_module();
        assert!(app.translate.is_none(), "添加网站后仍由用户主动启用");
        app.settings.translate_enabled = true;
        app.sync_translate_module();
        assert!(app.translate.is_some());
        assert!(app.translate.as_ref().unwrap().settings().can_enable());
        assert!(!app.translate.as_ref().unwrap().is_visible());
    }
}
