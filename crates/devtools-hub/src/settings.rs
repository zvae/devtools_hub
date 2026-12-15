//! 用户设置与数据目录。

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use devtools_clipboard::CaptureRules;
use serde::{Deserialize, Serialize};

use crate::hotkey::HotkeyAction;
use crate::platform::panel::Placement;

/// 设置文件名（在数据目录下）。
const SETTINGS_FILE: &str = "settings.json";
/// 覆盖数据目录的环境变量。
pub const DATA_DIR_ENV: &str = "DEVTOOLS_HUB_DATA_DIR";

/// 默认唤起快捷键。
/// macOS 默认使用 Cmd+Shift+V；
/// Windows 上 Win+V 是系统剪贴板历史、Ctrl+Shift+V 常被用作“粘贴为纯文本”，因此用 Alt+Shift+V。
#[cfg(target_os = "macos")]
pub const DEFAULT_HOTKEY: &str = "Cmd+Shift+V";
#[cfg(not(target_os = "macos"))]
pub const DEFAULT_HOTKEY: &str = "Alt+Shift+V";

/// 默认的文件搜索快捷键。Cmd+Shift+F 与大多数编辑器的“在文件中查找”一致；
/// Windows 上 Ctrl+Shift+F 也符合 VS Code 的习惯。
#[cfg(target_os = "macos")]
pub const DEFAULT_SEARCH_HOTKEY: &str = "Cmd+Shift+F";
#[cfg(not(target_os = "macos"))]
pub const DEFAULT_SEARCH_HOTKEY: &str = "Ctrl+Shift+F";

/// 默认的截屏 / 贴图快捷键。Windows 与 Snipaste 的默认值一致（F1 截屏、F3 贴图）；
/// Mac 键盘上的 F1–F12 默认是亮度、音量等媒体键，改用 ⌃⇧A / ⌃⇧V，避开 ⇧⌘V（唤起面板）
/// 和微信、QQ 截图常用的 ⌃⌘A。
#[cfg(target_os = "macos")]
pub const DEFAULT_SNIP_HOTKEY: &str = "Ctrl+Shift+A";
#[cfg(target_os = "macos")]
pub const DEFAULT_PIN_HOTKEY: &str = "Ctrl+Shift+V";
#[cfg(not(target_os = "macos"))]
pub const DEFAULT_SNIP_HOTKEY: &str = "F1";
#[cfg(not(target_os = "macos"))]
pub const DEFAULT_PIN_HOTKEY: &str = "F3";

/// 数据目录：默认 `~/Library/Application Support/DevToolsHub`，
/// 可以用环境变量 `DEVTOOLS_HUB_DATA_DIR` 或 `--data-dir` 覆盖（开发调试时不污染真实数据）。
pub fn resolve_data_dir(cli: Option<PathBuf>) -> Result<PathBuf> {
    let dir = match cli.or_else(|| std::env::var_os(DATA_DIR_ENV).map(PathBuf::from)) {
        Some(dir) => dir,
        None => directories::BaseDirs::new()
            .context("找不到用户数据目录")?
            // macOS：~/Library/Application Support；Windows：%LOCALAPPDATA%（剪贴板数据不随漫游配置同步）。
            .data_local_dir()
            .join("DevToolsHub"),
    };
    fs::create_dir_all(&dir).with_context(|| format!("创建数据目录失败：{}", dir.display()))?;
    Ok(dir)
}

/// 历史保留时长（对应 PasteNow 的 “Remove History Items”）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Retention {
    OneDay,
    OneWeek,
    #[default]
    OneMonth,
    ThreeMonths,
    SixMonths,
    OneYear,
    Forever,
}

impl Retention {
    /// 设置里可选的全部保留时长。
    pub const ALL: [Retention; 7] = [
        Retention::OneDay,
        Retention::OneWeek,
        Retention::OneMonth,
        Retention::ThreeMonths,
        Retention::SixMonths,
        Retention::OneYear,
        Retention::Forever,
    ];

