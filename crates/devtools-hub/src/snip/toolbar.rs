//! 截屏遮罩工具栏的平台无关布局、按钮定义、命中测试与 Tooltip 排布。
//!
//! 供 `ui::snipper::toolbar`（`egui` 后端）与 `platform::windows::snip_native`（Direct2D 原生后端）共用，
//! 保证两套渲染后端的按钮顺序、尺寸、配色、提示文案、快捷键和命中判定完全一致。

use devtools_ui::icons::Icon;
use egui::{pos2, vec2, Color32, Pos2, Rect, Vec2};

use crate::keys;
use crate::platform;
use crate::snip::annotation::{Size, Style, Tool, COLORS};

/// 按钮边长（逻辑点）。
pub const BUTTON: f32 = 30.0;
/// 工具栏内边距（逻辑点）。
pub const PAD: f32 = 4.0;
/// 工具栏圆角半径（逻辑点）。
pub const RADIUS: f32 = 7.0;
/// 分隔线占用宽度（逻辑点）。
pub const SEPARATOR: f32 = 9.0;
/// 色块边长（逻辑点）。
pub const SWATCH: f32 = 22.0;
/// 工具栏与选区、两个工具栏之间的间距（逻辑点）。
pub const GAP: f32 = 6.0;
/// Tooltip 圆角与间距（逻辑点）。
pub const TIP_RADIUS: f32 = 5.0;
pub const TIP_GAP: f32 = 6.0;

/// 浅色圆角工具栏配色，Tooltip 与工具栏保持同一套浅色轻量浮层风格。
pub const BAR_FILL: Color32 = Color32::from_rgb(250, 250, 250);
pub const BAR_STROKE: Color32 = Color32::from_rgb(208, 208, 210);
pub const ICON: Color32 = Color32::from_rgb(58, 58, 62);
pub const ICON_DISABLED: Color32 = Color32::from_rgb(188, 188, 192);
pub const HOVER: Color32 = Color32::from_rgb(232, 232, 236);
pub const ACCENT: Color32 = Color32::from_rgb(0x30, 0x7b, 0xf6);
pub const TIP_FILL: Color32 = Color32::from_rgb(252, 252, 253);
pub const TIP_STROKE: Color32 = Color32::from_black_alpha(28);
pub const TIP_TEXT: Color32 = Color32::from_rgb(44, 44, 48);

/// 输出方式（工具栏右侧按钮与快捷键）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Output {
    Cancel,
    Pin,
    Save,
    Copy,
    /// 提取文字。
    Ocr,
}

/// 点击工具栏得到的操作。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BarAction {
    Tool(Tool),
    Undo,
    Redo,
    /// 一键自动检测并打码敏感信息。
    AutoRedact,
    /// 进入滚动截图。
    Scroll,
    Output(Output),
    Size(Size),
    Ellipse(bool),
    /// 马赛克工具子模式：true 为平滑模糊，false 为马赛克笔刷。
    Blur(bool),
    Color(Color32),
}

/// 工具栏用途，决定上面有哪些按钮。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// 普通截屏。
    Snip,
    /// 编辑贴图（贴图按钮变成“完成”，没有长截图）。
    Edit,
    /// 滚动截图中：只有输出按钮。
    Scroll,
}

/// 工具栏的当前状态（决定高亮与可用状态）。
#[derive(Clone, Copy, Debug)]
pub struct BarState {
    pub tool: Option<Tool>,
    pub style: Style,
    pub can_undo: bool,
    pub can_redo: bool,
    pub mode: Mode,
    /// 可以进入滚动截图（没有标注、选区不太小）。
    pub can_scroll: bool,
    /// 是否正在后台检测敏感信息。
    pub redacting: bool,
}

/// 两个工具栏的位置（逻辑点）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bars {
    pub main: Rect,
    pub props: Option<Rect>,
}

impl Bars {
    /// 点是否在任意一个工具栏上。
    pub fn contains(&self, point: Pos2) -> bool {
        self.main.contains(point) || self.props.is_some_and(|rect| rect.contains(point))
    }

    /// 属性栏是否位于主工具栏下方。
    pub fn props_below_main(&self) -> bool {
        self.props
            .is_some_and(|props| props.top() >= self.main.bottom() - 0.5)
    }
}

