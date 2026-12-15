//! 经典长页：沿用原有分组顺序与就地编辑快捷键的方式，共用现有设置控件。

use egui::{Align, Rect, Ui};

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
        header_bottom: f32,
    ) {
        let area = ui.max_rect();
        let _scroll = egui::ScrollArea::vertical()
            .id_salt("settings-classic-content")
            .scroll_bar_rect(area.with_min_y(header_bottom))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // 内容可以滚到标题栏后面由玻璃模糊，但可见区域从标题栏下边缘开始；
                // 不能再留出分类视图那样的 8 点空隙，否则背景会透出一条横带。
                let clip = ui
                    .clip_rect()
                    .intersect(Rect::everything_below(header_bottom));
                ui.set_clip_rect(clip);
                // 初始位置与分类视图一致：标题栏下方 8 点，再加 section 自己的间距。
                ui.add_space((header_bottom + 8.0 - area.top()).max(0.0));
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
