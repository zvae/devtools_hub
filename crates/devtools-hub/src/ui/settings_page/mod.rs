//! 设置页支持分类视图与经典长页，可在标题栏切换。
//!
//! 采用 macOS 偏好设置常见的“左侧标签、右侧控件”行布局，布尔项使用开关。
//!
//! 各分组分在不同文件里：
//! - `general`：通用、外观、粘贴、鼠标中键、截屏与贴图、记录；
//! - `rules`：隐私与排除规则；
//! - `lists`：分类标签、列表与数据；
//! - `about`：版本信息与检查更新；
//! - `navigation`：分类侧栏与功能模块导航；
//! - `classic`：经典长页与直接定位分组；
//! - `shortcuts`：宿主与工具共用的快捷键录制；
//! - `theme`：主题选择器；
//! - `rows`：分组卡片、行、开关等通用的行控件。

mod about;
mod classic;
mod general;
mod lists;
pub(in crate::ui) mod navigation;
mod rows;
mod rules;
mod shortcuts;
#[cfg(test)]
mod tests;
mod theme;
mod tools;
mod translate;

use devtools_clipboard::{ClipList, SourceApp, Store, StoreStats};
use egui::{Align, Key, Rect, RichText, Ui, Vec2};

use super::fonts;
use super::glass;
use super::icons::Icon;
use super::style::{self, Palette};
use super::widgets::{centered_row, drag_window, icon_button};
use super::{HubApp, Page};
use crate::hotkey::HotkeyAction;
use crate::platform::{login_item, workspace, Backdrop};
use crate::settings::SettingsLayout;
use general::{appearance_section, middle_click_section, record_section};
use navigation::{Category, ModulePage};
use rows::section;
use shortcuts::ShortcutTarget;

/// 设置页自己的界面状态（设置本身保存在 `HubApp::settings`）。
#[derive(Default)]
pub struct SettingsView {
    pub(in crate::ui) category: Category,
    pub(in crate::ui) module: ModulePage,
    #[cfg(test)]
    content_scroll: Option<(egui::Id, f32)>,
    /// 正在录制的全局快捷键（录制期间旧快捷键暂时注销）。
    recording_hotkey: Option<ShortcutTarget>,
    translate_reset_confirm: bool,
    translate_custom: translate::WebsiteDraft,
    translate_config: Option<devtools_translate::TranslateSettings>,
    pub reveal_translate: bool,
    /// 排除规则里手动输入的 Bundle ID / 程序名。
    manual_bundle_id: String,
    /// “列表”分组里输入的新列表名。
    new_list_name: String,
    /// 正在重命名的列表：（列表 id，输入框里的名字）。
    renaming: Option<(i64, String)>,
    /// 点了“清空历史…”，等待再确认一次。
    confirm_clear: bool,
    // 以下在打开设置页时从数据库和系统读取一次（见 `refresh`）。
    stats: StoreStats,
    recent_sources: Vec<SourceApp>,
    lists: Vec<ClipList>,
    launch_at_login: bool,
    /// 操作结果或错误，显示在“数据”分组底部。
    message: Option<String>,
    /// 下一帧进入“关于与更新”（菜单栏的“发现新版本”入口）。
    pub reveal_update: bool,
    /// 下一帧滚动到“分类标签”分组（从面板的“编辑分类标签…”打开设置时）。
    pub reveal_tabs: bool,
    /// 下一帧滚动到“截屏与贴图”分组（没有屏幕录制权限、无法截屏时）。
    pub reveal_snip: bool,
    /// 浮在内容上面的标题栏的高度（上一帧量出来的）。
    header_height: f32,
}

#[derive(Default)]
struct Reveal {
    tabs: bool,
    translate: bool,
    snip: bool,
    update: bool,
}

