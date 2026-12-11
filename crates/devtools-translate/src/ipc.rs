use serde::Deserialize;

/// 仅本地顶栏使用；远程网页从不注册 IPC。
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ToolbarMessage {
    Ready,
    Select { engine_id: String },
    Refresh,
    OpenBrowser,
    Settings,
    TogglePin,
    Minimize,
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
    let select = object.get("action")?.as_str()? == "select";
    if object.len() != if select { 2 } else { 1 }
        || object
            .keys()
            .any(|key| key != "action" && (!select || key != "engine_id"))
    {
        return None;
    }
    let message: ToolbarMessage = serde_json::from_str(body).ok()?;
    if let ToolbarMessage::Select { engine_id } = &message {
        crate::engines::engine(engine_id)?;
    }
    Some(message)
}

pub(crate) const HTML: &str = include_str!("toolbar.html");

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ipc_rejects_unknown_commands_and_extra_capabilities() {
        assert_eq!(
            parse(r#"{"action":"refresh"}"#),
            Some(ToolbarMessage::Refresh)
        );
        for body in [
            r#"{"action":"eval","script":"evil()"}"#,
            r#"{"action":"open_browser","url":"file:///etc/passwd"}"#,
            r#"{"action":"select","engine_id":"evil"}"#,
        ] {
            assert_eq!(parse(body), None);
        }
    }
}
