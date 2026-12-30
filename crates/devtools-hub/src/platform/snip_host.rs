//! 截屏遮罩与贴图窗口的平台边界契约。
//!
//! 统一使用平台原生全局坐标（[`ScreenRect`]：macOS 为点、Windows 为物理像素），
//! 不在跨边界接口中传递 `egui::Rect` 近似逻辑坐标；`egui` 后端适配器仅在内部做换算。
//!
//! 后端选择开关（默认 `native`，保留 `egui` 开关用于临时回退对比）：
//! - `DEVTOOLS_HUB_PIN_BACKEND=native|egui`
//! - `DEVTOOLS_HUB_SNIP_BACKEND=native|egui`
//! - `DEVTOOLS_HUB_NATIVE_OVERLAY=1|true|native|0|false|egui`（作为上面两项的兜底默认值）

use std::sync::Arc;

use egui::{pos2, vec2, Pos2, Rect, Vec2};
use image::RgbaImage;

use crate::snip::{Capture, Display};

/// 平台原生全局坐标矩形：macOS 为点（主屏左上角原点，y 向下），Windows 为物理像素。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl ScreenRect {
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub const fn from_array([x, y, width, height]: [f64; 4]) -> Self {
        Self::new(x, y, width, height)
    }

    #[allow(dead_code)]
    pub const fn to_array(self) -> [f64; 4] {
        [self.x, self.y, self.width, self.height]
    }

    pub fn size(self) -> [f64; 2] {
        [self.width, self.height]
    }

    pub fn center(self) -> [f64; 2] {
        [self.x + self.width / 2.0, self.y + self.height / 2.0]
    }

    pub fn contains(self, point: [f64; 2]) -> bool {
        point[0] >= self.x
            && point[0] <= self.x + self.width
            && point[1] >= self.y
            && point[1] <= self.y + self.height
    }

    /// 换算成指定显示器里的 egui 逻辑矩形（仅供 `egui` 后端适配器内部使用）。
    pub fn to_egui_rect_in(self, display: &Display) -> Rect {
        let [dx, dy, dw, dh] = display.frame;
        if dw <= 0.0 || dh <= 0.0 {
            return Rect::from_min_size(
                pos2(self.x as f32, self.y as f32),
                vec2(self.width as f32, self.height as f32),
            );
        }
        let sx = display.logical.width() as f64 / dw;
        let sy = display.logical.height() as f64 / dh;
        Rect::from_min_size(
            pos2(
                display.logical.min.x + ((self.x - dx) * sx) as f32,
                display.logical.min.y + ((self.y - dy) * sy) as f32,
            ),
            vec2((self.width * sx) as f32, (self.height * sy) as f32),
        )
    }

    /// 从指定显示器里的 egui 逻辑矩形换算回平台原生全局坐标（仅供 `egui` 后端适配器内部使用）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn from_egui_rect_in(rect: Rect, display: &Display) -> Self {
        let [dx, dy, dw, dh] = display.frame;
        let lw = f64::from(display.logical.width());
        let lh = f64::from(display.logical.height());
        if lw <= 0.0 || lh <= 0.0 {
            return Self::new(
                f64::from(rect.min.x),
                f64::from(rect.min.y),
                f64::from(rect.width()),
                f64::from(rect.height()),
            );
        }
        let sx = dw / lw;
        let sy = dh / lh;
        Self::new(
            dx + f64::from(rect.min.x - display.logical.min.x) * sx,
            dy + f64::from(rect.min.y - display.logical.min.y) * sy,
            f64::from(rect.width()) * sx,
            f64::from(rect.height()) * sy,
        )
    }

    /// 供 `egui` 后端使用：在 macOS 上原生坐标等于点，在 Windows 上除以 `scale` 得到近似逻辑坐标。
    #[allow(dead_code)]
    pub fn to_approx_logical(self, scale: f32) -> Rect {
        let k = if cfg!(windows) {
            f64::from(scale.max(0.25))
        } else {
            1.0
        };
        Rect::from_min_size(
            Pos2::new((self.x / k) as f32, (self.y / k) as f32),
            Vec2::new((self.width / k) as f32, (self.height / k) as f32),
        )
    }

    /// [`Self::to_approx_logical`] 的逆运算。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn from_approx_logical(rect: Rect, scale: f32) -> Self {
        let k = if cfg!(windows) {
            f64::from(scale.max(0.25))
        } else {
            1.0
        };
        Self::new(
            f64::from(rect.min.x) * k,
            f64::from(rect.min.y) * k,
            f64::from(rect.width()) * k,
            f64::from(rect.height()) * k,
        )
    }
}

