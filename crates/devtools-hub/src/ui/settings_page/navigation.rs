//! 设置分类与功能模块导航。滚动区域按分类和模块使用独立 ID。

use egui::{Align2, FontId, Response, RichText, Sense, Ui, Vec2};

use crate::ui::icons::{self, Icon};
use crate::ui::style::{self, Palette};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(in crate::ui) enum Category {
    #[default]
    General,
    Clipboard,
    Shortcuts,
    Modules,
    Privacy,
    Data,
    About,
}

impl Category {
    pub const ALL: [Self; 7] = [
        Self::General,
        Self::Clipboard,
        Self::Shortcuts,
        Self::Modules,
        Self::Privacy,
        Self::Data,
        Self::About,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::General => "通用与外观",
            Self::Clipboard => "剪贴板",
            Self::Shortcuts => "快捷键与交互",
            Self::Modules => "功能模块",
            Self::Privacy => "隐私与排除",
            Self::Data => "数据管理",
            Self::About => "关于与更新",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::General => "调整启动方式、面板布局和窗口外观",
            Self::Clipboard => "管理记录、粘贴行为、分类标签和列表",
            Self::Shortcuts => "集中管理全局快捷键与鼠标中键入口",
            Self::Modules => "按功能配置文件搜索、翻译、截屏与工具",
            Self::Privacy => "决定哪些应用和内容不进入剪贴板历史",
            Self::Data => "查看存储占用，管理本机历史数据",
            Self::About => "查看版本信息并获取更新",
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::General => Icon::Gear,
            Self::Clipboard => Icon::Document,
            Self::Shortcuts => Icon::Keyboard,
            Self::Modules => Icon::Box,
            Self::Privacy => Icon::Shield,
            Self::Data => Icon::Folder,
            Self::About => Icon::Info,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(in crate::ui) enum ModulePage {
    #[default]
    Search,
    Translate,
    Snip,
    Tools,
}

impl ModulePage {
    pub const ALL: [Self; 4] = [Self::Search, Self::Translate, Self::Snip, Self::Tools];

    pub fn title(self) -> &'static str {
        match self {
            Self::Search => "文件搜索",
            Self::Translate => "翻译",
            Self::Snip => "截屏与贴图",
            Self::Tools => "工具",
        }
    }
}

pub(super) fn category_button(
    ui: &mut Ui,
    category: Category,
    selected: bool,
    palette: &Palette,
) -> Response {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 40.0), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            ui.is_enabled(),
            selected,
            category.title(),
        )
    });
    let color = if selected {
        palette.accent
    } else {
        palette.text
    };
    if selected || response.hovered() {
        ui.painter().rect_filled(
            rect,
            style::SMALL_RADIUS,
            if selected {
                palette.accent.gamma_multiply(0.13)
            } else {
                palette.field
            },
        );
    }
    icons::paint_centered(
        ui.painter(),
        egui::Rect::from_center_size(
            egui::pos2(rect.left() + 18.0, rect.center().y),
            Vec2::splat(18.0),
        ),
        17.0,
        category.icon(),
        color,
    );
    ui.painter().text(
        egui::pos2(rect.left() + 36.0, rect.center().y),
        Align2::LEFT_CENTER,
        category.title(),
        FontId::proportional(13.0),
        color,
    );
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub(super) fn sidebar_footer(ui: &mut Ui, palette: &Palette) {
    ui.vertical_centered(|ui| {
        ui.label(RichText::new("设置即时生效").size(11.0).color(palette.weak));
        ui.label(
            RichText::new(format!("v{}", crate::update::CURRENT_VERSION))
                .size(11.0)
                .color(palette.faint),
        );
    });
}
