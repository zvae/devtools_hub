use super::rows::{divider, hint, row, switch_row};
use crate::{
    hotkey::HotkeyAction,
    settings::Settings,
    shared::AppEvent,
    ui::{style::Palette, HubApp},
};
use devtools_translate::{engines::ENGINES, StorageClearKind};
use egui::Ui;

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
        switch_row(ui, palette, "启用翻译", &mut settings.translate_enabled);
        hint(
            ui,
            palette,
            "在独立窗口使用网页版翻译，无需 API Key；首次打开才加载网页，关闭后延时释放资源",
        );
        if !settings.translate_enabled {
            self.settings_view.translate_reset_confirm = false;
            return;
        }
        divider(ui, palette);
        self.hotkey_row(ui, palette, settings, HotkeyAction::Translate);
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
        let Some(module) = &mut self.translate else {
            return;
        };
        let mut config = module.settings().clone();
        let old = config.clone();
        divider(ui, palette);
        for engine in &ENGINES {
            let mut enabled = config.enabled_engines.iter().any(|id| id == engine.id);
            row(ui, engine.name, |ui| {
                if ui
                    .add_enabled(
                        !enabled || config.enabled_engines.len() > 1,
                        egui::Checkbox::without_text(&mut enabled),
                    )
                    .changed()
                {
                    config.toggle_engine(engine.id);
                }
            });
        }
        row(ui, "默认翻译引擎", |ui| {
            egui::ComboBox::from_id_salt("translate-default")
                .selected_text(
                    devtools_translate::engines::engine(&config.active_engine)
                        .unwrap()
                        .name,
                )
                .show_ui(ui, |ui| {
                    for id in &config.enabled_engines {
                        let engine = devtools_translate::engines::engine(id).unwrap();
                        ui.selectable_value(&mut config.active_engine, id.clone(), engine.name);
                    }
                });
        });
        row(ui, "关闭后释放资源", |ui| {
            ui.add(
                egui::DragValue::new(&mut config.idle_seconds)
                    .range(0..=3600)
                    .suffix(" 秒"),
            );
        });
        hint(ui, palette, "设为 0 秒可立即释放资源。有道、腾讯等网站请点击顶栏「复制原文」后粘贴；微软、DeepL、Google 同时尝试通过网址带入");
        if old != config {
            if let Err(error) = module.update_settings(config) {
                self.settings_view.message = Some(format!("保存翻译设置失败：{error:#}"));
            }
        }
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
