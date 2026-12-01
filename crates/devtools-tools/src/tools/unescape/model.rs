//! 片段级反转义，不要求完整 JSON，不移除外层引号。
//! HTML 每次只还原一层；引号前连续的反斜杠全部移除，兼容日志中多层转义的 JSON 片段。
//! 其他反斜杠转义只还原一层，避免把已还原的路径或字面量再次解释。

use std::{iter::Peekable, str::Chars};

pub fn encode(text: &str, variant: usize) -> Result<String, String> {
    match variant {
        1 => Ok(escape_slashes(text)),
        2 => Ok(escape_html(&escape_slashes(text))),
        _ => Ok(escape_html(text)),
    }
}

pub fn decode(text: &str, variant: usize) -> Result<String, String> {
    match variant {
        1 => unescape_slashes(text),
        2 => unescape_slashes(&unescape_html(text)),
        _ => Ok(unescape_html(text)),
    }
}

fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

/// 限制实体扫描长度，长文本中大量未闭合的 & 也只需线性扫描。
fn unescape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        rest = &rest[start + 1..];
        let end = rest.as_bytes().iter().take(32).position(|b| *b == b';');
        if let Some(end) = end {
            if let Some(ch) = entity(&rest[..end]) {
                out.push(ch);
                rest = &rest[end + 1..];
                continue;
            }
        }
        out.push('&');
    }
    out.push_str(rest);
    out
}

fn entity(name: &str) -> Option<char> {
    Some(match name {
        "quot" => '"',
        "apos" => '\'',
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "nbsp" => '\u{a0}',
        "copy" => '©',
        "reg" => '®',
        "trade" => '™',
        "hellip" => '…',
        "ndash" => '–',
        "mdash" => '—',
        "lsquo" => '‘',
        "rsquo" => '’',
        "ldquo" => '“',
        "rdquo" => '”',
        _ => {
            let number = name.strip_prefix('#')?;
            let (digits, radix) = number
                .strip_prefix('x')
                .or_else(|| number.strip_prefix('X'))
                .map_or((number, 10), |digits| (digits, 16));
            if digits.is_empty() || !digits.chars().all(|ch| ch.is_digit(radix)) {
                return None;
            }
            char::from_u32(u32::from_str_radix(digits, radix).ok()?)?
        }
    })
}

/// 借助现有 JSON 序列化器处理编码；只去掉序列化器添加的外层引号。
fn escape_slashes(text: &str) -> String {
    let encoded = serde_json::to_string(text).expect("字符串序列化不会失败");
    encoded[1..encoded.len() - 1].to_owned()
}

fn unescape_slashes(text: &str) -> Result<String, String> {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        let mut count = 1;
        while chars.next_if_eq(&'\\').is_some() {
            count += 1;
        }
        if matches!(chars.peek(), Some('"' | '\'')) {
            out.push(chars.next().unwrap());
            continue;
        }
        out.extend(std::iter::repeat_n('\\', count / 2));
        if count % 2 == 0 {
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('b') => out.push('\u{8}'),
            Some('f') => out.push('\u{c}'),
            Some('/') => out.push('/'),
            Some('u') => out.push(unicode(&mut chars)?),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    Ok(out)
}

/// JSON 的非 BMP 字符由一对 UTF-16 代理项表示，必须合并而非逐项转成字符。
fn unicode(chars: &mut Peekable<Chars<'_>>) -> Result<char, String> {
    fn unit(chars: &mut Peekable<Chars<'_>>) -> Result<u32, String> {
        let mut value = 0;
        for _ in 0..4 {
            let digit = chars.next().and_then(|ch| ch.to_digit(16));
            value = value * 16 + digit.ok_or("\\u 后应为四位十六进制数")?;
        }
        Ok(value)
    }
    let first = unit(chars)?;
    let value = if (0xd800..=0xdbff).contains(&first) {
        if chars.next() != Some('\\') || chars.next() != Some('u') {
            return Err("Unicode 高代理项后缺少 \\u 低代理项".into());
        }
        let second = unit(chars)?;
        if !(0xdc00..=0xdfff).contains(&second) {
            return Err("Unicode 低代理项应在 DC00–DFFF 之间".into());
        }
        0x10000 + ((first - 0xd800) << 10) + second - 0xdc00
    } else {
        first
    };
    char::from_u32(value).ok_or_else(|| "无效的 Unicode 代理项".into())
}

/// 只匹配确实能还原的文本，普通文本与未知实体不出现在中键推荐中。
pub fn detect(text: &str) -> Option<usize> {
    let html = unescape_html(text);
    let has_html = html != text;
    let slashes = unescape_slashes(&html).ok()?;
    match (has_html, slashes != html) {
        (true, true) => Some(2),
        (true, false) => Some(0),
        (false, true) => Some(1),
        (false, false) => None,
    }
}

#[cfg(test)]
#[path = "model_tests.rs"]
mod tests;
