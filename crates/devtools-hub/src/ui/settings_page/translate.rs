use super::rows::{divider, hint, row, switch_row};
use crate::{
    hotkey::HotkeyAction,
    settings::Settings,
    shared::AppEvent,
    ui::{style::Palette, HubApp},
};
use devtools_translate::{StorageClearKind, TranslateSettings};
use egui::Ui;

#[derive(Default)]
pub(super) struct WebsiteDraft {
    open: bool,
    id: Option<String>,
    name: String,
    url: String,
    error: Option<String>,
}

impl HubApp {
    pub(super) fn translate_section(
        &mut self,
        ui: &mut Ui,
        palette: &Palette,
        settings: &mut Settings,
    ) {
        if let Err(error) = devtools_translate::availability() {
            hint(ui, palette, &error.to_string());
            return;
        }
        let mut config = if let Some(module) = &self.translate {
            module.settings().clone()
        } else if let Some(config) = &self.settings_view.translate_config {
            config.clone()
        } else {
            match TranslateSettings::load(&self.data_dir) {
                Ok(config) => config,
                Err(error) => {
                    settings.translate_enabled = false;
                    hint(ui, palette, &format!("读取翻译网站失败：{error:#}"));
                    return;
                }
            }
        };
        let old = config.clone();
        if !config.can_enable() {
            settings.translate_enabled = false;
        }
        ui.add_enabled_ui(config.can_enable(), |ui| {
            switch_row(ui, palette, "启用翻译", &mut settings.translate_enabled);
        });
        hint(
            ui,
            palette,
            if config.can_enable() {
                "在独立窗口使用网页版翻译，无需 API Key；首次打开才加载网页，关闭后延时释放资源"
            } else {
                "暂无翻译网站，请先添加网站后再启用翻译"
            },
        );
        if !settings.translate_enabled {
            self.settings_view.translate_reset_confirm = false;
        }
        ui.add_enabled_ui(settings.translate_enabled, |ui| {
            divider(ui, palette);
            self.shortcut_link(ui, palette, settings, HotkeyAction::Translate);
            hint(ui, palette, "在其他应用中选中文字后按快捷键，会先读取选区再打开翻译；无选区时照常打开，翻译窗口已聚焦时再次按下会收起");
            if crate::platform::PASTE_NEEDS_PERMISSION {
                hint(ui, palette, "读取选中文字需要系统“辅助功能”权限，与中键翻译使用相同权限");
            }
            divider(ui, palette);
            switch_row(
                ui,
                palette,
                "中键面板翻译选中文字",
                &mut settings.translate_quick_action,
            );
            row(ui, "打开翻译", |ui| {
                if ui.button("立即翻译…").clicked() {
                    self.shared.post(AppEvent::ShowTranslate(None));
                }
            });
        });
        divider(ui, palette);
        websites(
            ui,
            palette,
            &mut config,
            &mut self.settings_view.translate_custom,
        );
        if !config.can_enable() {
            settings.translate_enabled = false;
        }
        row(ui, "默认翻译网站", |ui| {
            let choices: Vec<_> = config
                .enabled_engines
                .iter()
                .filter_map(|id| config.engine(id))
                .map(|engine| (engine.id.to_string(), engine.name.to_string()))
                .collect();
            let selected = config
                .engine(&config.active_engine)
                .map(|engine| engine.name)
                .unwrap_or("暂无网站")
                .to_string();
            ui.add_enabled_ui(config.can_enable(), |ui| {
                egui::ComboBox::from_id_salt("translate-default")
                    .selected_text(selected)
                    .show_ui(ui, |ui| {
                        for (id, name) in choices {
                            ui.selectable_value(&mut config.active_engine, id, name);
                        }
                    });
            });
        });
        divider(ui, palette);
        switch_row(ui, palette, "自动填入选中文字", &mut config.auto_fill);
        hint(ui, palette, "支持默认网址的有道、腾讯和搜狗文本输入框；页面加载稍慢时会等待重试。未能填入时保留「复制原文」，不会自动覆盖剪贴板");
        switch_row(ui, palette, "精简翻译网页", &mut config.compact_mode);
        hint(
            ui,
            palette,
            "可选隐藏默认网站的侧边导航或页脚，关闭后恢复；仅在网址未更改时生效",
        );
        row(ui, "关闭后释放资源", |ui| {
            ui.add(
                egui::DragValue::new(&mut config.idle_seconds)
                    .range(0..=3600)
                    .suffix(" 秒"),
            );
        });
        hint(ui, palette, "设为 0 秒可立即释放资源。微软、DeepL、Google 的默认网址和包含 {text} 的网址模板会尝试带入原文");
        if old != config {
            let saved = if let Some(module) = &mut self.translate {
                module.update_settings(config.clone())
            } else {
                config.save(&self.data_dir)
            };
            if let Err(error) = saved {
                self.settings_view.message = Some(format!("保存翻译设置失败：{error:#}"));
                self.settings_view.translate_config = Some(old);
            } else {
                self.settings_view.translate_config = Some(config);
            }
        } else {
            self.settings_view.translate_config = Some(config);
        }
        let Some(module) = &mut self.translate else {
            return;
        };
        divider(ui, palette);
        let busy = module.storage_busy();
        let mut clear = None;
        row(ui, "网页数据", |ui| {
            if ui
                .add_enabled(!busy, egui::Button::new("清除缓存"))
                .clicked()
            {
                clear = Some(StorageClearKind::Cache);
            }
            if ui
                .add_enabled(!busy, egui::Button::new("重置全部网页数据…"))
                .clicked()
            {
                self.settings_view.translate_reset_confirm = true;
            }
        });
        hint(
            ui,
            palette,
            if busy {
                "正在清理网页数据，完成前暂时无法打开翻译"
            } else {
                "清除缓存保留登录态；重置全部数据会关闭翻译窗口并退出所有网页账号"
            },
        );
        if let Some(message) = module.storage_message() {
            hint(ui, palette, &message);
        }
        if self.settings_view.translate_reset_confirm {
            ui.horizontal_wrapped(|ui| {
                ui.label("确认退出全部账号并删除翻译网页数据？");
                if ui
                    .add_enabled(!busy, egui::Button::new("确认重置"))
                    .clicked()
                {
                    self.settings_view.translate_reset_confirm = false;
                    clear = Some(StorageClearKind::All);
                }
                if ui.button("取消").clicked() {
                    self.settings_view.translate_reset_confirm = false;
                }
            });
        }
        if let Some(kind) = clear {
            if let Err(error) = module.clear_storage(kind) {
                self.settings_view.message = Some(format!("清理网页数据失败：{error:#}"));
            }
        }
    }
}