/// 布局后的一个主工具栏按钮。
#[derive(Clone, Debug)]
pub struct MainButton {
    pub rect: Rect,
    pub icon: Icon,
    pub hint: String,
    pub enabled: bool,
    pub selected: bool,
    pub action: BarAction,
}

/// 属性栏按钮的视觉内容。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PropVisual {
    Icon(Icon),
    SizeDot(f32),
    ColorSwatch(Color32),
}

/// 布局后的一个属性栏按钮。
#[derive(Clone, Debug)]
pub struct PropButton {
    pub rect: Rect,
    pub visual: PropVisual,
    pub hint: Option<&'static str>,
    pub selected: bool,
    pub action: BarAction,
}

/// 命中测试结果（供原生后端用于悬停高亮、Tooltip 与点击触发）。
#[derive(Clone, Debug)]
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub struct Hit {
    pub button_rect: Rect,
    pub bar_rect: Rect,
    pub prefer_below: bool,
    pub hint: Option<String>,
    pub enabled: bool,
    pub action: BarAction,
}

/// 主工具栏上的一项。
#[derive(Clone, Copy)]
enum Item {
    Tool(Tool),
    Undo,
    Redo,
    AutoRedact,
    Scroll,
    Output(Output),
    Separator,
}

const EDIT_ITEMS: [Item; 18] = [
    Item::Tool(Tool::Shape),
    Item::Tool(Tool::Arrow),
    Item::Tool(Tool::Pen),
    Item::Tool(Tool::Marker),
    Item::Tool(Tool::Mosaic),
    Item::Tool(Tool::Number),
    Item::Tool(Tool::Text),
    Item::Tool(Tool::Eraser),
    Item::Separator,
    Item::Undo,
    Item::Redo,
    Item::Separator,
    Item::AutoRedact,
    Item::Separator,
    Item::Output(Output::Cancel),
    Item::Output(Output::Pin),
    Item::Output(Output::Save),
    Item::Output(Output::Copy),
];

const SNIP_ITEMS: [Item; 20] = [
    Item::Tool(Tool::Shape),
    Item::Tool(Tool::Arrow),
    Item::Tool(Tool::Pen),
    Item::Tool(Tool::Marker),
    Item::Tool(Tool::Mosaic),
    Item::Tool(Tool::Number),
    Item::Tool(Tool::Text),
    Item::Tool(Tool::Eraser),
    Item::Separator,
    Item::Undo,
    Item::Redo,
    Item::Separator,
    Item::AutoRedact,
    Item::Scroll,
    Item::Output(Output::Ocr),
    Item::Separator,
    Item::Output(Output::Cancel),
    Item::Output(Output::Pin),
    Item::Output(Output::Save),
    Item::Output(Output::Copy),
];

const SNIP_NO_SCROLL_ITEMS: [Item; 19] = [
    Item::Tool(Tool::Shape),
    Item::Tool(Tool::Arrow),
    Item::Tool(Tool::Pen),
    Item::Tool(Tool::Marker),
    Item::Tool(Tool::Mosaic),
    Item::Tool(Tool::Number),
    Item::Tool(Tool::Text),
    Item::Tool(Tool::Eraser),
    Item::Separator,
    Item::Undo,
    Item::Redo,
    Item::Separator,
    Item::AutoRedact,
    Item::Output(Output::Ocr),
    Item::Separator,
    Item::Output(Output::Cancel),
    Item::Output(Output::Pin),
    Item::Output(Output::Save),
    Item::Output(Output::Copy),
];

const SCROLL_ITEMS: [Item; 6] = [
    Item::Output(Output::Ocr),
    Item::Separator,
    Item::Output(Output::Cancel),
    Item::Output(Output::Pin),
    Item::Output(Output::Save),
    Item::Output(Output::Copy),
];

fn items(mode: Mode) -> &'static [Item] {
    match mode {
        Mode::Snip if platform::SCROLL_CAPTURE_SUPPORTED => &SNIP_ITEMS,
        Mode::Snip => &SNIP_NO_SCROLL_ITEMS,
        Mode::Edit => &EDIT_ITEMS,
        Mode::Scroll => &SCROLL_ITEMS,
    }
}

fn width(items: &[Item]) -> f32 {
    let content: f32 = items
        .iter()
        .map(|item| match item {
            Item::Separator => SEPARATOR,
            _ => BUTTON,
        })
        .sum();
    content + PAD * 2.0
}

#[derive(Clone, Copy)]
enum Prop {
    Shape(bool),
    MosaicMode(bool),
    Size(Size),
    Color(Color32),
    Separator,
}

