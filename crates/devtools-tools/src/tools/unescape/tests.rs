//! 验证默认解码、选区识别，以及复制、规则切换和不同窗口尺寸的离屏界面。

use super::*;
use devtools_module_api::ToolModule;

#[test]
fn defaults_to_mixed_decode_and_loads_selected_text() {
    let mut tool = CodecTool::new_decoder(&SPEC, 2);
    assert!(tool.view.decode);
    assert_eq!(tool.view.variant, 2);
    for text in ["{&quot;account&quot;:", r#"{\\"account\\":"#] {
        tool.activate(Some(Selection::Text(text.into())));
        assert!(tool.view.decode);
        assert_eq!(tool.view.result(&SPEC).unwrap(), r#"{"account":"#);
    }
    let descriptor = descriptor();
    assert!((descriptor.matches)(&Selection::Text("&#x20;".into())));
    assert!(!(descriptor.matches)(&Selection::Text("普通文本".into())));
}

#[test]
#[ignore = "需要 GPU 离屏渲染，手动运行"]
fn snapshot_unescape() {
    use egui_kittest::kittest::Queryable;

    for (theme, suffix) in [(egui::Theme::Dark, "dark"), (egui::Theme::Light, "light")] {
        let mut tool = CodecTool::new_decoder(&SPEC, 2);
        tool.view.input = r#"&#x20;例如：{\\"account\\": &quot;oauth2Account&quot;, &quot;name&quot;: &quot;oauth2Name&quot;, &quot;email&quot;: &quot;email&quot;}"#.into();
        let mut harness = crate::test_support::harness(tool, theme, egui::vec2(680.0, 560.0));
        crate::test_support::save(&mut harness, &format!("unescape-{suffix}"));
        harness.get_by_label("复制").click();
        harness.run_steps(2);
        assert_eq!(harness.state().copied.as_ref().unwrap().0, " 例如：{\"account\": \"oauth2Account\", \"name\": \"oauth2Name\", \"email\": \"email\"}");
        harness.get_by_label("混合").hover();
        harness.run_steps(3);
        crate::test_support::save(&mut harness, &format!("unescape-hint-{suffix}"));
        harness.get_by_label("作为输入").click();
        harness.run_steps(2);
        assert!(!harness.state().tool.view.decode);
        crate::test_support::save(&mut harness, &format!("unescape-encode-{suffix}"));
        harness.get_by_label("转义 → 文本").click();
        harness.get_by_label("反斜杠").click();
        harness.state_mut().tool.view.input = r"\uD800".into();
        harness.run_steps(2);
        assert!(harness.state_mut().tool.view.result(&SPEC).is_err());
        crate::test_support::save(&mut harness, &format!("unescape-error-{suffix}"));
        harness.set_size(egui::vec2(380.0, 640.0));
        harness.run_steps(3);
        crate::test_support::save(&mut harness, &format!("unescape-narrow-{suffix}"));
        harness.set_size(egui::vec2(680.0, 800.0));
        harness.run_steps(3);
        crate::test_support::save(&mut harness, &format!("unescape-tall-{suffix}"));
        harness.key_press(egui::Key::Escape);
        harness.run_steps(2);
        assert!(harness.state().closed);
    }
}
