use super::*;
use crate::settings::{PanelMode, Settings};
use crate::shared::Shared;
use egui_kittest::{kittest::Queryable, Harness};

fn app(dir: &std::path::Path) -> HubApp {
    let settings = Settings::default();
    HubApp::build(
        egui::Context::default(),
        Shared::new(&settings),
        Store::open(dir).unwrap(),
        dir.to_path_buf(),
        settings,
    )
}

fn harness(dir: &std::path::Path) -> Harness<'static, HubApp> {
    let mut harness = Harness::builder()
        .with_size(egui::vec2(820.0, 640.0))
        .build_ui_state(
            |ui, app: &mut HubApp| {
                app.handle_events();
                app.draw(ui);
            },
            app(dir),
        );
    let ctx = harness.ctx.clone();
    style::install(&ctx);
    harness.state_mut().ctx = ctx;
    harness.state_mut().on_shown(Page::Settings);
    harness.run_steps(4);
    harness
}

fn select(harness: &mut Harness<'_, HubApp>, category: Category) {
    harness
        .get_all_by_label(category.title())
        .next()
        .unwrap()
        .click();
    harness.run_steps(3);
    assert_eq!(harness.state().settings_view.category, category);
}

#[test]
fn settings_navigation_shows_only_the_selected_category() {
    let dir = tempfile::tempdir().unwrap();
    let mut harness = harness(dir.path());
    harness.get_by_label("启动与窗口");
    assert!(harness.query_by_label("记录与保留").is_none());
    select(&mut harness, Category::Data);
    harness.get_by_label("占用空间");
    assert!(harness.query_by_label("启动与窗口").is_none());
    select(&mut harness, Category::Privacy);
    harness.get_by_label("隐私与排除规则");
    select(&mut harness, Category::About);
    harness.get_by_label("检查更新");
    select(&mut harness, Category::General);
    harness.get_by_label("剪贴板布局");
}

#[test]
fn settings_deep_links_open_the_corresponding_category_and_module() {
    let dir = tempfile::tempdir().unwrap();
    let mut harness = harness(dir.path());
    harness.state_mut().settings_view.reveal_tabs = true;
    harness.run_steps(4);
    assert_eq!(harness.state().settings_view.category, Category::Clipboard);
    assert!(!harness.state().settings_view.reveal_tabs);
    harness.get_by_label("分类标签");
    harness.state_mut().settings_view.reveal_translate = true;
    harness.run_steps(4);
    assert_eq!(harness.state().settings_view.category, Category::Modules);
    assert_eq!(harness.state().settings_view.module, ModulePage::Translate);
    harness.get_by_label("添加网站…");
    harness.state_mut().settings_view.reveal_snip = true;
    harness.run_steps(3);
    assert_eq!(harness.state().settings_view.module, ModulePage::Snip);
    harness
        .state()
        .shared
        .post(crate::shared::AppEvent::RevealUpdate);
    harness.run_steps(3);
    assert_eq!(harness.state().settings_view.category, Category::About);
}

#[test]
fn settings_navigation_cancels_hotkey_recording_and_destructive_confirmation() {
    let dir = tempfile::tempdir().unwrap();
    let mut harness = harness(dir.path());
    select(&mut harness, Category::Shortcuts);
    harness.get_all_by_label("录制").next().unwrap().click();
    harness.run_steps(2);
    assert_eq!(
        harness.state().settings_view.recording_hotkey,
        Some(ShortcutTarget::Host(HotkeyAction::Panel))
    );
    select(&mut harness, Category::Data);
    assert!(harness.state().settings_view.recording_hotkey.is_none());
    harness.get_by_label("清空历史…").click();
    harness.run_steps(2);
    assert!(harness.state().settings_view.confirm_clear);
    select(&mut harness, Category::General);
    assert!(!harness.state().settings_view.confirm_clear);
}

#[test]
fn settings_categories_remember_scroll_independently_of_the_module_selection() {
    let dir = tempfile::tempdir().unwrap();
    let mut harness = harness(dir.path());
    select(&mut harness, Category::Clipboard);
    harness.hover_at(egui::pos2(600.0, 400.0));
    harness.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        phase: egui::TouchPhase::Move,
        delta: egui::vec2(0.0, -300.0),
        modifiers: egui::Modifiers::NONE,
    });
    harness.run_steps(12);
    let before = harness.state().settings_view.content_scroll.unwrap();
    assert!(before.1 > 100.0, "应滚动剪贴板分类的内容");
    select(&mut harness, Category::Modules);
    harness.get_by_label("翻译").click();
    harness.run_steps(3);
    select(&mut harness, Category::Clipboard);
    let after = harness.state().settings_view.content_scroll.unwrap();
    assert_eq!(before.0, after.0);
    assert!((before.1 - after.1).abs() < 1.0);
    harness.key_press(egui::Key::Escape);
    harness.run_steps(2);
    assert_eq!(harness.state().page, Page::Panel);
    harness.state_mut().on_shown(Page::Settings);
    harness.run_steps(2);
    assert_eq!(harness.state().settings_view.category, Category::Clipboard);
}

