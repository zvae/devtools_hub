use serde::Deserialize;
pub(crate) const TITLEBAR_HEIGHT: i32 = 40;

/// 仅本地顶栏使用；远程网页从不注册 IPC。
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ToolbarMessage {
    Ready,
    Select {
        engine_id: String,
    },
    CloseTab {
        engine_id: String,
    },
    Refresh,
    OpenBrowser,
    Settings,
    TogglePin,
    DragWindow {
        x: i32,
        y: i32,
    },
    ToggleMaximize,
    #[cfg(windows)]
    Minimize,
    #[cfg(windows)]
    Theme {
        background: u32,
    },
    Close,
    CopyText,
    DismissText,
}

pub(crate) fn parse(body: &str) -> Option<ToolbarMessage> {
    if body.len() > 512 {
        return None;
    }
    // serde 对内部 tag 的 unit variant 会忽略多余字段；显式检查键集合。
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let object = value.as_object()?;
    let keys: &[&str] = match object.get("action")?.as_str()? {
        "select" | "close_tab" => &["action", "engine_id"],
        "drag_window" => &["action", "x", "y"],
        #[cfg(windows)]
        "theme" => &["action", "background"],
        _ => &["action"],
    };
    if object.len() != keys.len() || object.keys().any(|key| !keys.contains(&key.as_str())) {
        return None;
    }
    let message: ToolbarMessage = serde_json::from_str(body).ok()?;
    #[cfg(windows)]
    if let ToolbarMessage::Theme { background } = &message {
        if *background > 0x00ff_ffff {
            return None;
        }
    }
    if let ToolbarMessage::Select { engine_id } | ToolbarMessage::CloseTab { engine_id } = &message
    {
        if !crate::engines::valid_engine_id(engine_id) {
            return None;
        }
    }
    if let ToolbarMessage::DragWindow { x, y } = &message {
        if !(0..=16384).contains(x) || !(0..TITLEBAR_HEIGHT).contains(y) {
            return None;
        }
    }
    Some(message)
}

pub(crate) const HTML: &str = include_str!("toolbar.html");

pub(crate) fn toolbar_navigation_allowed(url: &str) -> bool {
    if url == "about:blank" {
        return true;
    }
    // WebView2 的 NavigateToString 在 NavigationStarting 中报告 data URL，
    // 加载后的文档及 IPC 来源仍是 about:blank。只放行内置 HTML，不能开放任意 data 页面。
    #[cfg(windows)]
    {
        use base64::{engine::general_purpose::STANDARD, Engine};
        if let Some(encoded) = url.strip_prefix("data:text/html;charset=utf-8;base64,") {
            return STANDARD
                .decode(encoded)
                .is_ok_and(|html| html == HTML.as_bytes());
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn toolbar_navigation_only_allows_the_embedded_document() {
        assert!(toolbar_navigation_allowed("about:blank"));
        for url in [
            "https://example.com/",
            "file:///toolbar.html",
            "javascript:alert(1)",
            "about:blank#external",
            "data:text/html,<script>alert(1)</script>",
            "data:text/html;charset=utf-8;base64,PGh0bWw+PC9odG1sPg==",
            "data:text/html;charset=utf-8;base64,invalid!",
        ] {
            assert!(!toolbar_navigation_allowed(url), "{url}");
        }
        #[cfg(windows)]
        {
            use base64::{engine::general_purpose::STANDARD, Engine};
            let prefix = "data:text/html;charset=utf-8;base64,";
            assert!(toolbar_navigation_allowed(&format!(
                "{prefix}{}",
                STANDARD.encode(HTML)
            )));
            assert!(!toolbar_navigation_allowed(&format!(
                "{prefix}{}",
                STANDARD.encode(format!("{HTML}<script>alert(1)</script>"))
            )));
        }
    }
    #[test]
    fn titlebar_messages_validate_drag_coordinates_and_window_actions() {
        assert_eq!(
            parse(r#"{"action":"drag_window","x":120,"y":20}"#),
            Some(ToolbarMessage::DragWindow { x: 120, y: 20 })
        );
        assert_eq!(
            parse(r#"{"action":"toggle_maximize"}"#),
            Some(ToolbarMessage::ToggleMaximize)
        );
        for body in [
            r#"{"action":"drag_window","x":120,"y":40}"#,
            r#"{"action":"drag_window","x":16385,"y":20}"#,
            r#"{"action":"drag_window","x":120.5,"y":20}"#,
        ] {
            assert!(parse(body).is_none());
        }
        #[cfg(windows)]
        assert_eq!(
            parse(r#"{"action":"minimize"}"#),
            Some(ToolbarMessage::Minimize)
        );
    }
    #[test]
    fn ipc_rejects_unknown_commands_and_extra_capabilities() {
        #[cfg(windows)]
        {
            assert_eq!(
                parse(r#"{"action":"theme","background":16777215}"#),
                Some(ToolbarMessage::Theme {
                    background: 16777215
                })
            );
            for body in [
                r#"{"action":"theme","background":"white"}"#,
                r#"{"action":"theme","background":-1}"#,
                r#"{"action":"theme","background":16777216}"#,
                r#"{"action":"theme"}"#,
                r#"{"action":"theme","background":0,"color":"red"}"#,
            ] {
                assert!(parse(body).is_none());
            }
        }
        assert_eq!(
            parse(r#"{"action":"refresh"}"#),
            Some(ToolbarMessage::Refresh)
        );
        assert_eq!(
            parse(r#"{"action":"close_tab","engine_id":"bing"}"#),
            Some(ToolbarMessage::CloseTab {
                engine_id: "bing".into()
            })
        );
        for body in [
            r#"{"action":"eval","script":"evil()"}"#,
            r#"{"action":"open_browser","url":"file:///etc/passwd"}"#,
            r#"{"action":"select","engine_id":"evil"}"#,
            r#"{"action":"close_tab","engine_id":"evil"}"#,
            r#"{"action":"close_tab","engine_id":"bing","url":"https://evil.test"}"#,
            r#"{"action":"drag_window","x":1,"y":500}"#,
            r#"{"action":"drag_window","x":-1,"y":20}"#,
            r#"{"action":"drag_window","x":1,"y":20,"url":"https://evil.test"}"#,
        ] {
            assert_eq!(parse(body), None);
        }
        #[cfg(not(windows))]
        assert_eq!(parse(r#"{"action":"minimize"}"#), None);
    }
}
