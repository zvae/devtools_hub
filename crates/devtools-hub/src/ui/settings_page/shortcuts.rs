//! 全局和工具快捷键共用录制、删除、恢复默认及取消逻辑。

use egui::{Key, Ui};

use super::rows::{hint, hint_text, row};
use crate::hotkey::{self, HotkeyAction};
use crate::keys;
use crate::settings::Settings;
use crate::ui::icons::Icon;
use crate::ui::style::Palette;
use crate::ui::widgets::{icon_button, keycaps};
use crate::ui::HubApp;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ShortcutTarget {
    Host(HotkeyAction),
    Tool(&'static str),
}

impl HubApp {
    pub(super) fn hotkey_row(
        &mut self,
        ui: &mut Ui,
        palette: &Palette,
        settings: &mut Settings,
        action: HotkeyAction,
    ) {
        let default = Settings::default().hotkey(action).to_owned();
        self.shortcut_row(
            ui,
            palette,
            ShortcutTarget::Host(action),
            action.label(),
            settings.hotkey_mut(action),
            &default,
        );
    }

    pub(super) fn tool_hotkey_row(
        &mut self,
        ui: &mut Ui,
        palette: &Palette,
        id: &'static str,
        label: &str,
        default: &str,
        config: &mut devtools_module_api::ModuleSettings,
    ) {
        let mut value = config.hotkey.clone().unwrap_or_else(|| default.into());
        let old = value.clone();
        self.shortcut_row(
            ui,
            palette,
            ShortcutTarget::Tool(id),
            label,
            &mut value,
            default,
        );
        if value != old {
            config.hotkey = Some(value);
        }
    }

    fn shortcut_row(
        &mut self,
        ui: &mut Ui,
        palette: &Palette,
        target: ShortcutTarget,
        label: &str,
        value: &mut String,
        default: &str,
    ) {
        let name = match target {
            ShortcutTarget::Host(_) => label,
            ShortcutTarget::Tool(id) => {
                devtools_tools::descriptor(id).map_or(label, |tool| tool.name)
            }
        };
        if self.settings_view.recording_hotkey == Some(target) {
            row(ui, label, |ui| {
                ui.label(hint_text("请按下新的组合键…", palette.accent));
            });
            hint(
                ui,
                palette,
                &format!(
                    "需要包含 {} 中的至少一个（F1–F12 可以单独使用），{} 取消",
                    keys::MODIFIER_HINT,
                    keys::ESCAPE
                ),
            );
            let pressed = ui.input(|input| {
                input.events.iter().find_map(|event| match event {
                    egui::Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } => Some((*key, *modifiers)),
                    _ => None,
                })
            });
            match pressed {
                Some((Key::Escape, _)) => self.cancel_hotkey_recording(),
                Some((key, modifiers)) => {
                    if let Some(spec) = hotkey::from_egui(modifiers, key) {
                        let unchanged = *value == spec;
                        *value = spec;
                        self.settings_view.recording_hotkey = None;
                        if unchanged {
                            self.restore_hotkey(target);
                        }
                    }
                }
                None => {}
            }
        } else {
            row(ui, label, |ui| {
                let record = ui.button("录制");
                if matches!(target, ShortcutTarget::Tool(_)) {
                    record.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::WidgetType::Button,
                            ui.is_enabled(),
                            format!("录制{name}快捷键"),
                        )
                    });
                }
                if record.clicked() {
                    self.cancel_hotkey_recording();
                    self.settings_view.recording_hotkey = Some(target);
                    if let Some(service) = &mut self.hotkeys {
                        match target {
                            ShortcutTarget::Host(action) => service.suspend(action),
                            ShortcutTarget::Tool(id) => service.suspend_tool(id),
                        }
                    }
                }
                if !value.trim().is_empty() {
                    let delete = icon_button(ui, Icon::Trash, false, palette)
                        .on_hover_text("删除快捷键，之后这个功能不再有快捷键");
                    delete.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::WidgetType::Button,
                            ui.is_enabled(),
                            format!("删除{name}快捷键"),
                        )
                    });
                    if delete.clicked() {
                        value.clear();
                    }
                }
                let parts = hotkey::display_parts(value);
                if parts.is_empty() {
                    ui.label(hint_text("未设置", palette.faint));
                } else {
                    let keys: Vec<&str> = parts.iter().map(String::as_str).collect();
                    keycaps(ui, &keys, palette);
                }
            });
            let restore = if default.is_empty() {
                "恢复默认（未设置）".into()
            } else {
                format!("恢复默认 {}", hotkey::display(default))
            };
            if value != default && ui.link(egui::RichText::new(restore).size(11.5)).clicked() {
                *value = default.into();
            }
        }
        let error = match target {
            ShortcutTarget::Host(action) => self.hotkey_errors[action.index()].as_ref(),
            ShortcutTarget::Tool(id) => self.tool_hotkey_errors.get(id),
        };
        if let Some(error) = error {
            ui.label(hint_text(error, palette.warn));
        }
    }

    pub(in crate::ui) fn cancel_hotkey_recording(&mut self) {
        if let Some(target) = self.settings_view.recording_hotkey.take() {
            self.restore_hotkey(target);
        }
    }

    fn restore_hotkey(&mut self, target: ShortcutTarget) {
        match target {
            ShortcutTarget::Host(action) => self.apply_hotkey(action),
            ShortcutTarget::Tool(_) => self.sync_tool_hotkeys(),
        }
    }

    pub(in crate::ui) fn is_recording_tool_hotkey(&self, id: &'static str) -> bool {
        self.settings_view.recording_hotkey == Some(ShortcutTarget::Tool(id))
    }
}
