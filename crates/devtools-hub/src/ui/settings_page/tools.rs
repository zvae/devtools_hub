//! 工具分组：图标与名称、独立启用开关，以及不缩进的折叠设置。

use egui::{collapsing_header::CollapsingState, Align2, FontId, Rect, Sense, Ui, Vec2};

use super::rows::{divider, hint, hint_text, row, toggle};
use crate::settings::Settings;
use crate::ui::icons::{self, Icon};
use crate::ui::style::{self, Palette};
use crate::ui::widgets::centered_row;
use crate::ui::HubApp;

impl HubApp {
    pub(in crate::ui) fn tool_settings_section(
        &mut self,
        ui: &mut Ui,
        palette: &Palette,
        draft: &mut Settings,
    ) {
        for (index, tool) in devtools_tools::registrations().iter().enumerate() {
            if index > 0 {
                divider(ui, palette);
            }
            let config = draft.modules.entry(tool.id.into()).or_default();
            ui.push_id(tool.id, |ui| {
                let mut state = CollapsingState::load_with_default_open(
                    ui.ctx(),
                    ui.id().with("settings-details"),
                    false,
                );
                centered_row(ui, 40.0, |ui| {
                    // 标题与开关各自响应点击，切换启用状态不会顺带展开设置。
                    let (rect, response) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width() - 48.0, 40.0),
                        Sense::click(),
                    );
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, tool.name)
                    });
                    if response.clicked() {
                        state.toggle(ui);
                    }
                    if response.hovered() || response.has_focus() {
                        ui.painter()
                            .rect_filled(rect, style::SMALL_RADIUS, palette.field);
                    }
                    let icon = Rect::from_center_size(
                        egui::pos2(rect.left() + 14.0, rect.center().y),
                        Vec2::splat(26.0),
                    );
                    (tool.paint_icon)(ui, icon, palette);
                    ui.painter().text(
                        egui::pos2(rect.left() + 38.0, rect.center().y),
                        Align2::LEFT_CENTER,
                        tool.name,
                        FontId::proportional(style::TEXT_BODY),
                        if config.enabled {
                            palette.text
                        } else {
                            palette.secondary
                        },
                    );
                    icons::paint_centered(
                        ui.painter(),
                        Rect::from_center_size(
                            egui::pos2(rect.right() - 12.0, rect.center().y),
                            Vec2::splat(14.0),
                        ),
                        12.0,
                        if state.is_open() {
                            Icon::ChevronUp
                        } else {
                            Icon::ChevronDown
                        },
                        palette.weak,
                    );
                    response
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(tool.description);
                    ui.add_space(6.0);
                    ui.add_enabled_ui(config.version <= 1, |ui| {
                        let response = toggle(ui, &mut config.enabled, palette);
                        response.widget_info(|| {
                            egui::WidgetInfo::selected(
                                egui::WidgetType::Checkbox,
                                ui.is_enabled(),
                                config.enabled,
                                format!("启用{}", tool.name),
                            )
                        });
                    });
                });
                if !config.enabled && self.is_recording_tool_hotkey(tool.id) {
                    self.cancel_hotkey_recording();
                }
                state.show_body_unindented(ui, |ui| {
                    if config.version > 1 {
                        ui.label(hint_text(
                            "工具配置来自较新版本或已损坏，原始值只读保留",
                            palette.warn,
                        ));
                    } else if !config.enabled {
                        hint(ui, palette, "启用后可设置快捷键和工具选项");
                    } else {
                        self.tool_hotkey_row(
                            ui,
                            palette,
                            tool.id,
                            "全局快捷键",
                            tool.default_hotkey,
                            config,
                        );
                        // 仅展开并启用的工具才创建实例，保留其他工具的惰性加载。
                        if let Err(error) = self.tools.settings_ui(tool.id, ui, config) {
                            ui.label(hint_text(error, palette.warn));
                        }
                        self.tools.save_config(tool.id, config);
                    }
                    ui.add_space(6.0);
                });
            });
        }
    }
    pub(super) fn tool_shortcuts_section(
        &mut self,
        ui: &mut Ui,
        palette: &Palette,
        draft: &mut Settings,
    ) {
        hint(ui, palette, "点击录制后按下组合键；删除后不再占用该快捷键");
        for (index, tool) in devtools_tools::registrations().iter().enumerate() {
            if index > 0 {
                divider(ui, palette);
            }
            let config = draft.modules.entry(tool.id.into()).or_default();
            ui.push_id(tool.id, |ui| {
                if config.version > 1 {
                    row(ui, tool.name, |ui| {
                        ui.label(hint_text("配置只读", palette.warn));
                    });
                    return;
                }
                ui.add_enabled_ui(config.enabled, |ui| {
                    self.tool_hotkey_row(
                        ui,
                        palette,
                        tool.id,
                        tool.name,
                        tool.default_hotkey,
                        config,
                    );
                });
                if !config.enabled {
                    hint(ui, palette, "启用工具后可设置快捷键");
                }
            });
        }
    }
}
