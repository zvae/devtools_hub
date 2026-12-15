//! 外观中的浅色、深色、跟随系统三段式图标选择器。

use egui::{Rect, Sense, Stroke, Ui, Vec2};

use crate::settings::ThemeMode;
use crate::ui::icons::{self, Icon};
use crate::ui::style::{self, Palette};

pub(super) fn selector(ui: &mut Ui, palette: &Palette, mode: &mut ThemeMode) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(106.0, 36.0), Sense::hover());
    ui.painter().add(style::continuous_rect(
        rect,
        style::CAPSULE.into(),
        palette.field,
        Stroke::new(1.0, palette.card_stroke),
    ));
    for (index, (theme, icon, label)) in [
        (ThemeMode::Light, Icon::Sun, "浅色"),
        (ThemeMode::Dark, Icon::Moon, "深色"),
        (ThemeMode::System, Icon::Monitor, "跟随系统"),
    ]
    .into_iter()
    .enumerate()
    {
        let button = Rect::from_min_size(
            rect.min + Vec2::new(3.0 + index as f32 * 34.0, 3.0),
            Vec2::splat(30.0),
        );
        let response = ui.interact(button, ui.id().with(("theme", index)), Sense::click());
        response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::RadioButton,
                ui.is_enabled(),
                *mode == theme,
                label,
            )
        });
        if response.clicked() {
            *mode = theme;
        }
        let selected = *mode == theme;
        if selected || response.hovered() {
            ui.painter().rect_filled(
                button,
                style::CAPSULE,
                if selected {
                    palette.card
                } else {
                    palette.card_hover
                },
            );
        }
        icons::paint_centered(
            ui.painter(),
            button,
            17.0,
            icon,
            if selected { palette.text } else { palette.weak },
        );
        response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(label);
    }
}