fn at_size(app: &mut HubApp, size: [f32; 2], action: impl FnOnce(&mut HubApp)) -> egui::FullOutput {
    let ctx = app.ctx.clone();
    let mut input = egui::RawInput::default();
    input
        .viewports
        .get_mut(&egui::ViewportId::ROOT)
        .unwrap()
        .inner_rect = Some(Rect::from_min_size(egui::Pos2::ZERO, size.into()));
    let mut action = Some(action);
    let mut output = ctx.run_ui(input, |_| {
        if let Some(action) = action.take() {
            action(app);
        }
    });
    output.textures_delta.clear();
    output
}

#[test]
fn settings_size_is_independent_and_return_restores_each_panel_layout() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app(dir.path());
    for (mode, panel_size) in [
        (PanelMode::Compact, [410.0, 650.0]),
        (PanelMode::Split, [900.0, 700.0]),
    ] {
        app.settings.panel_mode = mode;
        at_size(&mut app, panel_size, |app| app.set_page(Page::Settings));
        assert_eq!(app.settings.panel_size(), panel_size);
        let output = at_size(&mut app, [860.0, 680.0], |app| app.set_page(Page::Panel));
        assert_eq!(app.settings.settings_size, [860.0, 680.0]);
        assert_eq!(app.shared.settings_size(), [860.0, 680.0]);
        assert_eq!(app.settings.panel_size(), panel_size);
        assert!(output.viewport_output[&egui::ViewportId::ROOT].commands.iter().any(|cmd|
            matches!(cmd, egui::ViewportCommand::InnerSize(size) if *size == egui::vec2(panel_size[0], panel_size[1]))));
    }
    assert_eq!(
        Settings::load(dir.path()).unwrap().settings_size,
        [860.0, 680.0]
    );
}

#[test]
fn settings_external_show_does_not_save_the_resized_window_as_the_panel_size() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app(dir.path());
    at_size(&mut app, [820.0, 640.0], |app| app.on_shown(Page::Settings));
    assert_eq!(app.settings.window_size, [380.0, 640.0]);
    assert_eq!(app.settings.settings_size, [820.0, 640.0]);
}

#[test]
fn settings_layout_header_switches_views_and_persists_the_choice() {
    use crate::settings::{Retention, SettingsLayout};
    let dir = tempfile::tempdir().unwrap();
    let mut harness = harness(dir.path());
    harness.state_mut().settings.retention = Retention::Forever;
    harness.get_by_label("经典长页").click();
    harness.run_steps(3);
    harness.set_size(egui::vec2(380.0, 640.0));
    harness.run_steps(3);
    assert_eq!(
        harness.state().settings.settings_layout,
        SettingsLayout::Classic
    );
    assert_eq!(
        Settings::load(dir.path()).unwrap().settings_layout,
        SettingsLayout::Classic
    );
    assert_eq!(harness.state().shared.settings_size(), [380.0, 640.0]);
    harness.get_by_label("通用");
    harness.get_by_label("唤起快捷键");
    assert!(harness.query_by_label("通用与外观").is_none());
    harness.get_by_label("分类视图").click();
    harness.run_steps(3);
    harness.set_size(egui::vec2(820.0, 640.0));
    harness.run_steps(3);
    assert_eq!(
        harness.state().settings.settings_layout,
        SettingsLayout::Categorized
    );
    harness.get_by_label("启动与窗口");
    assert_eq!(harness.state().settings.retention, Retention::Forever);
    assert_eq!(
        Settings::load(dir.path()).unwrap().settings_layout,
        SettingsLayout::Categorized
    );
}

