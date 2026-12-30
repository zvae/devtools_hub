//! 截屏遮罩工具栏的 `egui` 渲染壳：布局、按钮项、提示文案与 Tooltip 位置全部复用 `snip::toolbar`。

use egui::{
    pos2, vec2, Color32, CornerRadius, FontId, Id, LayerId, Order, Painter, Rect, Sense, Shadow,
    Stroke, StrokeKind, Ui,
};

pub(super) use crate::snip::toolbar::{
    layout, BarAction, BarState, Bars, Mode, ACCENT, BAR_FILL, BAR_STROKE, HOVER, ICON,
    ICON_DISABLED, RADIUS, TIP_FILL, TIP_RADIUS, TIP_STROKE, TIP_TEXT,
};
use crate::snip::toolbar::{main_buttons, prop_buttons, tooltip_rect, PropVisual};
use crate::ui::icons::{self, Icon};

/// 绘制工具栏，返回点击的操作。
pub(super) fn show(ui: &Ui, painter: &Painter, bars: &Bars, state: &BarState) -> Option<BarAction> {
    let mut action = None;
    let mut tip: Option<(Rect, Rect, bool, String)> = None;
    let props_below_main = bars.props_below_main();

    paint_bar(painter, bars.main);
    let (main_btns, main_seps) = main_buttons(bars, state);
    for sep_x in main_seps {
        separator(painter, sep_x, bars.main);
    }
    for (index, btn) in main_btns.into_iter().enumerate() {
        let (clicked, hovered) = button(
            ui,
            painter,
            btn.rect,
            ("snip-bar", index),
            btn.icon,
            btn.enabled,
            btn.selected,
        );
        if hovered {
            tip = Some((btn.rect, bars.main, !props_below_main, btn.hint));
        }
        if clicked {
            action = Some(btn.action);
        }
    }

    if let Some(props_rect) = bars.props {
        paint_bar(painter, props_rect);
        let (prop_btns, prop_seps) = prop_buttons(bars, state);
        for sep_x in prop_seps {
            separator(painter, sep_x, props_rect);
        }
        for (index, btn) in prop_btns.into_iter().enumerate() {
            let id = ("snip-props", index);
            match btn.visual {
                PropVisual::Icon(icon) => {
                    let (clicked, hovered) =
                        button(ui, painter, btn.rect, id, icon, true, btn.selected);
                    if hovered {
                        if let Some(hint) = btn.hint {
                            tip = Some((btn.rect, props_rect, props_below_main, hint.to_owned()));
                        }
                    }
                    if clicked {
                        action = Some(btn.action);
                    }
                }
                PropVisual::SizeDot(radius) => {
                    let (clicked, hovered) =
                        size_button(ui, painter, btn.rect, id, radius, btn.selected);
                    if hovered {
                        if let Some(hint) = btn.hint {
                            tip = Some((btn.rect, props_rect, props_below_main, hint.to_owned()));
                        }
                    }
                    if clicked {
                        action = Some(btn.action);
                    }
                }
                PropVisual::ColorSwatch(color) => {
                    if color_swatch(ui, painter, btn.rect, id, color, btn.selected) {
                        action = Some(btn.action);
                    }
                }
            }
        }
    }
    if let Some((button_rect, bar_rect, prefer_below, text)) = tip {
        paint_tooltip(ui.ctx(), button_rect, bar_rect, prefer_below, &text);
    }
    action
}

/// 浅色圆角条与阴影。
fn paint_bar(painter: &Painter, rect: Rect) {
    let radius = CornerRadius::same(RADIUS as u8);
    painter.add(
        Shadow {
            offset: [0, 2],
            blur: 10,
            spread: 0,
            color: Color32::from_black_alpha(60),
        }
        .as_shape(rect, radius),
    );
    painter.rect(
        rect,
        radius,
        BAR_FILL,
        Stroke::new(1.0, BAR_STROKE),
        StrokeKind::Inside,
    );
}