fn props(tool: Tool) -> Vec<Prop> {
    let mut items = Vec::new();
    if tool == Tool::Shape {
        items.extend([Prop::Shape(false), Prop::Shape(true), Prop::Separator]);
    }
    if tool == Tool::Mosaic {
        items.extend([
            Prop::MosaicMode(false),
            Prop::MosaicMode(true),
            Prop::Separator,
        ]);
    }
    if tool.has_size() {
        items.extend(Size::ALL.map(Prop::Size));
    }
    if tool.has_color() {
        items.push(Prop::Separator);
        items.extend(COLORS.map(Prop::Color));
    }
    items
}

fn props_width(items: &[Prop]) -> f32 {
    let content: f32 = items
        .iter()
        .map(|item| match item {
            Prop::Separator => SEPARATOR,
            Prop::Color(_) => SWATCH + 2.0,
            Prop::Shape(_) | Prop::MosaicMode(_) | Prop::Size(_) => BUTTON,
        })
        .sum();
    content + PAD * 2.0
}

/// 计算主工具栏与属性栏位置：主工具栏在选区右下角下方，放不下时在上方，再放不下时放选区内部右下角；
/// 属性栏贴着主工具栏，在远离选区的一侧。
pub fn layout(selection: Rect, screen: Rect, tool: Option<Tool>, mode: Mode) -> Bars {
    let main_size = vec2(width(items(mode)), BUTTON + PAD * 2.0);
    let props_items = tool.map(props).unwrap_or_default();
    let props_size =
        (!props_items.is_empty()).then(|| vec2(props_width(&props_items), BUTTON + PAD * 2.0));
    let extra = props_size.map_or(0.0, |size| size.y + GAP);
    let total = main_size.y + extra;

    let below = selection.bottom() + GAP;
    let above = selection.top() - GAP - total;
    let (main_y, props_below) = if below + total <= screen.bottom() {
        (below, true)
    } else if above >= screen.top() {
        (above + extra, false)
    } else {
        (selection.bottom() - GAP - total, true)
    };
    let place_x = |w: f32| {
        (selection.right() - w)
            .min(screen.right() - w - 4.0)
            .max(screen.left() + 4.0)
    };
    let main = Rect::from_min_size(pos2(place_x(main_size.x), main_y), main_size);
    let props = props_size.map(|size| {
        let y = if props_below {
            main.bottom() + GAP
        } else {
            main.top() - GAP - size.y
        };
        Rect::from_min_size(pos2(place_x(size.x), y), size)
    });
    Bars { main, props }
}

/// 生成主工具栏的全部按钮和分隔线 X 坐标。
pub fn main_buttons(bars: &Bars, state: &BarState) -> (Vec<MainButton>, Vec<f32>) {
    let mut buttons = Vec::new();
    let mut separators = Vec::new();
    let mut x = bars.main.left() + PAD;
    for item in items(state.mode) {
        if let Item::Separator = item {
            separators.push(x + SEPARATOR / 2.0);
            x += SEPARATOR;
            continue;
        }
        let rect = Rect::from_min_size(pos2(x, bars.main.top() + PAD), Vec2::splat(BUTTON));
        x += BUTTON;
        let (icon, hint, enabled, selected, action) = match *item {
            Item::Tool(tool) => (
                tool_icon(tool),
                tool.label().to_string(),
                true,
                state.tool == Some(tool),
                BarAction::Tool(tool),
            ),
            Item::Undo => (
                Icon::Undo,
                format!("撤销 {}", keys::shortcut(&[keys::COMMAND, "Z"])),
                state.can_undo,
                false,
                BarAction::Undo,
            ),
            Item::Redo => (
                Icon::Redo,
                format!(
                    "重做 {}",
                    keys::shortcut(&[keys::SHIFT, keys::COMMAND, "Z"])
                ),
                state.can_redo,
                false,
                BarAction::Redo,
            ),
            Item::AutoRedact => (
                Icon::Redact,
                if state.redacting {
                    "正在检测敏感信息…".to_owned()
                } else {
                    "自动打码（邮箱/手机/IP/密钥）".to_owned()
                },
                !state.redacting,
                state.redacting,
                BarAction::AutoRedact,
            ),
            Item::Scroll => (
                Icon::ScrollCapture,
                if state.can_scroll {
                    "长截图".to_owned()
                } else {
                    "长截图（有标注或选区太小）".to_owned()
                },
                state.can_scroll,
                false,
                BarAction::Scroll,
            ),
            Item::Output(output) => (
                output_icon(output),
                output_hint(output, state.mode),
                true,
                false,
                BarAction::Output(output),
            ),
            Item::Separator => unreachable!(),
        };
        buttons.push(MainButton {
            rect,
            icon,
            hint,
            enabled,
            selected,
            action,
        });
    }
    (buttons, separators)
}