impl SettingsView {
    /// 打开设置页时重新读取统计、最近的来源应用、列表与登录启动状态。
    pub fn refresh(&mut self, store: &Store) {
        self.stats = store.stats().unwrap_or_default();
        self.recent_sources = store.recent_sources(30).unwrap_or_default();
        self.lists = store.lists().unwrap_or_default();
        self.launch_at_login = login_item::is_enabled();
        self.confirm_clear = false;
        self.translate_reset_confirm = false;
        self.translate_config = None;
        self.message = None;
    }
}

impl HubApp {
    /// 根据保存的偏好绘制分类设置或经典长页，共用标题栏与保存逻辑。
    ///
    /// 控件改的是设置的一份副本，绘制结束后与原设置比较，有变化才保存并应用。
    pub(super) fn settings_ui(&mut self, ui: &mut Ui) {
        let palette = self.palette(ui.ctx());
        let escape = self.settings_view.recording_hotkey.is_none()
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape));
        // 保留顶部玻璃栏的高度，导航和内容各自在下方布局。
        let window = ui.max_rect().expand(f32::from(style::PAD));
        let top = self.settings_view.header_height;
        let mut settings = self.settings.clone();
        let mut open_url = None;
        let reveal = Reveal {
            tabs: std::mem::take(&mut self.settings_view.reveal_tabs),
            translate: std::mem::take(&mut self.settings_view.reveal_translate),
            snip: std::mem::take(&mut self.settings_view.reveal_snip),
            update: std::mem::take(&mut self.settings_view.reveal_update),
        };
        if self.settings.settings_layout == SettingsLayout::Categorized {
            if reveal.tabs {
                self.select_settings_category(Category::Clipboard);
            }
            if reveal.translate {
                self.select_settings_category(Category::Modules);
                self.settings_view.module = ModulePage::Translate;
            }
            if reveal.snip {
                self.select_settings_category(Category::Modules);
                self.settings_view.module = ModulePage::Snip;
            }
            if reveal.update {
                self.select_settings_category(Category::About);
            }
        }
        let classic = self.settings.settings_layout == SettingsLayout::Classic;
        // 经典长页和面板列表一样让内容从窗口顶部开始、滚到标题栏后面；分类视图的
        // 标题是固定区域，内容只从标题栏下方开始，避免把已裁剪的滚动内容采样进去。
        let inner = if classic {
            ui.max_rect()
        } else {
            Rect::from_min_max(
                egui::pos2(ui.max_rect().left(), window.top() + top + 8.0),
                ui.max_rect().max,
            )
        };
        let mut source = None;
        ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(inner));
            let layer = ui.layer_id();
            let start = glass::Source::shape_count(ui.ctx(), layer);
            if classic {
                self.classic_settings_ui(
                    ui,
                    &palette,
                    &mut settings,
                    &reveal,
                    &mut open_url,
                    window.top() + top,
                );
            } else {
                egui::Panel::left("settings-navigation")
                    .exact_size(164.0)
                    .resizable(false)
                    .frame(egui::Frame::NONE.inner_margin(egui::Margin {
                        right: 12,
                        ..Default::default()
                    }))
                    .show(ui, |ui| {
                        egui::Panel::bottom("settings-sidebar-footer")
                            .resizable(false)
                            .show_separator_line(false)
                            .frame(egui::Frame::NONE.inner_margin(egui::Margin {
                                top: 12,
                                bottom: 8,
                                ..Default::default()
                            }))
                            .show(ui, |ui| navigation::sidebar_footer(ui, &palette));
                        egui::ScrollArea::vertical()
                            .id_salt("settings-sidebar")
                            .show(ui, |ui| {
                                for category in Category::ALL {
                                    if navigation::category_button(
                                        ui,
                                        category,
                                        self.settings_view.category == category,
                                        &palette,
                                    )
                                    .clicked()
                                    {
                                        self.select_settings_category(category);
                                    }
                                    ui.add_space(3.0);
                                }
                            });
                    });
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE.inner_margin(egui::Margin {
                        left: 14,
                        right: 4,
                        ..Default::default()
                    }))
                    .show(ui, |ui| {
                        let category = self.settings_view.category;
                        egui::Panel::top("settings-category-heading")
                            .show_separator_line(false)
                            .frame(egui::Frame::NONE.fill(palette.background).inner_margin(
                                egui::Margin {
                                    bottom: 10,
                                    ..Default::default()
                                },
                            ))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(category.title())
                                        .size(21.0)
                                        .family(egui::FontFamily::Name(fonts::SEMIBOLD.into()))
                                        .color(palette.text),
                                );
                                ui.label(
                                    RichText::new(category.description())
                                        .size(12.0)
                                        .color(palette.weak),
                                );
                                ui.add_space(10.0);
                                if category == Category::Modules {
                                    ui.horizontal_wrapped(|ui| {
                                        for module in ModulePage::ALL {
                                            if ui
                                                .selectable_label(
                                                    self.settings_view.module == module,
                                                    module.title(),
                                                )
                                                .clicked()
                                            {
                                                self.cancel_hotkey_recording();
                                                self.settings_view.module = module;
                                                self.settings_view.translate_reset_confirm = false;
                                            }
                                        }
                                    });
                                    ui.add_space(8.0);
                                }
                            });
                        let module =
                            (category == Category::Modules).then_some(self.settings_view.module);
                        let _scroll = egui::ScrollArea::vertical()
                            .id_salt(("settings-content", category, module))
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                self.settings_category_ui(
                                    ui,
                                    &palette,
                                    &mut settings,
                                    reveal.tabs,
                                    &mut open_url,
                                );
                                ui.add_space(16.0);
                            });
                        #[cfg(test)]
                        {
                            self.settings_view.content_scroll =
                                Some((_scroll.id, _scroll.state.offset.y));
                        }
                    });
            }
            source = Some(glass::Source {
                layer,
                shapes: start..glass::Source::shape_count(ui.ctx(), layer),
            });
        });
        if let Some(message) = self.settings_view.message.as_ref().filter(|_| {
            self.settings.settings_layout == SettingsLayout::Categorized
                && self.settings_view.category != Category::Data
        }) {
            self.show_toast(message.clone());
            self.settings_view.message = None;
        }
        // 分类视图的标题是固定区域，不能把已裁剪的滚动内容重新采样到它后面。
        let header_source = classic.then_some(source.as_ref()).flatten();
        if let Some(liquid) = &self.liquid {
            liquid.capture(ui.ctx(), header_source, window, palette.background);
        }
        let switch_to = self.settings_header(ui, &palette, window, header_source, escape);
        if let Some(url) = open_url {
            // 面板浮在其他窗口之上，打开浏览器后收起，免得挡住网页。
            workspace::open_url(&url);
            self.hide_panel(false);
        }

        if settings != self.settings {
            let old = std::mem::replace(&mut self.settings, settings);
            let changed_hosts: Vec<(HotkeyAction, String)> = HotkeyAction::ALL
                .into_iter()
                .filter(|action| self.settings.hotkey(*action) != old.hotkey(*action))
                .map(|action| (action, old.hotkey(action).to_owned()))
                .collect();
            let changed_tools: Vec<(&'static str, Option<String>)> =
                devtools_tools::registrations()
                    .iter()
                    .filter_map(|tool| {
                        let old_spec = effective_tool_hotkey(&old, tool.id, tool.default_hotkey);
                        let new_spec =
                            effective_tool_hotkey(&self.settings, tool.id, tool.default_hotkey);
                        (old_spec != new_spec).then(|| {
                            (
                                tool.id,
                                old.modules
                                    .get(tool.id)
                                    .and_then(|config| config.hotkey.clone()),
                            )
                        })
                    })
                    .collect();
            if self.settings.theme_mode != old.theme_mode {
                self.ctx.set_theme(self.settings.theme_mode.preference());
                self.ctx.request_repaint();
            }
            // 快捷键注册失败（与其他功能冲突或被系统占用）时回滚到旧值并恢复旧注册，
            // 避免录制期间被注销的旧快捷键丢失；错误提示在持久化之后补回。
            let mut failed_hosts = Vec::new();
            for (action, old_spec) in changed_hosts {
                self.apply_hotkey(action);
                let Some(error) = self.hotkey_errors[action.index()].clone() else {
                    continue;
                };
                if self.settings.hotkey(action) == old_spec {
                    continue;
                }
                *self.settings.hotkey_mut(action) = old_spec;
                self.apply_hotkey(action);
                failed_hosts.push((action, error));
            }
            self.persist_settings();
            let mut failed_tools = Vec::new();
            for (id, old_hotkey) in changed_tools {
                let Some(error) = self.tool_hotkey_errors.get(id).cloned() else {
                    continue;
                };
                let Some(config) = self.settings.modules.get_mut(id) else {
                    continue;
                };
                if config.hotkey == old_hotkey {
                    continue;
                }
                config.hotkey = old_hotkey;
                failed_tools.push((id, error));
            }
            if !failed_tools.is_empty() {
                self.persist_settings();
            }
            for (action, error) in failed_hosts {
                self.hotkey_errors[action.index()] = Some(error);
            }
            for (id, error) in failed_tools {
                self.tool_hotkey_errors.insert(id, error);
            }
            self.sync_middle_click();
        }
        if self.page == Page::Settings {
            if let Some(layout) = switch_to {
                self.switch_settings_layout(layout);
            }
        }
    }

    fn switch_settings_layout(&mut self, layout: SettingsLayout) {
        if layout == self.settings.settings_layout {
            return;
        }
        self.cancel_hotkey_recording();
        self.remember_viewport_size();
        self.settings_view.confirm_clear = false;
        self.settings_view.translate_reset_confirm = false;
        self.settings.settings_layout = layout;
        self.apply_min_size();
        self.resize_window(self.settings.settings_window_size());
        self.persist_settings();
    }

    fn select_settings_category(&mut self, category: Category) {
        if self.settings_view.category != category {
            self.cancel_hotkey_recording();
            self.settings_view.confirm_clear = false;
            self.settings_view.translate_reset_confirm = false;
            self.settings_view.category = category;
            self.ctx.request_repaint();
        }
    }

    fn settings_category_ui(
        &mut self,
        ui: &mut Ui,
        palette: &Palette,
        settings: &mut crate::settings::Settings,
        reveal_tabs: bool,
        open_url: &mut Option<String>,
    ) {
        match self.settings_view.category {
            Category::General => {
                section(ui, palette, "启动与窗口", |ui| {
                    self.general_section(ui, palette, settings)
                });
                section(ui, palette, "布局与外观", |ui| {
                    self.layout_settings_section(ui, palette, settings)
                });
            }
            Category::Clipboard => {
                section(ui, palette, "记录与保留", |ui| {
                    record_section(ui, palette, settings)
                });
                section(ui, palette, "粘贴行为", |ui| {
                    self.paste_section(ui, palette, settings)
                });
                let tabs = section(ui, palette, "分类标签", |ui| {
                    self.tabs_section(ui, palette, settings)
                });
                if reveal_tabs {
                    tabs.scroll_to_me(Some(Align::Min));
                }
                section(ui, palette, "列表", |ui| self.lists_section(ui, palette));
            }
            Category::Shortcuts => {
                section(ui, palette, "全局快捷键", |ui| {
                    for (index, action) in HotkeyAction::ALL.into_iter().enumerate() {
                        if index > 0 {
                            rows::divider(ui, palette);
                        }
                        self.hotkey_row(ui, palette, settings, action);
                    }
                    rows::hint(ui, palette, "文件搜索与翻译的快捷键在相应模块启用后生效");
                });
                section(ui, palette, "鼠标中键", |ui| {
                    middle_click_section(ui, palette, settings)
                });
                section(ui, palette, "工具快捷键", |ui| {
                    self.tool_shortcuts_section(ui, palette, settings)
                });
            }
            Category::Modules => {
                let module = self.settings_view.module;
                section(ui, palette, module.title(), |ui| match module {
                    ModulePage::Search => self.search_section(ui, palette, settings),
                    ModulePage::Translate => self.translate_section(ui, palette, settings),
                    ModulePage::Snip => self.snip_section(ui, palette, settings),
                    ModulePage::Tools => self.tool_settings_section(ui, palette, settings),
                });
            }
            Category::Privacy => {
                section(ui, palette, "隐私与排除规则", |ui| {
                    self.rules_section(ui, palette, settings)
                });
            }
            Category::Data => {
                section(ui, palette, "本机数据", |ui| {
                    self.data_section(ui, palette)
                });
            }
            Category::About => {
                section(ui, palette, "版本与更新", |ui| {
                    ui.add_space(8.0);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new("DevTools Hub")
                                .size(24.0)
                                .strong()
                                .color(palette.text),
                        );
                        ui.label(
                            RichText::new("剪贴板与常用开发工具")
                                .size(12.0)
                                .color(palette.weak),
                        );
                        ui.add_space(12.0);
                        *open_url = self.about_section(ui, palette, settings);
                    });
                    ui.add_space(8.0);
                });
                section(ui, palette, "更新偏好", |ui| {
                    rows::switch_row(
                        ui,
                        palette,
                        "自动检查更新",
                        &mut settings.auto_check_updates,
                    );
                    rows::hint(
                        ui,
                        palette,
                        "启动时和之后每天检查一次 GitHub 上是否有新版本",
                    );
                });
            }
        }
    }

    fn layout_settings_section(
        &mut self,
        ui: &mut Ui,
        palette: &Palette,
        settings: &mut crate::settings::Settings,
    ) {
        rows::row(ui, "主题", |ui| {
            theme::selector(ui, palette, &mut settings.theme_mode)
        });
        rows::divider(ui, palette);
        rows::row(ui, "剪贴板布局", |ui| {
            egui::ComboBox::from_id_salt("settings-panel-mode")
                .selected_text(match settings.panel_mode {
                    crate::settings::PanelMode::Compact => "紧凑列表",
                    crate::settings::PanelMode::Split => "双栏预览",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut settings.panel_mode,
                        crate::settings::PanelMode::Compact,
                        "紧凑列表",
                    );
                    ui.selectable_value(
                        &mut settings.panel_mode,
                        crate::settings::PanelMode::Split,
                        "双栏预览",
                    );
                });
        });
        rows::hint(ui, palette, "返回剪贴板后生效，也可用布局按钮或快捷键切换");
        if self.backdrop != Backdrop::Opaque {
            rows::divider(ui, palette);
            appearance_section(ui, palette, settings);
        }
    }

    /// 分类视图前往快捷键分类修改；经典长页在分组中直接编辑。
    pub(super) fn shortcut_link(
        &mut self,
        ui: &mut Ui,
        palette: &Palette,
        settings: &mut crate::settings::Settings,
        action: HotkeyAction,
    ) {
        if settings.settings_layout == SettingsLayout::Classic {
            self.hotkey_row(ui, palette, settings, action);
            return;
        }
        rows::row(ui, action.label(), |ui| {
            if ui.link("修改快捷键").clicked() {
                self.select_settings_category(Category::Shortcuts);
            }
            let label = crate::hotkey::display(settings.hotkey(action));
            ui.label(
                RichText::new(if label.is_empty() {
                    "未设置"
                } else {
                    &label
                })
                .color(palette.weak),
            );
        });
    }

    /// 浮在内容上面的标题栏：返回按钮与“设置”。
    fn settings_header(
        &mut self,
        ui: &mut Ui,
        palette: &Palette,
        window: Rect,
        source: Option<&glass::Source>,
        escape: bool,
    ) -> Option<SettingsLayout> {
        let mut switch_to = None;
        egui::Area::new(ui.id().with("settings-header"))
            .order(egui::Order::Middle)
            .fixed_pos(window.min)
            .constrain(false)
            .show(ui.ctx(), |ui| {
                ui.set_width(window.width());
                let bar = glass::Bar::begin(ui.painter());
                let last = Rect::from_min_size(
                    window.min,
                    Vec2::new(window.width(), self.settings_view.header_height),
                );
                drag_window(ui, last);
                egui::Frame::NONE
                    .inner_margin(egui::Margin {
                        left: style::PAD,
                        right: style::PAD,
                        top: style::PAD,
                        bottom: 6,
                    })
                    .show(ui, |ui| {
                        centered_row(ui, 30.0, |ui| {
                            if icon_button(ui, Icon::Back, false, palette).clicked() || escape {
                                self.cancel_hotkey_recording();
                                self.set_page(Page::Panel);
                            }
                            ui.label(
                                RichText::new("设置")
                                    .size(15.0)
                                    .family(egui::FontFamily::Name(fonts::SEMIBOLD.into()))
                                    .color(palette.text),
                            );
                            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                                for (layout, label) in [
                                    (SettingsLayout::Classic, "经典长页"),
                                    (SettingsLayout::Categorized, "分类视图"),
                                ] {
                                    if ui
                                        .selectable_label(
                                            self.settings.settings_layout == layout,
                                            label,
                                        )
                                        .clicked()
                                    {
                                        switch_to = Some(layout);
                                    }
                                }
                            });
                        });
                    });
                let height = ui.min_rect().bottom() - window.top();
                let rect = Rect::from_min_size(window.min, Vec2::new(window.width(), height));
                let liquid = self.liquid.as_ref().map(|liquid| (liquid, 0));
                let tint = glass::tint(palette, liquid.is_some());
                bar.finish(
                    ui.painter(),
                    rect,
                    glass::Edge::Top,
                    crate::platform::panel::CORNER_RADIUS as f32,
                    source,
                    tint,
                    liquid,
                );
                if (height - self.settings_view.header_height).abs() > 0.5 {
                    self.settings_view.header_height = height;
                    ui.ctx().request_discard("标题栏的高度变了");
                }
            });
        switch_to
    }

    /// 按当前设置重新注册某个全局快捷键，失败时把原因显示在快捷键一行下面。
    pub(in crate::ui) fn apply_hotkey(&mut self, action: HotkeyAction) {
        if self.settings_view.recording_hotkey == Some(ShortcutTarget::Host(action)) {
            if let Some(service) = &mut self.hotkeys {
                service.suspend(action);
            }
            return;
        }
        // 文件搜索关闭时注销它的热键，避免关掉功能还占着组合键（§4.3）。
        let enabled = match action {
            HotkeyAction::Search => self.settings.search_enabled,
            HotkeyAction::Translate => {
                self.settings.translate_enabled && devtools_translate::availability().is_ok()
            }
            _ => true,
        };
        self.hotkey_errors[action.index()] = match &mut self.hotkeys {
            Some(service) => {
                if enabled {
                    service.apply(action, self.settings.hotkey(action)).err()
                } else {
                    service.suspend(action);
                    None
                }
            }
            None => Some("全局快捷键服务不可用".into()),
        };
    }
}

/// 工具当前实际生效的快捷键（禁用时为无快捷键，未配置时使用工具默认值）。
fn effective_tool_hotkey(settings: &crate::settings::Settings, id: &str, default: &str) -> String {
    match settings.modules.get(id) {
        Some(config) if !config.enabled => String::new(),
        Some(config) => config.hotkey.as_deref().unwrap_or(default).to_owned(),
        None => default.to_owned(),
    }
}
