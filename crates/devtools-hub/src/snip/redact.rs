//! 截图敏感信息自动检测：在 OCR 识别出的文字行里定位凭据、令牌、邮箱、手机号、IPv4 与 PEM 私钥块，
//! 输出对应的像素矩形，供马赛克打码复用。

use std::sync::OnceLock;

use egui::{vec2, Rect};
use regex::Regex;

use super::ocr::Line;

/// 矩形在字符框基础上向外扩的像素数：兼容 Windows 按字宽估算的字符框，避免漏出首尾像素。
const PAD_X: f32 = 4.0;
const PAD_Y: f32 = 2.0;

struct Rule {
    regex: Regex,
    /// 需要打码的捕获组编号（0 表示整个匹配，1 表示只打码敏感值本身）。
    group: usize,
}

fn rules() -> &'static [Rule] {
    static RULES: OnceLock<Vec<Rule>> = OnceLock::new();
    RULES.get_or_init(|| {
        let defs: &[(usize, &str)] = &[
            // 邮箱
            (0, r"[A-Za-z0-9._%+\-]+@[A-Za-z0-9.\-]+\.[A-Za-z]{2,}"),
            // JWT
            (
                0,
                r"eyJ[A-Za-z0-9_\-]{6,}\.[A-Za-z0-9_\-]{6,}\.[A-Za-z0-9_\-]{6,}",
            ),
            // 常见云与开发者 API 密钥
            (0, r"\bsk-[A-Za-z0-9_\-]{12,}"),
            (0, r"\bgh[pousr]_[A-Za-z0-9]{16,}"),
            (0, r"\bAKIA[0-9A-Z]{16}\b"),
            (0, r"\bAIza[0-9A-Za-z_\-]{20,}"),
            (0, r"\bxox[baprs]-[A-Za-z0-9\-]{10,}"),
            // Authorization: Bearer <token>
            (1, r"(?i)\bBearer\s+([A-Za-z0-9\-._~+/]+=*)"),
            // key=value / key: value 形式的口令与令牌（只遮住值）
            (
                1,
                r#"(?i)\b(?:password|passwd|pwd|secret|api[_\-]?key|access[_\-]?token|auth[_\-]?token|private[_\-]?key|client[_\-]?secret)\s*[:=]\s*["']?([^\s"',;]{4,})["']?"#,
            ),
            // 中国大陆手机号（允许空格或短横线分隔）
            (1, r"(?:^|[^\d])(1[3-9]\d[\s\-]?\d{4}[\s\-]?\d{4})(?:[^\d]|$)"),
            // 带国家区号的电话号码
            (
                1,
                r"(?:^|[^\d])(\+\d{1,3}[\s\-]\d{2,4}[\s\-]?\d{3,4}[\s\-]?\d{3,4})(?:[^\d]|$)",
            ),
            // IPv4 地址
            (
                1,
                r"(?:^|[^\d.])((?:25[0-5]|2[0-4]\d|1?\d?\d)(?:\.(?:25[0-5]|2[0-4]\d|1?\d?\d)){3})(?:[^\d.]|$)",
            ),
        ];
        defs.iter()
            .map(|&(group, pattern)| Rule {
                regex: Regex::new(pattern).expect("敏感信息正则编译失败"),
                group,
            })
            .collect()
    })
}

fn pem_begin() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----").unwrap())
}

fn pem_end() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"-----END [A-Z0-9 ]*PRIVATE KEY-----").unwrap())
}