/// 生成属性栏的全部按钮和分隔线 X 坐标。
pub fn prop_buttons(bars: &Bars, state: &BarState) -> (Vec<PropButton>, Vec<f32>) {
    let mut buttons = Vec::new();
    let mut separators = Vec::new();
    let (Some(rect), Some(tool)) = (bars.props, state.tool) else {
        return (buttons, separators);
    };
    let mut x = rect.left() + PAD;
    for item in props(tool) {
        match item {
            Prop::Separator => {
                separators.push(x + SEPARATOR / 2.0);
                x += SEPARATOR;
            }
            Prop::Shape(ellipse) => {
                let button_rect =
                    Rect::from_min_size(pos2(x, rect.top() + PAD), Vec2::splat(BUTTON));
                x += BUTTON;
                let (icon, hint) = if ellipse {
                    (Icon::Ellipse, "椭圆")
                } else {
                    (Icon::Rectangle, "矩形")
                };
                buttons.push(PropButton {
                    rect: button_rect,
                    visual: PropVisual::Icon(icon),
                    hint: Some(hint),
                    selected: state.style.ellipse == ellipse,
                    action: BarAction::Ellipse(ellipse),
                });
            }
            Prop::MosaicMode(blur) => {
                let button_rect =
                    Rect::from_min_size(pos2(x, rect.top() + PAD), Vec2::splat(BUTTON));
                x += BUTTON;
                let (icon, hint) = if blur {
                    (Icon::Blur, "模糊（框选）")
                } else {
                    (Icon::Mosaic, "马赛克（画笔）")
                };
                buttons.push(PropButton {
                    rect: button_rect,
                    visual: PropVisual::Icon(icon),
                    hint: Some(hint),
                    selected: state.style.blur == blur,
                    action: BarAction::Blur(blur),
                });
            }
            Prop::Size(size) => {
                let button_rect =
                    Rect::from_min_size(pos2(x, rect.top() + PAD), Vec2::splat(BUTTON));
                x += BUTTON;
                let hint = match (tool, size) {
                    (Tool::Text, Size::Small) => "小号字",
                    (Tool::Text, Size::Medium) => "中号字",
                    (Tool::Text, Size::Large) => "大号字",
                    (Tool::Number, Size::Small) => "小号序号",
                    (Tool::Number, Size::Medium) => "中号序号",
                    (Tool::Number, Size::Large) => "大号序号",
                    (_, Size::Small) => "细",
                    (_, Size::Medium) => "中",
                    (_, Size::Large) => "粗",
                };
                let radius = match size {
                    Size::Small => 2.5,
                    Size::Medium => 4.0,
                    Size::Large => 6.0,
                };
                buttons.push(PropButton {
                    rect: button_rect,
                    visual: PropVisual::SizeDot(radius),
                    hint: Some(hint),
                    selected: state.style.size == size,
                    action: BarAction::Size(size),
                });
            }
            Prop::Color(color) => {
                let swatch = Rect::from_center_size(
                    pos2(x + (SWATCH + 2.0) / 2.0, rect.center().y),
                    Vec2::splat(SWATCH),
                );
                x += SWATCH + 2.0;
                buttons.push(PropButton {
                    rect: swatch,
                    visual: PropVisual::ColorSwatch(color),
                    hint: None,
                    selected: state.style.color == color,
                    action: BarAction::Color(color),
                });
            }
        }
    }
    (buttons, separators)
}