#[test]
fn settings_layouts_keep_separate_sizes_and_cancel_pending_operations() {
    use crate::settings::SettingsLayout;
    let dir = tempfile::tempdir().unwrap();
    let mut app = app(dir.path());
    app.page = Page::Settings;
    app.settings_view.recording_hotkey = Some(ShortcutTarget::Host(HotkeyAction::Panel));
    app.settings_view.confirm_clear = true;
    let output = at_size(&mut app, [900.0, 720.0], |app| {
        app.switch_settings_layout(SettingsLayout::Classic)
    });
    assert!(app.settings_view.recording_hotkey.is_none());
    assert!(!app.settings_view.confirm_clear);
    assert_eq!(app.settings.settings_size, [900.0, 720.0]);
    assert_eq!(app.shared.settings_size(), [380.0, 640.0]);
    assert!(output.viewport_output[&egui::ViewportId::ROOT].commands.iter().any(|cmd|
        matches!(cmd, egui::ViewportCommand::MinInnerSize(size) if *size == egui::vec2(360.0, 480.0))));
    at_size(&mut app, [410.0, 670.0], |app| {
        app.switch_settings_layout(SettingsLayout::Categorized)
    });
    assert_eq!(app.settings.classic_settings_size, [410.0, 670.0]);
    assert_eq!(app.shared.settings_size(), [900.0, 720.0]);
    assert_eq!(app.settings.window_size, [380.0, 640.0]);
    assert_eq!(app.settings.split_window_size, [760.0, 640.0]);
    let saved = Settings::load(dir.path()).unwrap();
    assert_eq!(saved.settings_size, [900.0, 720.0]);
    assert_eq!(saved.classic_settings_size, [410.0, 670.0]);
}

#[test]
fn classic_settings_deep_links_scroll_without_switching_the_view() {
    use crate::settings::SettingsLayout;
    let dir = tempfile::tempdir().unwrap();
    let mut harness = harness(dir.path());
    harness.get_by_label("经典长页").click();
    harness.run_steps(3);
    harness.set_size(egui::vec2(380.0, 640.0));
    harness.run_steps(3);
    let mut previous = 0.0;
    for target in ["translate", "snip", "tabs", "update"] {
        let view = &mut harness.state_mut().settings_view;
        match target {
            "translate" => view.reveal_translate = true,
            "snip" => view.reveal_snip = true,
            "tabs" => view.reveal_tabs = true,
            "update" => view.reveal_update = true,
            _ => unreachable!(),
        }
        harness.run_steps(12);
        assert_eq!(
            harness.state().settings.settings_layout,
            SettingsLayout::Classic
        );
        let offset = harness.state().settings_view.content_scroll.unwrap().1;
        assert!(offset > previous + 50.0, "{target}: {previous} -> {offset}");
        previous = offset;
    }
    harness.get_by_label("检查更新");
}

#[test]
fn theme_selector_applies_immediately_and_saves_the_preference() {
    use crate::settings::ThemeMode;
    let dir = tempfile::tempdir().unwrap();
    let mut harness = harness(dir.path());
    for (label, mode, preference) in [
        ("浅色", ThemeMode::Light, egui::ThemePreference::Light),
        ("深色", ThemeMode::Dark, egui::ThemePreference::Dark),
        ("跟随系统", ThemeMode::System, egui::ThemePreference::System),
    ] {
        harness.get_by_label(label).click();
        harness.run_steps(3);
        assert_eq!(harness.state().settings.theme_mode, mode);
        assert_eq!(
            harness.ctx.options(|options| options.theme_preference),
            preference
        );
        assert_eq!(Settings::load(dir.path()).unwrap().theme_mode, mode);
    }
}

#[test]
fn theme_startup_and_system_changes_respect_the_saved_preference() {
    use crate::settings::ThemeMode;
    let dir = tempfile::tempdir().unwrap();
    let settings = Settings {
        theme_mode: ThemeMode::Light,
        ..Settings::default()
    };
    let app = HubApp::build(
        egui::Context::default(),
        Shared::new(&settings),
        Store::open(dir.path()).unwrap(),
        dir.path().to_path_buf(),
        settings,
    );
    let ctx = app.ctx.clone();
    assert_eq!(ctx.theme(), egui::Theme::Light);
    let system_frame = |theme| {
        ctx.run_ui(
            egui::RawInput {
                system_theme: Some(theme),
                ..Default::default()
            },
            |_| {},
        )
        .textures_delta
        .clear();
    };
    system_frame(egui::Theme::Dark);
    assert_eq!(ctx.theme(), egui::Theme::Light, "手动浅色不随系统变化");
    ctx.set_theme(ThemeMode::System.preference());
    system_frame(egui::Theme::Light);
    assert_eq!(ctx.theme(), egui::Theme::Light);
    system_frame(egui::Theme::Dark);
    assert_eq!(ctx.theme(), egui::Theme::Dark);
}