/// 后端实现类型。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BackendKind {
    Egui,
    #[default]
    Native,
}

impl BackendKind {
    pub fn label(self) -> &'static str {
        match self {
            BackendKind::Egui => "egui",
            BackendKind::Native => "native",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "egui" | "0" | "false" | "off" => Some(BackendKind::Egui),
            "native" | "1" | "true" | "on" => Some(BackendKind::Native),
            _ => None,
        }
    }
}

/// 当前配置的贴图窗口后端（macOS 与 Windows 默认均使用原生贴图）。
pub fn pin_backend() -> BackendKind {
    std::env::var("DEVTOOLS_HUB_PIN_BACKEND")
        .ok()
        .and_then(|v| BackendKind::parse(&v))
        .or_else(unified_overlay_backend)
        .unwrap_or(BackendKind::Native)
}

/// 当前配置的截屏遮罩后端（默认 `native`；macOS 尚未实现原生遮罩时宿主会自动回退至 `egui`）。
pub fn snip_backend() -> BackendKind {
    std::env::var("DEVTOOLS_HUB_SNIP_BACKEND")
        .ok()
        .and_then(|v| BackendKind::parse(&v))
        .or_else(unified_overlay_backend)
        .unwrap_or(BackendKind::Native)
}

fn unified_overlay_backend() -> Option<BackendKind> {
    std::env::var("DEVTOOLS_HUB_NATIVE_OVERLAY")
        .ok()
        .and_then(|v| BackendKind::parse(&v))
}

/// 截屏会话模式。
#[allow(dead_code)]
pub enum SnipMode {
    Capture,
    EditPin {
        pin_id: u64,
        image: Arc<RgbaImage>,
        frame: ScreenRect,
    },
}

/// 启动一次截屏会话的输入参数。
#[allow(dead_code)]
pub struct SnipRequest {
    pub capture: Capture,
    pub cursor: [f64; 2],
    pub mode: SnipMode,
}

/// 截屏会话结束时回传给宿主的结果（原生全局坐标）。
#[allow(dead_code)]
pub enum SnipOutcome {
    Cancel,
    Copy(RgbaImage),
    Save(RgbaImage),
    Pin {
        image: RgbaImage,
        frame: ScreenRect,
        scale: f32,
    },
    Ocr(RgbaImage),
    CopyColor(String),
}

/// 创建贴图窗口的参数（原生全局坐标）。
pub struct PinCreate {
    pub id: u64,
    pub image: RgbaImage,
    /// 初始显示位置与大小（原生全局坐标）。
    pub frame: ScreenRect,
    /// 100% 缩放时的大小（原生全局坐标，随旋转交换宽高）。
    pub base_size: [f64; 2],
    /// 初始缩放比例。
    pub zoom: f32,
    /// 所在显示器的缩放比例。
    #[allow(dead_code)]
    pub scale: f32,
    /// 显卡纹理最大边长（仅 `egui` 后端使用）。
    #[allow(dead_code)]
    pub max_texture_side: usize,
}

/// 贴图右键菜单和快捷键对应的操作（`egui` 与原生贴图共用）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinAction {
    Copy,
    Save,
    /// 旋转 90 度，true 为顺时针。
    Rotate(bool),
    /// 翻转，true 为水平翻转。
    Flip(bool),
    /// 缩放到指定百分比。
    Zoom(u16),
    /// 不透明度（百分比）。
    Opacity(u8),
    ToggleTopmost,
    ToggleShadow,
    /// 编辑标注（由主界面打开截屏遮罩）。
    Edit,
    /// 提取文字（由主界面识别，结果显示在主窗口里）。
    Ocr,
    Close,
    CloseAll,
}