fn separator(painter: &Painter, center_x: f32, bar: Rect) {
    painter.line_segment(
        [
            pos2(center_x, bar.top() + 9.0),
            pos2(center_x, bar.bottom() - 9.0),
        ],
        Stroke::new(1.0, BAR_STROKE),
    );
}

/// 图标按钮，返回 `(是否被点击, 是否悬停)`（不可用时不响应点击）。
#[allow(clippy::too_many_arguments)]
fn button(
    ui: &Ui,
    painter: &Painter,
    rect: Rect,
    id: impl std::hash::Hash + std::fmt::Debug,
    icon: Icon,
    enabled: bool,
    selected: bool,
) -> (bool, bool) {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(rect, Id::new(id), sense);
    let inner = rect.shrink(2.0);
    if selected {
        painter.rect_filled(inner, 5.0, ACCENT.gamma_multiply(0.16));
    } else if enabled && response.hovered() {
        painter.rect_filled(inner, 5.0, HOVER);
    }
    let color = if !enabled {
        ICON_DISABLED
    } else if selected {
        ACCENT
    } else {
        ICON
    };
    icons::paint_centered(painter, rect, 17.0, icon, color);
    (enabled && response.clicked(), response.hovered())
}

/// 粗细按钮：圆点的大小表示档位。
fn size_button(
    ui: &Ui,
    painter: &Painter,
    rect: Rect,
    id: impl std::hash::Hash + std::fmt::Debug,
    radius: f32,
    selected: bool,
) -> (bool, bool) {
    let response = ui.interact(rect, Id::new(id), Sense::click());
    if selected {
        painter.rect_filled(rect.shrink(2.0), 5.0, ACCENT.gamma_multiply(0.16));
    } else if response.hovered() {
        painter.rect_filled(rect.shrink(2.0), 5.0, HOVER);
    }
    let color = if selected { ACCENT } else { ICON };
    painter.circle_filled(rect.center(), radius, color);
    (response.clicked(), response.hovered())
}

/// 轻量浅色工具栏提示浮层：与工具栏同色系，细淡描边与柔和阴影，避免黑底白框的割裂感。
fn paint_tooltip(
    ctx: &egui::Context,
    button_rect: Rect,
    bar_rect: Rect,
    prefer_below: bool,
    text: &str,
) {
    let screen = ctx.viewport_rect();
    let painter = ctx.layer_painter(LayerId::new(Order::Tooltip, Id::new("snip-bar-tooltip")));
    let galley = painter.layout_no_wrap(text.to_owned(), FontId::proportional(11.5), TIP_TEXT);
    let size = galley.size() + vec2(14.0, 7.0);
    let rect = tooltip_rect(button_rect, bar_rect, screen, size, prefer_below);
    let radius = CornerRadius::same(TIP_RADIUS as u8);
    painter.add(
        Shadow {
            offset: [0, 2],
            blur: 8,
            spread: 0,
            color: Color32::from_black_alpha(34),
        }
        .as_shape(rect, radius),
    );
    painter.rect(
        rect,
        radius,
        TIP_FILL,
        Stroke::new(1.0, TIP_STROKE),
        StrokeKind::Inside,
    );
    painter.galley(rect.center() - galley.size() / 2.0, galley, TIP_TEXT);
}

