//! 经典长页：沿用原有分组顺序与就地编辑快捷键的方式，共用现有设置控件。

use egui::{Align, Ui};

use super::{middle_click_section, record_section, rows, section, Reveal};
use crate::hotkey::HotkeyAction;
use crate::settings::Settings;
use crate::ui::{style::Palette, HubApp};

impl HubApp {
    pub(super) fn classic_settings_ui(
        &mut self,
        ui: &mut Ui,
        palette: &Palette,
        settings: &mut Settings,
        reveal: &Reveal,
        open_url: &mut Option<String>,
    ) {
        let _scroll = egui::ScrollArea::vertical()
            .id_salt("settings-classic-content")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                section(ui, palette, "通用", |ui| {
                    self.hotkey_row(ui, palette, settings, HotkeyAction::Panel);
                    rows::divider(ui, palette);
                    self.general_section(ui, palette, settings);
                    rows::divider(ui, palette);
                    rows::switch_row(
                        ui,
                        palette,
                        "自动检查更新",
                        &mut settings.auto_check_updates,
                    );
                });
                section(ui, palette, "外观", |ui| {
                    self.layout_settings_section(ui, palette, settings)
                });
                section(ui, palette, "粘贴", |ui| {
                    self.paste_section(ui, palette, settings)
                });
                section(ui, palette, "鼠标中键", |ui| {
                    middle_click_section(ui, palette, settings)
                });
                section(ui, palette, "文件搜索", |ui| {
                    self.search_section(ui, palette, settings)
                });
                let translate = section(ui, palette, "翻译", |ui| {
                    self.translate_section(ui, palette, settings)
                });
                if reveal.translate {
                    translate.scroll_to_me(Some(Align::Min));
                }
                let snip = section(ui, palette, "截屏与贴图", |ui| {
                    self.snip_section(ui, palette, settings)
                });
                if reveal.snip {
                    snip.scroll_to_me(Some(Align::Min));
                }
                section(ui, palette, "记录", |ui| {
                    record_section(ui, palette, settings)
                });
                section(ui, palette, "隐私与排除规则", |ui| {
                    self.rules_section(ui, palette, settings)
                });
                let tabs = section(ui, palette, "分类标签", |ui| {
                    self.tabs_section(ui, palette, settings)
                });
                if reveal.tabs {
                    tabs.scroll_to_me(Some(Align::Min));
                }
                section(ui, palette, "工具", |ui| {
                    self.tool_settings_section(ui, palette, settings)
                });
                section(ui, palette, "列表", |ui| self.lists_section(ui, palette));
                section(ui, palette, "数据", |ui| self.data_section(ui, palette));
                ui.add_space(16.0);
                let about = ui.vertical_centered(|ui| {
                    *open_url = self.about_section(ui, palette, settings);
                });
                if reveal.update {
                    about.response.scroll_to_me(Some(Align::Max));
                }
                ui.add_space(16.0);
            });
        #[cfg(test)]
        {
            self.settings_view.content_scroll = Some((_scroll.id, _scroll.state.offset.y));
        }
    }
}