/// 命中测试工具栏按钮（逻辑坐标）。
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub fn hit_test(bars: &Bars, state: &BarState, point: Pos2) -> Option<Hit> {
    let props_below = bars.props_below_main();
    if bars.main.contains(point) {
        let (buttons, _) = main_buttons(bars, state);
        for btn in buttons {
            if btn.rect.contains(point) {
                return Some(Hit {
                    button_rect: btn.rect,
                    bar_rect: bars.main,
                    prefer_below: !props_below,
                    hint: Some(btn.hint),
                    enabled: btn.enabled,
                    action: btn.action,
                });
            }
        }
    }
    if let Some(props_rect) = bars.props {
        if props_rect.contains(point) {
            let (buttons, _) = prop_buttons(bars, state);
            for btn in buttons {
                if btn.rect.contains(point) {
                    return Some(Hit {
                        button_rect: btn.rect,
                        bar_rect: props_rect,
                        prefer_below: props_below,
                        hint: btn.hint.map(str::to_owned),
                        enabled: true,
                        action: btn.action,
                    });
                }
            }
        }
    }
    None
}

/// 计算按钮 Tooltip 浮层位置（保持 `TIP_GAP` 间距且不越出屏幕）。
pub fn tooltip_rect(
    button_rect: Rect,
    bar_rect: Rect,
    screen: Rect,
    size: Vec2,
    prefer_below: bool,
) -> Rect {
    let margin = 6.0;
    let below = bar_rect.bottom() + TIP_GAP;
    let above = bar_rect.top() - TIP_GAP - size.y;
    let y = if prefer_below {
        if below + size.y <= screen.bottom() - margin || above < screen.top() + margin {
            below
        } else {
            above
        }
    } else if above >= screen.top() + margin || below + size.y > screen.bottom() - margin {
        above
    } else {
        below
    };
    let max_x = (screen.right() - margin - size.x).max(screen.left() + margin);
    let x = (button_rect.center().x - size.x / 2.0).clamp(screen.left() + margin, max_x);
    Rect::from_min_size(pos2(x, y), size)
}

fn tool_icon(tool: Tool) -> Icon {
    match tool {
        Tool::Shape => Icon::Shapes,
        Tool::Arrow => Icon::Arrow,
        Tool::Pen => Icon::Pencil,
        Tool::Marker => Icon::Marker,
        Tool::Mosaic => Icon::Mosaic,
        Tool::Number => Icon::Number,
        Tool::Text => Icon::Text,
        Tool::Eraser => Icon::Eraser,
    }
}

fn output_icon(output: Output) -> Icon {
    match output {
        Output::Cancel => Icon::Close,
        Output::Pin => Icon::Pin,
        Output::Save => Icon::Save,
        Output::Copy => Icon::Copy,
        Output::Ocr => Icon::Ocr,
    }
}

fn output_hint(output: Output, mode: Mode) -> String {
    let command = |key: &str| keys::shortcut(&[keys::COMMAND, key]);
    let editing = mode == Mode::Edit;
    match output {
        Output::Copy if mode == Mode::Scroll => {
            format!("完成并复制 {} / {}", command("C"), keys::RETURN)
        }
        Output::Ocr if mode == Mode::Scroll => format!("完成并提取文字 {}", command("E")),
        Output::Ocr => format!("提取文字 {}", command("E")),
        Output::Cancel if editing => format!("放弃修改 {}", keys::ESCAPE),
        Output::Cancel => format!("退出 {}", keys::ESCAPE),
        Output::Pin if editing => format!("完成编辑 {}", command("T")),
        Output::Pin => format!("贴到屏幕 {}", command("T")),
        Output::Save => format!("保存 {}", command("S")),
        Output::Copy => format!("复制 {} / {} / 双击", command("C"), keys::RETURN),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hit_test_matches_main_and_prop_buttons() {
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 800.0));
        let selection = Rect::from_min_max(pos2(400.0, 100.0), pos2(1000.0, 300.0));
        let state = BarState {
            tool: Some(Tool::Shape),
            style: Style::default(),
            can_undo: true,
            can_redo: false,
            mode: Mode::Snip,
            can_scroll: true,
            redacting: false,
        };
        let bars = layout(selection, screen, state.tool, state.mode);
        let (main, _) = main_buttons(&bars, &state);
        let hit = hit_test(&bars, &state, main[0].rect.center()).unwrap();
        assert_eq!(hit.action, BarAction::Tool(Tool::Shape));
        assert!(!hit.prefer_below, "下方有属性栏时主工具栏提示放上方");

        let (props, _) = prop_buttons(&bars, &state);
        let hit = hit_test(&bars, &state, props[1].rect.center()).unwrap();
        assert_eq!(hit.action, BarAction::Ellipse(true));
        assert!(hit.prefer_below, "属性栏在下方时提示放属性栏下方");
    }
}