    /// 界面上显示的名字。
    pub fn label(self) -> &'static str {
        match self {
            Retention::OneDay => "1 天",
            Retention::OneWeek => "1 周",
            Retention::OneMonth => "1 个月",
            Retention::ThreeMonths => "3 个月",
            Retention::SixMonths => "6 个月",
            Retention::OneYear => "1 年",
            Retention::Forever => "永久（手动清理）",
        }
    }

    /// 保留时长（毫秒）；“永久”为 `None`。
    pub fn millis(self) -> Option<i64> {
        const DAY: i64 = 24 * 60 * 60 * 1000;
        match self {
            Retention::OneDay => Some(DAY),
            Retention::OneWeek => Some(7 * DAY),
            Retention::OneMonth => Some(30 * DAY),
            Retention::ThreeMonths => Some(90 * DAY),
            Retention::SixMonths => Some(180 * DAY),
            Retention::OneYear => Some(365 * DAY),
            Retention::Forever => None,
        }
    }
}

/// 剪贴板轮询间隔（PasteNow 提供 0.1 / 0.5 / 1 秒三档）。
pub const POLL_INTERVALS: [(u64, &str); 4] = [
    (100, "0.1 秒（非常频繁）"),
    (250, "0.25 秒"),
    (500, "0.5 秒（推荐）"),
    (1000, "1 秒（省电）"),
];

/// 面板顶部的分类标签。“全部”固定在最前面，不在其中。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tab {
    Text,
    Link,
    Image,
    Files,
    /// 列表（收藏或用户新建的列表），值是列表 id。
    List(i64),
}

impl Tab {
    /// 内置的类型分类，默认按这个顺序显示在列表前面。
    pub const BUILT_IN: [Tab; 4] = [Tab::Text, Tab::Link, Tab::Image, Tab::Files];
}

/// 一个分类标签的设置：是否显示（顺序由在列表中的位置决定）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabSetting {
    pub tab: Tab,
    pub visible: bool,
}

/// 剪贴板面板的布局模式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PanelMode {
    /// 当前的单栏历史列表。
    #[default]
    Compact,
    /// 左侧历史列表、右侧常驻预览。
    Split,
}

/// 应用主题偏好，默认跟随系统。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    Light,
    Dark,
    #[default]
    System,
}

impl ThemeMode {
    pub fn preference(self) -> egui::ThemePreference {
        match self {
            Self::Light => egui::ThemePreference::Light,
            Self::Dark => egui::ThemePreference::Dark,
            Self::System => egui::ThemePreference::System,
        }
    }
}

/// 设置页面的组织方式，与剪贴板面板布局独立。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingsLayout {
    #[default]
    Categorized,
    Classic,
}