/// 色块：选中的颜色外面加一圈强调色。
fn color_swatch(
    ui: &Ui,
    painter: &Painter,
    rect: Rect,
    id: impl std::hash::Hash + std::fmt::Debug,
    color: Color32,
    selected: bool,
) -> bool {
    let response = ui.interact(rect, Id::new(id), Sense::click());
    let swatch = rect.shrink(if selected { 4.0 } else { 3.0 });
    painter.rect_filled(swatch, 3.0, color);
    painter.rect_stroke(
        swatch,
        3.0,
        Stroke::new(1.0, Color32::from_black_alpha(40)),
        StrokeKind::Inside,
    );
    if selected {
        painter.rect_stroke(rect, 4.0, Stroke::new(1.5, ACCENT), StrokeKind::Inside);
    } else if response.hovered() {
        painter.rect_stroke(rect, 4.0, Stroke::new(1.0, BAR_STROKE), StrokeKind::Inside);
    }
    response.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snip::annotation::Tool;
    use crate::snip::toolbar::{BUTTON, PAD, SEPARATOR, TIP_GAP};
    use egui::Pos2;

    #[test]
    fn bars_stay_on_screen_and_props_go_away_from_selection() {
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 800.0));
        // 选区上方有空间、下方没有：主工具栏在上，属性栏在它上面。
        let selection = Rect::from_min_max(pos2(600.0, 500.0), pos2(1100.0, 790.0));
        let bars = layout(selection, screen, Some(Tool::Pen), Mode::Snip);
        let props = bars.props.unwrap();
        assert!(bars.main.bottom() <= selection.top());
        assert!(props.bottom() <= bars.main.top());
        assert!(screen.contains_rect(bars.main) && screen.contains_rect(props));
        // 下方有空间：主工具栏在下，属性栏在它下面；右边与选区对齐。
        let selection = Rect::from_min_max(pos2(600.0, 100.0), pos2(1100.0, 300.0));
        let bars = layout(selection, screen, Some(Tool::Shape), Mode::Snip);
        assert!(bars.main.top() >= selection.bottom());
        assert!(bars.props.unwrap().top() >= bars.main.bottom());
        assert_eq!(bars.main.right(), selection.right());
        // 橡皮擦没有属性栏；没有选工具时也没有。
        assert!(layout(selection, screen, Some(Tool::Eraser), Mode::Snip)
            .props
            .is_none());
        assert!(layout(selection, screen, None, Mode::Snip).props.is_none());
        // 屏幕比工具栏还窄：不崩溃，靠左。
        let narrow = Rect::from_min_size(Pos2::ZERO, vec2(100.0, 100.0));
        let tiny = Rect::from_min_max(pos2(10.0, 10.0), pos2(50.0, 20.0));
        assert_eq!(layout(tiny, narrow, None, Mode::Snip).main.left(), 4.0);
        // 滚动截图的工具栏只有提取文字和四个输出按钮。
        let scroll = layout(selection, screen, None, Mode::Scroll);
        assert_eq!(scroll.main.width(), BUTTON * 5.0 + SEPARATOR + PAD * 2.0);
        assert_eq!(scroll.main.right(), selection.right());
    }

    #[test]
    fn tooltip_keeps_gap_and_stays_inside_screen() {
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(400.0, 200.0));
        let bar = Rect::from_min_size(pos2(100.0, 100.0), vec2(200.0, 38.0));
        let btn = Rect::from_min_size(pos2(104.0, 104.0), vec2(30.0, 30.0));
        let below = tooltip_rect(btn, bar, screen, vec2(48.0, 24.0), true);
        assert_eq!(below.top(), bar.bottom() + TIP_GAP);
        let above = tooltip_rect(btn, bar, screen, vec2(48.0, 24.0), false);
        assert_eq!(above.bottom(), bar.top() - TIP_GAP);
        // 靠右越界时钳回屏幕内。
        let right_btn = Rect::from_min_size(pos2(370.0, 104.0), vec2(30.0, 30.0));
        let clamped = tooltip_rect(right_btn, bar, screen, vec2(90.0, 24.0), true);
        assert!(clamped.right() <= screen.right() - 6.0);
        // 下方放不下时自动翻到上方。
        let bottom_bar = Rect::from_min_size(pos2(100.0, 160.0), vec2(200.0, 38.0));
        let flipped = tooltip_rect(btn, bottom_bar, screen, vec2(48.0, 24.0), true);
        assert_eq!(flipped.bottom(), bottom_bar.top() - TIP_GAP);
    }
}
