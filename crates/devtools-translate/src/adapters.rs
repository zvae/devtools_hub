//! 仅内置站点使用固定脚本；不接收来自网页或自定义配置的 JS / CSS。
use crate::engines::Engine;

pub(crate) fn selectors(id: &str) -> Option<&'static [&'static str]> {
    match id {
        "youdao" => Some(&[
            "#js_fanyi_input",
            ".prompt-question-normal[contenteditable='true']",
            ".textarea-inner-container[contenteditable='true']",
        ]),
        "tencent" => Some(&[
            ".content-input.input-left textarea",
            ".textpanel-source textarea",
        ]),
        "sogou" => Some(&["textarea#trans-input"]),
        _ => None,
    }
}

pub(crate) fn fill_script(engine: Engine<'_>, text: &str, verify: bool) -> Option<String> {
    if !engine.is_builtin() {
        return None;
    }
    let selectors = selectors(engine.id)?;
    let origin = url::Url::parse(engine.home)
        .ok()?
        .origin()
        .ascii_serialization();
    let config =
        serde_json::json!({"origin":origin,"selectors":selectors,"text":text,"verify":verify});
    Some(format!(
        "(() => {{ const config = {config}; {} }})()",
        include_str!("fill.js")
    ))
}

pub(crate) fn style_script(engine: Engine<'_>, enabled: bool) -> Option<String> {
    if !engine.is_builtin() {
        return None;
    }
    // 只精简导航 / 页脚，保留翻译、语言选择、登录、文件上传和站点设置。
    let css = match engine.id {
        "youdao" => {
            ".sidebar-container{display:none!important}.web-frame-content{margin-left:0!important}"
        }
        "tencent" => ".nav-container{display:none!important}",
        "sogou" => ".topnav,.st-footer{display:none!important}",
        _ => return None,
    };
    let origin = url::Url::parse(engine.home)
        .ok()?
        .origin()
        .ascii_serialization();
    let config = serde_json::json!({"origin":origin,"enabled":enabled,"css":css});
    Some(format!(
        r#"(() => {{
        const c = {config};
        if (location.origin !== c.origin || /login|oauth|account|auth/i.test(location.pathname)) return;
        let style = document.getElementById('devtools-translate-compact');
        if (!c.enabled) {{ if (style) style.remove(); return; }}
        if (!style) {{ style = document.createElement('style'); style.id = 'devtools-translate-compact'; (document.head || document.documentElement).appendChild(style); }}
        style.textContent = c.css;
    }})()"#
    ))
}