/// 保存在数据目录 `settings.json` 中的全部设置。缺少的字段用默认值，旧版本的设置文件也能读。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// 工具配置独立命名空间，未知工具原样保留。
    pub modules: std::collections::BTreeMap<String, devtools_module_api::ModuleSettings>,
    /// 未识别的全局字段往返保留。
    #[serde(flatten)]
    pub extra: std::collections::BTreeMap<String, serde_json::Value>,
    /// 唤起面板的全局快捷键，格式如 `Cmd+Shift+V`。
    pub hotkey: String,
    /// 检查剪贴板变化的间隔（毫秒），可选值见 [`POLL_INTERVALS`]。
    pub poll_interval_ms: u64,
    /// 暂停记录（菜单栏“暂停记录”）。
    pub paused: bool,
    pub retention: Retention,
    /// 历史最多保留条数，0 表示不限制（列表中的条目不计入）。
    pub max_items: u32,
    pub rules: CaptureRules,
    /// 选中后直接粘贴到之前的前台应用；关闭则只复制到剪贴板。
    pub paste_to_active_app: bool,
    pub move_to_top_after_paste: bool,
    pub placement: Placement,
    pub hide_on_blur: bool,
    /// 紧凑布局的面板大小（逻辑像素）。
    pub window_size: [f32; 2],
    /// 当前面板布局。
    pub panel_mode: PanelMode,
    /// 双栏布局的面板大小（逻辑像素）。
    pub split_window_size: [f32; 2],
    /// 分类设置页的独立窗口尺寸（逻辑像素）。
    pub settings_size: [f32; 2],
    pub settings_layout: SettingsLayout,
    /// 浅色、深色或跟随系统，启动时恢复并实时应用。
    pub theme_mode: ThemeMode,
    /// 经典长页设置的独立窗口尺寸。
    pub classic_settings_size: [f32; 2],
    /// 在其他应用中按下鼠标中键时弹出快捷面板（对应 uTools 的“鼠标按键弹出：按下鼠标中键”）。
    pub middle_click: bool,
    /// 提取文字窗口大小（逻辑像素）。
    pub ocr_size: [f32; 2],
    /// 面板底色的透明度（0–100）。窗口背景是液态玻璃 / 毛玻璃时生效，越大越能透出背后的内容。
    pub panel_transparency: u8,
    /// 自动检查 GitHub Releases 上的新版本（启动时和之后每天一次）。
    pub auto_check_updates: bool,
    /// 用户选择跳过的版本：不再自动提醒；发布了更新的版本时照常提醒。
    pub skipped_version: Option<String>,
    /// 分类标签的顺序与是否显示，完整的顺序见 [`Settings::ordered_tabs`]。
    pub tabs: Vec<TabSetting>,
    /// 截屏的全局快捷键。
    pub snip_hotkey: String,
    /// 把剪贴板里的图片贴到屏幕上的全局快捷键。
    pub pin_hotkey: String,
    /// 上次保存截图的目录（保存对话框从这里开始）。
    pub screenshot_dir: Option<PathBuf>,
    /// 是否启用文件搜索（默认关闭，由用户主动开启后建立索引）。
    pub search_enabled: bool,
    /// 打开搜索页的全局快捷键。
    pub search_hotkey: String,
    /// 网页翻译入口；详细设置由 devtools-translate 独立保存。
    pub translate_enabled: bool,
    pub translate_hotkey: String,
    pub translate_quick_action: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            modules: Default::default(),
            extra: Default::default(),
            hotkey: DEFAULT_HOTKEY.to_string(),
            poll_interval_ms: 500,
            paused: false,
            retention: Retention::default(),
            max_items: 5000,
            rules: CaptureRules::default(),
            paste_to_active_app: true,
            move_to_top_after_paste: true,
            placement: Placement::default(),
            hide_on_blur: true,
            window_size: [380.0, 640.0],
            panel_mode: PanelMode::Compact,
            split_window_size: [760.0, 640.0],
            settings_size: [820.0, 640.0],
            settings_layout: SettingsLayout::Categorized,
            theme_mode: ThemeMode::System,
            classic_settings_size: [380.0, 640.0],
            middle_click: true,
            ocr_size: [860.0, 560.0],
            panel_transparency: 60,
            auto_check_updates: true,
            skipped_version: None,
            tabs: Vec::new(),
            snip_hotkey: DEFAULT_SNIP_HOTKEY.to_string(),
            pin_hotkey: DEFAULT_PIN_HOTKEY.to_string(),
            screenshot_dir: None,
            search_enabled: false,
            search_hotkey: DEFAULT_SEARCH_HOTKEY.to_string(),
            translate_enabled: false,
            translate_hotkey: String::new(),
            translate_quick_action: true,
        }
    }
}

impl Settings {
    pub fn settings_window_size(&self) -> [f32; 2] {
        self.settings_size_for(self.settings_layout)
    }

    pub fn settings_size_for(&self, layout: SettingsLayout) -> [f32; 2] {
        match layout {
            SettingsLayout::Categorized => self.settings_size,
            SettingsLayout::Classic => self.classic_settings_size,
        }
    }

    pub fn set_settings_size(&mut self, layout: SettingsLayout, size: [f32; 2]) {
        match layout {
            SettingsLayout::Categorized => self.settings_size = size,
            SettingsLayout::Classic => self.classic_settings_size = size,
        }
    }

    /// 当前布局对应的面板大小。
    pub fn panel_size(&self) -> [f32; 2] {
        self.panel_size_for(self.panel_mode)
    }

    /// 返回指定布局保存的面板大小。
    pub fn panel_size_for(&self, mode: PanelMode) -> [f32; 2] {
        match mode {
            PanelMode::Compact => self.window_size,
            PanelMode::Split => self.split_window_size,
        }
    }

    /// 保存指定布局的面板大小。
    pub fn set_panel_size(&mut self, mode: PanelMode, size: [f32; 2]) {
        match mode {
            PanelMode::Compact => self.window_size = size,
            PanelMode::Split => self.split_window_size = size,
        }
    }