fn websites(
    ui: &mut Ui,
    palette: &Palette,
    config: &mut TranslateSettings,
    draft: &mut WebsiteDraft,
) {
    for engine in config.websites.clone() {
        let mut enabled = config.enabled_engines.contains(&engine.id);
        row(ui, &engine.name, |ui| {
            if ui
                .add_enabled(
                    !enabled || config.enabled_engines.len() > 1,
                    egui::Checkbox::without_text(&mut enabled),
                )
                .changed()
            {
                config.toggle_engine(&engine.id);
            }
            if ui.small_button("编辑").clicked() {
                *draft = WebsiteDraft {
                    open: true,
                    id: Some(engine.id.clone()),
                    name: engine.name.clone(),
                    url: engine.url.clone(),
                    error: None,
                };
            }
            if ui.small_button("删除").clicked() {
                config.remove_website(&engine.id);
                if draft.id.as_deref() == Some(&engine.id) {
                    *draft = WebsiteDraft::default();
                }
            }
        });
    }
    row(ui, "翻译网站", |ui| {
        if ui
            .add_enabled(config.websites.len() < 24, egui::Button::new("添加网站…"))
            .clicked()
        {
            *draft = WebsiteDraft {
                open: true,
                ..Default::default()
            };
        }
    });
    if !draft.open {
        return;
    }
    row(ui, "名称", |ui| {
        ui.add(
            super::super::style::text_field(&mut draft.name)
                .hint_text("例如：我的词典")
                .desired_width(ui.available_width()),
        );
    });
    row(ui, "网址模板", |ui| {
        ui.add(
            super::super::style::text_field(&mut draft.url)
                .hint_text("https://example.com/?text={text}")
                .desired_width(ui.available_width()),
        );
    });
    hint(ui, palette, "可在路径、查询参数或片段中使用 {text}，原文会编码后发送到该网址。默认网址保留原有自动带入能力；改为其他不含占位符的网址时，只打开首页并提供「复制原文」");
    if let Some(error) = &draft.error {
        hint(ui, palette, error);
    }
    ui.horizontal(|ui| {
        if ui.button("保存网站").clicked() {
            match config.save_website(draft.id.as_deref(), &draft.name, &draft.url) {
                Ok(_) => *draft = WebsiteDraft::default(),
                Err(error) => draft.error = Some(error.to_string()),
            }
        }
        if ui.button("取消").clicked() {
            *draft = WebsiteDraft::default();
        }
    });
}