#[test]
fn tool_shortcut_records_cancels_and_deletes_without_manual_text_entry() {
    let dir = tempfile::tempdir().unwrap();
    let mut harness = harness(dir.path());
    let tool = devtools_tools::descriptor("devtools.json").unwrap();
    let record = format!("录制{}快捷键", tool.name);
    let delete = format!("删除{}快捷键", tool.name);
    select(&mut harness, Category::Shortcuts);
    harness.hover_at(egui::pos2(600.0, 440.0));
    harness.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        phase: egui::TouchPhase::Move,
        delta: egui::vec2(0.0, -550.0),
        modifiers: egui::Modifiers::NONE,
    });
    harness.run_steps(12);
    harness.get_by_label(&record).click();
    harness.run_steps(2);
    assert!(harness.state().is_recording_tool_hotkey("devtools.json"));
    // 无修饰的普通字母不应成为全局快捷键。
    harness.key_press(egui::Key::A);
    harness.run_steps(2);
    assert!(harness.state().is_recording_tool_hotkey("devtools.json"));
    harness.key_press(egui::Key::Escape);
    harness.run_steps(2);
    assert_eq!(harness.state().page, Page::Settings);
    assert!(!harness.state().is_recording_tool_hotkey("devtools.json"));
    harness.get_by_label(&record).click();
    harness.run_steps(2);
    let modifiers = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
    harness.key_press_modifiers(modifiers, egui::Key::J);
    harness.run_steps(3);
    let expected = crate::hotkey::from_egui(modifiers, egui::Key::J).unwrap();
    assert_eq!(
        harness.state().settings.modules["devtools.json"]
            .hotkey
            .as_deref(),
        Some(expected.as_str())
    );
    assert_eq!(
        Settings::load(dir.path()).unwrap().modules["devtools.json"]
            .hotkey
            .as_deref(),
        Some(expected.as_str())
    );
    harness.get_by_label(&delete).click();
    harness.run_steps(3);
    assert_eq!(
        harness.state().settings.modules["devtools.json"]
            .hotkey
            .as_deref(),
        Some("")
    );
    assert_eq!(
        Settings::load(dir.path()).unwrap().modules["devtools.json"]
            .hotkey
            .as_deref(),
        Some("")
    );
}

#[test]
fn tool_details_use_the_recorder_in_both_settings_layouts() {
    use crate::settings::SettingsLayout;
    for layout in [SettingsLayout::Categorized, SettingsLayout::Classic] {
        let dir = tempfile::tempdir().unwrap();
        let mut harness = harness(dir.path());
        if layout == SettingsLayout::Classic {
            harness.get_by_label("经典长页").click();
            harness.run_steps(3);
            harness.set_size(egui::vec2(380.0, 640.0));
            harness.state_mut().settings_view.reveal_tabs = true;
            harness.run_steps(12);
        } else {
            select(&mut harness, Category::Modules);
            harness.get_by_label("工具").click();
            harness.run_steps(3);
        }
        harness.get_by_label("JSON 编辑器").click();
        harness.run_steps(4);
        harness.get_by_label("录制JSON 编辑器快捷键").click();
        harness.run_steps(2);
        assert!(harness.state().is_recording_tool_hotkey("devtools.json"));
        let modifiers = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
        harness.key_press_modifiers(modifiers, egui::Key::J);
        harness.run_steps(3);
        let expected = crate::hotkey::from_egui(modifiers, egui::Key::J).unwrap();
        assert_eq!(
            harness.state().settings.modules["devtools.json"]
                .hotkey
                .as_deref(),
            Some(expected.as_str())
        );
        harness.get_by_label("恢复默认（未设置）").click();
        harness.run_steps(3);
        assert_eq!(
            harness.state().settings.modules["devtools.json"]
                .hotkey
                .as_deref(),
            Some("")
        );
    }
}

#[test]
fn failed_host_hotkey_change_rolls_back_and_keeps_error() {
    let dir = tempfile::tempdir().unwrap();
    let mut harness = harness(dir.path());
    select(&mut harness, Category::Shortcuts);
    let old = harness
        .state()
        .settings
        .hotkey(HotkeyAction::Panel)
        .to_owned();
    harness.get_all_by_label("录制").next().unwrap().click();
    harness.run_steps(2);
    let modifiers = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
    harness.key_press_modifiers(modifiers, egui::Key::J);
    harness.run_steps(3);
    assert_eq!(harness.state().settings.hotkey(HotkeyAction::Panel), old);
    assert_eq!(
        Settings::load(dir.path())
            .unwrap()
            .hotkey(HotkeyAction::Panel),
        old
    );
    assert!(harness.state().hotkey_errors[HotkeyAction::Panel.index()].is_some());
}

#[test]
fn open_settings_event_saves_previous_page_size_before_switching() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app(dir.path());
    app.page = Page::Panel;
    at_size(&mut app, [500.0, 600.0], |app| {
        app.shared.post(crate::shared::AppEvent::OpenSettings);
        app.handle_events();
    });
    assert_eq!(app.page, Page::Settings);
    assert_eq!(app.settings.window_size, [500.0, 600.0]);
    assert_eq!(app.settings.settings_size, [820.0, 640.0]);
}
