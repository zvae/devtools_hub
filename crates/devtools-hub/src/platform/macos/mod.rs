//! macOS 平台能力：剪贴板、前台应用、模拟按键、鼠标中键监听、窗口控制、应用图标、开机启动、安装更新、
//! 截屏、贴图窗口与文字识别。

pub mod floating;
pub mod icons;
pub mod keyboard;
pub mod login_item;
pub mod mouse;
pub mod ocr;
pub mod panel;
pub mod pasteboard;
pub mod pin_native;
pub(super) mod quick_look;
pub mod screen;
pub mod snip_native;
pub mod updater;
pub mod workspace;