    /// 旧版 JSON 字段只作为迁移输入，不覆盖已有工具命名空间。
    pub fn migrate_tools(&mut self) {
        // 只搬运旧配置数据，不依赖工具私有类型；默认值与校验留在工具中。
        let indent = self.extra.remove("json_indent");
        let size = self.extra.remove("json_editor_size");
        if indent.is_none() && size.is_none() {
            return;
        }
        self.modules
            .entry("devtools.json".into())
            .or_insert_with(|| {
                let mut legacy = serde_json::json!({"version": 1, "settings": {}});
                if let Some(indent) = indent {
                    legacy["settings"]["indent"] = indent;
                }
                if let Some(size) = size {
                    legacy["window_size"] = size;
                }
                // 损坏的单条记录由 ModuleSettings 只读保留，避免迁移时丢失原值。
                serde_json::from_value(legacy).expect("工具配置解码应保留任意 JSON 值")
            });
    }

    /// 某个操作的全局快捷键。
    pub fn hotkey(&self, action: HotkeyAction) -> &str {
        match action {
            HotkeyAction::Panel => &self.hotkey,
            HotkeyAction::Snip => &self.snip_hotkey,
            HotkeyAction::Pin => &self.pin_hotkey,
            HotkeyAction::Search => &self.search_hotkey,
            HotkeyAction::Translate => &self.translate_hotkey,
        }
    }

    /// 修改某个操作的全局快捷键。
    pub fn hotkey_mut(&mut self, action: HotkeyAction) -> &mut String {
        match action {
            HotkeyAction::Panel => &mut self.hotkey,
            HotkeyAction::Snip => &mut self.snip_hotkey,
            HotkeyAction::Pin => &mut self.pin_hotkey,
            HotkeyAction::Search => &mut self.search_hotkey,
            HotkeyAction::Translate => &mut self.translate_hotkey,
        }
    }

