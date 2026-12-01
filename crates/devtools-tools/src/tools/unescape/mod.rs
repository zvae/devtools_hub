//! 文本反转义工具：支持 HTML 实体、反斜杠及混合文本，复用编码工具界面。

mod model;

use crate::support::codec::{CodecTool, Spec, VariantHelp};
use crate::support::style;
use devtools_module_api::{ModuleDescriptor, Selection};
use egui::{Align2, Color32, FontId, Rect, Ui};

static SPEC: Spec = Spec {
    title: "文本反转义",
    subtitle: "还原 HTML 实体与反斜杠转义，支持普通文本和不完整的 JSON 片段；保留外层引号",
    modes: ["文本 → 转义", "转义 → 文本"],
    variant_label: "转义规则",
    variants: &["HTML 实体", "反斜杠", "混合"],
    variant_help: &[
        VariantHelp {
            description: "还原常用 HTML 命名实体，以及十进制、十六进制数字实体；未知实体原样保留，每次还原一层。",
            example: "{&quot;account&quot;: &#x20; → {\"account\":  ",
        },
        VariantHelp {
            description: "还原引号前的多层反斜杠，以及换行、制表符、Unicode 等 JSON 转义。未知转义原样保留。",
            example: r#"{\\"account\\": → {"account":"#,
        },
        VariantHelp {
            description: "先还原一层 HTML 实体，再还原反斜杠转义。编码时顺序相反；可同时处理两种转义混用的片段。",
            example: r#"{\&quot;account\&quot;: → {"account":"#,
        },
    ],
    encode_hint: "输入要转义的文本",
    decode_hint: r#"粘贴 {&quot;account&quot;: 或 {\\"account\\": 等文本"#,
    encode: model::encode,
    decode: model::decode,
    detect: model::detect,
};

fn paint_icon(ui: &Ui, rect: Rect, _palette: &style::Palette) {
    ui.painter().rect_filled(
        rect,
        style::SMALL_RADIUS,
        Color32::from_rgb(0x0d, 0x94, 0x88),
    );
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        "&\"",
        FontId::monospace(rect.height() * 0.42),
        Color32::WHITE,
    );
}

pub(super) fn descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        id: "devtools.unescape",
        name: "文本反转义",
        description: "还原 HTML 实体、反斜杠及混合转义文本",
        order: 70,
        size: [680.0, 560.0],
        toast_offset: -48.0,
        matches: |input| matches!(input, Selection::Text(text) if model::detect(text).is_some()),
        paint_icon,
        create: |_| Box::new(CodecTool::new_decoder(&SPEC, 2)),
        validate_config: |config| config.is_object(),
        default_hotkey: "",
    }
}

#[cfg(test)]
mod tests;
