//! 用户示例、混合片段、Unicode 与无损保留边界的回归测试。

use super::*;

#[test]
fn restores_html_json_and_numeric_spaces() {
    assert_eq!(
        decode("{&quot;account&quot;: &quot;oauth2Account&quot;, &quot;name&quot;: &quot;oauth2Name&quot;, &quot;email&quot;: &quot;email&quot;}", 2).unwrap(),
        r#"{"account": "oauth2Account", "name": "oauth2Name", "email": "email"}"#,
    );
    assert_eq!(
        decode("&#x20;例如：{&#34;account&#x22;:", 2).unwrap(),
        " 例如：{\"account\":"
    );
    assert_eq!(decode("&#20013;&#x6587;&#X1F600;", 0).unwrap(), "中文😀");
    assert_eq!(
        decode("&lt;&gt;&amp;&apos;&nbsp;&copy;", 0).unwrap(),
        "<>&'\u{a0}©"
    );
}

#[test]
fn restores_partial_json_with_multiple_quote_escape_layers() {
    for text in [
        r#"{\"account\":"#,
        r#"{\\"account\\":"#,
        r#"{\\\"account\\\":"#,
    ] {
        assert_eq!(decode(text, 2).unwrap(), r#"{"account":"#);
    }
    assert_eq!(
        decode(r#"&#x20;例如：{\\"account\\":"#, 2).unwrap(),
        " 例如：{\"account\":"
    );
    assert_eq!(
        decode(r#"{\&quot;account\&quot;:"#, 2).unwrap(),
        r#"{"account":"#
    );
}

#[test]
fn decodes_json_escapes_and_surrogate_pairs() {
    assert_eq!(decode(r"\u4e2d\u6587\uD83D\uDE00", 1).unwrap(), "中文😀");
    assert_eq!(
        decode(r"a\nb\rc\td\b\f\/", 1).unwrap(),
        "a\nb\rc\td\u{8}\u{c}/"
    );
    assert_eq!(decode(r"C:\\new\\test", 1).unwrap(), r"C:\new\test");
    assert_eq!(decode(r"\\n", 1).unwrap(), r"\n");
    for text in [
        r"\u",
        r"\u123",
        r"\uZZZZ",
        r"\uD800",
        r"\uDC00",
        r"\uD800\u0041",
    ] {
        assert!(decode(text, 1).is_err(), "{text}");
    }
}

#[test]
fn preserves_unknown_escapes_and_only_decodes_html_once() {
    for text in [
        "",
        "普通文本",
        r#"{"account":"name"}"#,
        "&unknown;",
        "&quot",
        "&#xZZ;",
        "&#xD800;",
        "&#1114112;",
        "&",
        r"\q",
        "tail\\",
    ] {
        assert_eq!(decode(text, 2).unwrap(), text, "{text}");
    }
    assert_eq!(decode("&amp;quot;", 0).unwrap(), "&quot;");
    assert_eq!(decode(r#""\"account\"""#, 1).unwrap(), r#"""account"""#);
    assert_eq!(decode(r#"&quot;\n&quot;"#, 0).unwrap(), r#""\n""#);
    assert_eq!(decode(r#"&quot;\n&quot;"#, 1).unwrap(), "&quot;\n&quot;");
}

#[test]
fn encodes_and_round_trips_each_rule() {
    let text = "{\"中文\": \"<>&'😀\"}\n\tC:\\temp";
    for variant in 0..3 {
        assert_eq!(
            decode(&encode(text, variant).unwrap(), variant).unwrap(),
            text
        );
    }
    assert_eq!(
        encode(r#"{"account":"#, 0).unwrap(),
        "{&quot;account&quot;:"
    );
    assert_eq!(encode(r#"{"account":"#, 1).unwrap(), r#"{\"account\":"#);
}

#[test]
fn detects_rules_without_matching_plain_text() {
    assert_eq!(detect("{&quot;account&quot;:"), Some(0));
    assert_eq!(detect(r#"{\\"account\\":"#), Some(1));
    assert_eq!(detect(r#"&#x20;{\\"account\\":"#), Some(2));
    for text in [
        "hello",
        "1700000000",
        "{}",
        "&unknown;",
        "&quot",
        r"\q",
        r"\uD800",
    ] {
        assert_eq!(detect(text), None, "{text}");
    }
}