/// 生成贴图右键菜单（与后端无关，共用一套文案与快捷键）。
pub fn pin_menu_entries(
    zoom_percent: u16,
    opacity_percent: u8,
    topmost: bool,
    shadow: bool,
    opacity_supported: bool,
) -> Vec<crate::ui::native_menu::Entry<PinAction>> {
    use crate::ui::native_menu::{self, Entry};
    use tray_icon::menu::accelerator::Code;

    let mut entries = vec![
        Entry::shortcut("编辑标注", native_menu::NONE, Code::Space, PinAction::Edit),
        Entry::Separator,
        Entry::shortcut("复制", native_menu::COMMAND, Code::KeyC, PinAction::Copy),
        Entry::shortcut("保存…", native_menu::COMMAND, Code::KeyS, PinAction::Save),
        Entry::shortcut("提取文字", native_menu::COMMAND, Code::KeyE, PinAction::Ocr),
        Entry::Separator,
        Entry::Submenu {
            label: "旋转与翻转".into(),
            entries: vec![
                Entry::shortcut(
                    "顺时针旋转 90°",
                    native_menu::NONE,
                    Code::KeyR,
                    PinAction::Rotate(true),
                ),
                Entry::shortcut(
                    "逆时针旋转 90°",
                    native_menu::SHIFT,
                    Code::KeyR,
                    PinAction::Rotate(false),
                ),
                Entry::Separator,
                Entry::item("水平翻转", PinAction::Flip(true)),
                Entry::item("垂直翻转", PinAction::Flip(false)),
            ],
        },
        Entry::Submenu {
            label: format!("缩放（{zoom_percent}%）"),
            entries: [25, 50, 75, 100, 150, 200, 300]
                .into_iter()
                .map(|percent| Entry::Check {
                    label: format!("{percent}%"),
                    checked: percent == zoom_percent,
                    action: PinAction::Zoom(percent),
                })
                .collect(),
        },
    ];
    if opacity_supported {
        entries.push(Entry::Submenu {
            label: format!("不透明度（{opacity_percent}%）"),
            entries: [100, 90, 80, 70, 50, 30]
                .into_iter()
                .map(|percent| Entry::Check {
                    label: format!("{percent}%"),
                    checked: percent == opacity_percent,
                    action: PinAction::Opacity(percent),
                })
                .collect(),
        });
    }
    entries.push(Entry::Separator);
    entries.push(Entry::Check {
        label: "置顶".into(),
        checked: topmost,
        action: PinAction::ToggleTopmost,
    });
    if cfg!(target_os = "macos") {
        entries.push(Entry::Check {
            label: "阴影".into(),
            checked: shadow,
            action: PinAction::ToggleShadow,
        });
    }
    entries.extend([
        Entry::Separator,
        Entry::shortcut("关闭", native_menu::NONE, Code::Escape, PinAction::Close),
        Entry::item("关闭所有贴图", PinAction::CloseAll),
    ]);
    entries
}

/// 贴图窗口是否支持调整不透明度（按当前选中的后端判断）。
pub fn pin_opacity_supported() -> bool {
    match pin_backend() {
        BackendKind::Egui => crate::platform::floating::OPACITY_SUPPORTED,
        BackendKind::Native => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_rect_round_trips_in_display() {
        let display = Display {
            id: 1,
            frame: [1920.0, 0.0, 2560.0, 1440.0],
            logical: Rect::from_min_size(pos2(1920.0, 0.0), vec2(1280.0, 720.0)),
            scale: 2.0,
        };
        let native = ScreenRect::new(2120.0, 200.0, 400.0, 300.0);
        let logical = native.to_egui_rect_in(&display);
        assert_eq!(
            logical,
            Rect::from_min_size(pos2(2020.0, 100.0), vec2(200.0, 150.0))
        );
        let back = ScreenRect::from_egui_rect_in(logical, &display);
        assert!((back.x - native.x).abs() < 1e-4);
        assert!((back.y - native.y).abs() < 1e-4);
        assert!((back.width - native.width).abs() < 1e-4);
        assert!((back.height - native.height).abs() < 1e-4);
    }

    #[test]
    fn backend_kind_parses_variants() {
        assert_eq!(BackendKind::parse("native"), Some(BackendKind::Native));
        assert_eq!(BackendKind::parse("TRUE"), Some(BackendKind::Native));
        assert_eq!(BackendKind::parse("1"), Some(BackendKind::Native));
        assert_eq!(BackendKind::parse("egui"), Some(BackendKind::Egui));
        assert_eq!(BackendKind::parse("0"), Some(BackendKind::Egui));
        assert_eq!(BackendKind::parse("invalid"), None);
    }
}