    /// 仅首次启动使用默认值；读取错误直接报告，避免随后覆盖原配置。
    pub fn load(dir: &Path) -> Result<Settings> {
        let path = dir.join(SETTINGS_FILE);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Settings::default())
            }
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("读取设置失败，原文件未改动：{}", path.display()))
            }
        };
        match serde_json::from_str(&text) {
            Ok(mut settings) => {
                Settings::migrate_tools(&mut settings);
                Ok(settings)
            }
            Err(error) => {
                let backup = tempfile::Builder::new()
                    .prefix("settings.invalid.")
                    .suffix(".json")
                    .tempfile_in(dir)?
                    .into_temp_path()
                    .keep()?;
                fs::rename(&path, &backup).context("隔离损坏设置失败，已停止加载以保护原文件")?;
                tracing::warn!(
                    "设置文件解析失败：{error}；已隔离到 {}，使用默认设置",
                    backup.display()
                );
                Ok(Settings::default())
            }
        }
    }

    /// 唯一临时文件 → 同步落盘 → 原子替换。
    pub fn save(&self, dir: &Path) -> Result<()> {
        let path = dir.join(SETTINGS_FILE);
        let mut snapshot = self.clone();
        snapshot.migrate_tools();
        devtools_clipboard::storage::atomic_write(&path, &serde_json::to_vec_pretty(&snapshot)?)
            .with_context(|| format!("保存设置失败：{}", path.display()))
    }

    /// 历史最多保留条数；不限制时为 `None`。
    pub fn max_items(&self) -> Option<usize> {
        (self.max_items > 0).then_some(self.max_items as usize)
    }

    /// 按设置排好的全部分类标签：去掉已删除的列表；设置里没有的标签（新建的列表）排在最后并显示。
    pub fn ordered_tabs(&self, list_ids: &[i64]) -> Vec<TabSetting> {
        let mut tabs: Vec<TabSetting> = Vec::new();
        let known = |tabs: &[TabSetting], tab: Tab| tabs.iter().any(|t| t.tab == tab);
        for setting in &self.tabs {
            let exists = match setting.tab {
                Tab::List(id) => list_ids.contains(&id),
                _ => true,
            };
            if exists && !known(&tabs, setting.tab) {
                tabs.push(*setting);
            }
        }
        let all = Tab::BUILT_IN
            .into_iter()
            .chain(list_ids.iter().map(|&id| Tab::List(id)));
        for tab in all {
            if !known(&tabs, tab) {
                tabs.push(TabSetting { tab, visible: true });
            }
        }
        tabs
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_and_load_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = Settings {
            hotkey: "Ctrl+Alt+V".into(),
            retention: Retention::Forever,
            placement: Placement::LastPosition,
            ..Settings::default()
        };
        settings.migrate_tools();
        settings.save(dir.path()).unwrap();
        assert_eq!(Settings::load(dir.path()).unwrap(), settings);
    }

    #[test]
    fn panel_modes_keep_independent_sizes() {
        let mut settings = Settings::default();
        assert_eq!(settings.panel_mode, PanelMode::Compact);
        assert_eq!(settings.panel_size(), [380.0, 640.0]);
        settings.set_panel_size(PanelMode::Compact, [400.0, 600.0]);
        settings.set_panel_size(PanelMode::Split, [800.0, 600.0]);
        settings.panel_mode = PanelMode::Split;
        assert_eq!(settings.panel_size(), [800.0, 600.0]);
        assert_eq!(settings.panel_size_for(PanelMode::Compact), [400.0, 600.0]);

        let encoded = serde_json::to_string(&settings).unwrap();
        let decoded: Settings = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, settings);
    }

    #[test]
    fn old_settings_default_to_compact_layout() {
        let settings: Settings = serde_json::from_value(serde_json::json!({
            "window_size": [420.0, 620.0]
        }))
        .unwrap();
        assert_eq!(settings.panel_mode, PanelMode::Compact);
        assert_eq!(settings.panel_size(), [420.0, 620.0]);
        assert_eq!(settings.split_window_size, [760.0, 640.0]);
        assert_eq!(settings.settings_size, [820.0, 640.0]);
    }

    #[test]
    fn theme_preference_defaults_to_system_and_round_trips() {
        let settings: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(settings.theme_mode, ThemeMode::System);
        for theme_mode in [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark] {
            let settings = Settings {
                theme_mode,
                ..Settings::default()
            };
            let encoded = serde_json::to_string(&settings).unwrap();
            assert_eq!(
                serde_json::from_str::<Settings>(&encoded).unwrap(),
                settings
            );
        }
    }

    #[test]
    fn settings_layout_choice_and_both_sizes_round_trip() {
        let mut settings: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(settings.settings_layout, SettingsLayout::Categorized);
        assert_eq!(settings.settings_window_size(), [820.0, 640.0]);
        settings.set_settings_size(SettingsLayout::Categorized, [900.0, 700.0]);
        settings.set_settings_size(SettingsLayout::Classic, [420.0, 650.0]);
        settings.settings_layout = SettingsLayout::Classic;
        assert_eq!(settings.settings_window_size(), [420.0, 650.0]);
        let dir = tempfile::tempdir().unwrap();
        settings.save(dir.path()).unwrap();
        let loaded = Settings::load(dir.path()).unwrap();
        assert_eq!(loaded, settings);
        assert_eq!(
            loaded.settings_size_for(SettingsLayout::Categorized),
            [900.0, 700.0]
        );
    }

    #[test]
    fn legacy_tool_settings_migrate_without_overwriting_namespaces() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(SETTINGS_FILE), r#"{"json_indent":"Two","json_editor_size":[900,600],"future_global":{"keep":true},"modules":{"future.tool":{"version":9,"unknown":123},"broken.tool":{"enabled":"invalid"}}}"#).unwrap();
        let settings = Settings::load(dir.path()).unwrap();
        assert_eq!(settings.modules["devtools.json"].settings["indent"], "Two");
        assert_eq!(
            settings.modules["devtools.json"].window_size,
            Some([900.0, 600.0])
        );
        settings.save(dir.path()).unwrap();
        let saved: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(dir.path().join(SETTINGS_FILE)).unwrap())
                .unwrap();
        assert_eq!(saved["modules"]["broken.tool"]["enabled"], "invalid");
        assert_eq!(saved["modules"]["future.tool"]["unknown"], 123);
        assert_eq!(saved["future_global"]["keep"], true);
        assert!(saved.get("json_indent").is_none());
        assert!(saved.get("json_editor_size").is_none());
        let loaded = Settings::load(dir.path()).unwrap();
        assert_eq!(loaded.modules, settings.modules);
    }

    #[test]
    fn legacy_fields_do_not_replace_existing_tool_config() {
        let mut settings: Settings = serde_json::from_value(serde_json::json!({
            "json_indent": "Two",
            "json_editor_size": [900, 600],
            "modules": {"devtools.json": {"version": 99, "settings": {"indent": "Future"}, "future": true}}
        })).unwrap();
        let before = settings.modules["devtools.json"].clone();
        settings.migrate_tools();
        assert_eq!(settings.modules["devtools.json"], before);
        assert!(!settings.extra.contains_key("json_indent"));
    }

    #[test]
    fn invalid_legacy_tool_data_survives_without_resetting_global_settings() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(SETTINGS_FILE), r#"{"poll_interval_ms":250,"json_indent":{"unknown":true},"json_editor_size":"broken"}"#).unwrap();
        let settings = Settings::load(dir.path()).unwrap();
        assert_eq!(settings.poll_interval_ms, 250);
        assert!(settings.modules["devtools.json"].raw_invalid.is_some());
        settings.save(dir.path()).unwrap();
        let saved: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(dir.path().join(SETTINGS_FILE)).unwrap())
                .unwrap();
        assert_eq!(
            saved["modules"]["devtools.json"]["settings"]["indent"]["unknown"],
            true
        );
        assert_eq!(saved["modules"]["devtools.json"]["window_size"], "broken");
        assert_eq!(saved["poll_interval_ms"], 250);
    }

    #[test]
    fn missing_fields_use_defaults_and_bad_file_is_moved_aside() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(SETTINGS_FILE), r#"{"hotkey":"Cmd+B"}"#).unwrap();
        let settings = Settings::load(dir.path()).unwrap();
        assert_eq!(settings.hotkey, "Cmd+B");
        assert_eq!(settings.poll_interval_ms, 500);

        fs::write(dir.path().join(SETTINGS_FILE), "{oops").unwrap();
        assert_eq!(Settings::load(dir.path()).unwrap(), Settings::default());
        assert!(fs::read_dir(dir.path()).unwrap().any(|entry| entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("settings.invalid.")));
    }

    #[test]
    fn unreadable_settings_are_reported_without_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join(SETTINGS_FILE)).unwrap();
        assert!(Settings::load(dir.path()).is_err());
        assert!(dir.path().join(SETTINGS_FILE).is_dir());
    }

    #[test]
    fn orders_tabs_and_follows_lists() {
        let hidden = |tab| TabSetting {
            tab,
            visible: false,
        };
        let shown = |tab| TabSetting { tab, visible: true };
        // 默认：内置标签在前，列表按创建顺序在后，都显示。
        let tabs = Settings::default().ordered_tabs(&[1, 7]);
        assert_eq!(
            tabs,
            [
                shown(Tab::Text),
                shown(Tab::Link),
                shown(Tab::Image),
                shown(Tab::Files),
                shown(Tab::List(1)),
                shown(Tab::List(7)),
            ]
        );
        // 保存的顺序优先；已删除的列表（3）去掉，新建的列表（9）补在最后。
        let settings = Settings {
            tabs: vec![
                shown(Tab::List(1)),
                hidden(Tab::Image),
                hidden(Tab::List(3)),
                shown(Tab::Text),
                shown(Tab::Link),
                shown(Tab::Files),
            ],
            ..Settings::default()
        };
        assert_eq!(
            settings.ordered_tabs(&[1, 9]),
            [
                shown(Tab::List(1)),
                hidden(Tab::Image),
                shown(Tab::Text),
                shown(Tab::Link),
                shown(Tab::Files),
                shown(Tab::List(9)),
            ]
        );
        // 序列化成可读的 JSON。
        let json = serde_json::to_string(&settings.tabs[..2]).unwrap();
        assert_eq!(
            json,
            r#"[{"tab":{"list":1},"visible":true},{"tab":"image","visible":false}]"#
        );
    }
}