/// 在识别出的文字行里查找敏感区域，返回需要打码的像素矩形（限制在 `bounds` 内）。
pub fn find_sensitive_rects(lines: &[Line], bounds: Rect) -> Vec<Rect> {
    let mut rects = Vec::new();
    let mut in_pem = false;
    for line in lines {
        let text = &line.text;
        if pem_begin().is_match(text) {
            in_pem = true;
            if let Some(rect) = span_rect(line, 0, text.len(), bounds) {
                rects.push(rect);
            }
            if pem_end().is_match(text) {
                in_pem = false;
            }
            continue;
        }
        if in_pem {
            if let Some(rect) = span_rect(line, 0, text.len(), bounds) {
                rects.push(rect);
            }
            if pem_end().is_match(text) {
                in_pem = false;
            }
            continue;
        }

        let mut spans = Vec::new();
        for rule in rules() {
            for caps in rule.regex.captures_iter(text) {
                if let Some(m) = caps.get(rule.group) {
                    spans.push((m.start(), m.end()));
                }
            }
        }
        for (start, end) in merge_spans(spans) {
            if let Some(rect) = span_rect(line, start, end, bounds) {
                rects.push(rect);
            }
        }
    }
    rects
}

/// 合并同一行内重叠或紧邻的字节范围。
fn merge_spans(mut spans: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    if spans.is_empty() {
        return spans;
    }
    spans.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(spans.len());
    for (start, end) in spans {
        if let Some(last) = merged.last_mut() {
            if start <= last.1 {
                last.1 = last.1.max(end);
                continue;
            }
        }
        merged.push((start, end));
    }
    merged
}

/// 把 `line.text` 的字节范围换算成字符框的并集矩形。
fn span_rect(line: &Line, start_byte: usize, end_byte: usize, bounds: Rect) -> Option<Rect> {
    let start_char = line.text[..start_byte].chars().count();
    let end_char = line.text[..end_byte].chars().count();
    if start_char >= end_char {
        return None;
    }
    let raw = if line.chars.len() == line.text.chars().count() {
        let cells = &line.chars[start_char..end_char];
        let mut union = cells[0];
        for cell in &cells[1..] {
            union = union.union(*cell);
        }
        union
    } else {
        line.rect
    };
    let padded = raw.expand2(vec2(PAD_X, PAD_Y)).intersect(bounds);
    padded.is_positive().then_some(padded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snip::ocr::fill_chars;
    use egui::pos2;

    fn make_lines(texts: &[&str]) -> Vec<Line> {
        let mut lines: Vec<Line> = texts
            .iter()
            .enumerate()
            .map(|(i, text)| {
                Line::new(
                    *text,
                    Rect::from_min_size(pos2(10.0, 10.0 + i as f32 * 30.0), vec2(400.0, 20.0)),
                )
            })
            .collect();
        fill_chars(&mut lines);
        lines
    }

    #[test]
    fn detects_emails_phones_ips_and_secrets() {
        let bounds = Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 600.0));
        let lines = make_lines(&[
            "请联系 alice.smith@example.com 或 13812345678",
            "Server IP: 192.168.1.42",
            "OPENAI_API_KEY=sk-1234567890abcdef",
            "password: superSecretValue99",
            "普通文本：版本 1.2.3 发布说明",
        ]);
        let rects = find_sensitive_rects(&lines, bounds);
        // 第 0 行 2 处（邮箱、手机号）+ 第 1 行 1 处（IP）+ 第 2 行 1 处（API Key）+ 第 3 行 1 处（密码）
        assert_eq!(rects.len(), 5, "rects = {rects:?}");
        for rect in &rects {
            assert!(bounds.contains_rect(*rect));
        }
        // 第 4 行不应被误判。
        assert!(rects.iter().all(|r| r.top() < 125.0));
    }

    #[test]
    fn detects_jwt_and_pem_blocks() {
        let bounds = Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 600.0));
        let lines = make_lines(&[
            "Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTYifQ.sig_abcdef1234",
            "-----BEGIN RSA PRIVATE KEY-----",
            "MIIEowIBAAKCAQEA0Z3VS5JJcds3xfn",
            "-----END RSA PRIVATE KEY-----",
            "after key",
        ]);
        let rects = find_sensitive_rects(&lines, bounds);
        assert_eq!(rects.len(), 4, "rects = {rects:?}");
        // 最后一行不在 PEM 块里。
        assert!(rects.iter().all(|r| r.top() < 125.0));
    }
}
