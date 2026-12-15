//! 剪贴板文本的显示层智能预览。
//!
//! JSON、JWT、颜色和 URL 不改变历史条目的 `ContentKind`，只在面板显示时识别，
//! 这样不会影响已有筛选、搜索和粘贴行为。

use std::{
    collections::{hash_map::DefaultHasher, HashMap, VecDeque},
    hash::{Hash, Hasher},
    sync::Arc,
};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};

use devtools_clipboard::{ClipItem, ContentKind, Store};

/// 智能识别前允许解析的最大字符数。
const MAX_CHARS: usize = 20_000;
/// 卡片摘要的最大字符数；完整内容只在预览区显示。
const CARD_SUMMARY_MAX_CHARS: usize = 400;
/// 解析缓存的最大条目数。
const MAX_ENTRIES: usize = 300;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum SmartKind {
    Json {
        formatted: String,
    },
    Jwt {
        header: String,
        payload: String,
    },
    Color {
        rgba: [u8; 4],
        hex: String,
        original: String,
    },
    Url {
        display: String,
        original: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct SmartPreview {
    pub(super) kind: SmartKind,
    summary: String,
}

impl SmartPreview {
    /// 卡片上显示的一行摘要。
    pub(super) fn card_text(&self) -> &str {
        &self.summary
    }

    pub(super) fn color(&self) -> Option<[u8; 4]> {
        match &self.kind {
            SmartKind::Color { rgba, .. } => Some(*rgba),
            _ => None,
        }
    }
}

/// 条目的轻量指纹：SQLite 在删除后可能复用 id，必须确认还是同一条内容。
#[derive(Clone, Copy, PartialEq, Eq)]
struct Fingerprint {
    kind: i64,
    created_at_ms: i64,
    byte_size: i64,
    title_hash: u64,
}

impl Fingerprint {
    fn of(item: &ClipItem) -> Self {
        let mut hasher = DefaultHasher::new();
        item.title.hash(&mut hasher);
        Self {
            kind: item.kind.as_i64(),
            created_at_ms: item.created_at_ms,
            byte_size: item.byte_size,
            title_hash: hasher.finish(),
        }
    }
}

struct CacheEntry {
    fingerprint: Fingerprint,
    preview: Option<Arc<SmartPreview>>,
}

/// 按条目 id 缓存智能识别结果；`None` 也缓存，避免每帧重复解析失败内容。
///
/// 命中时校验指纹，避免清空历史或清理后 id 被新条目复用却显示旧预览；
/// 超过上限按最近最少使用淘汰，不再整表清空。
#[derive(Default)]
pub(crate) struct SmartPreviewCache {
    map: HashMap<i64, CacheEntry>,
    /// 从最久未用到最近使用。
    order: VecDeque<i64>,
}

impl SmartPreviewCache {
    pub(crate) fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
    }

    pub(crate) fn forget(&mut self, id: i64) {
        self.map.remove(&id);
        self.order.retain(|&item| item != id);
    }

    fn touch(&mut self, id: i64) {
        self.order.retain(|&item| item != id);
        self.order.push_back(id);
    }

    pub(super) fn get(&mut self, store: &Store, item: &ClipItem) -> Option<Arc<SmartPreview>> {
        if !matches!(
            item.kind,
            ContentKind::Text | ContentKind::Link | ContentKind::Other
        ) {
            return None;
        }
        let fingerprint = Fingerprint::of(item);
        if let Some(entry) = self.map.get(&item.id) {
            if entry.fingerprint == fingerprint {
                let preview = entry.preview.clone();
                self.touch(item.id);
                return preview;
            }
            self.forget(item.id);
        }
        if self.map.len() >= MAX_ENTRIES {
            if let Some(oldest) = self.order.pop_front() {
                self.map.remove(&oldest);
            }
        }
        // 读库失败可能只是瞬时的，不缓存，下一帧再试。
        let preview = match store.text(item.id) {
            Ok(Some(text)) => classify(&text).map(Arc::new),
            Ok(None) => None,
            Err(_) => return None,
        };
        self.map.insert(
            item.id,
            CacheEntry {
                fingerprint,
                preview: preview.clone(),
            },
        );
        self.touch(item.id);
        preview
    }
}

fn truncated_summary(text: &str) -> String {
    if text.chars().count() <= CARD_SUMMARY_MAX_CHARS {
        return text.to_owned();
    }
    let mut summary: String = text.chars().take(CARD_SUMMARY_MAX_CHARS - 1).collect();
    summary.push('…');
    summary
}

/// 识别文本的显示类型。所有失败都返回 `None`，调用方继续按普通文本处理。
pub(super) fn classify(text: &str) -> Option<SmartPreview> {
    let text = text.trim();
    if text.is_empty()
        || text.len() > MAX_CHARS * 4
        || text.chars().take(MAX_CHARS + 1).count() > MAX_CHARS
    {
        return None;
    }
    if let Some((rgba, hex)) = parse_color(text) {
        return Some(SmartPreview {
            summary: hex.clone(),
            kind: SmartKind::Color {
                rgba,
                hex,
                original: text.to_owned(),
            },
        });
    }
    if let Some((header, payload)) = parse_jwt(text) {
        return Some(SmartPreview {
            kind: SmartKind::Jwt { header, payload },
            summary: "JWT · 仅解码显示".into(),
        });
    }
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(text) {
        if value.is_object() || value.is_array() {
            return Some(SmartPreview {
                summary: format!(
                    "JSON · {}",
                    serde_json::to_string(&value)
                        .ok()?
                        .chars()
                        .take(400)
                        .collect::<String>()
                ),
                kind: SmartKind::Json {
                    formatted: serde_json::to_string_pretty(&value).ok()?,
                },
            });
        }
    }
    if !text.chars().any(char::is_whitespace) {
        if let Ok(url) = url::Url::parse(text) {
            if matches!(url.scheme(), "http" | "https") {
                if let Some(host) = url.host_str() {
                    return Some(SmartPreview {
                        kind: SmartKind::Url {
                            display: host.into(),
                            original: text.into(),
                        },
                        // 卡片保留完整地址，路径、参数和片段由卡片的两行布局截断。
                        // 预览区使用 `original`；卡片摘要截断后避免每帧排版超长字符串。
                        summary: truncated_summary(text),
                    });
                }
            }
        }
    }
    None
}

fn parse_jwt(text: &str) -> Option<(String, String)> {
    let mut parts = text.split('.');
    let header = parts.next()?;
    let payload = parts.next()?;
    let signature = parts.next()?;
    if parts.next().is_some() || signature.is_empty() {
        return None;
    }
    // 仅检查签名段的 base64url 编码，不验证签名、不访问网络。
    URL_SAFE_NO_PAD.decode(signature).ok()?;
    Some((decode_json_object(header)?, decode_json_object(payload)?))
}

fn decode_json_object(encoded: &str) -> Option<String> {
    if encoded.is_empty() || encoded.len() > 8_192 {
        return None;
    }
    let decoded = URL_SAFE_NO_PAD.decode(encoded).ok()?;
    let value = serde_json::from_slice::<serde_json::Value>(&decoded).ok()?;
    if !value.is_object() {
        return None;
    }
    serde_json::to_string_pretty(&value).ok()
}

fn parse_color(text: &str) -> Option<([u8; 4], String)> {
    if let Some(hex) = text.strip_prefix('#') {
        if !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        let expanded = match hex.len() {
            3 => hex.chars().flat_map(|ch| [ch, ch]).collect::<String>() + "ff",
            4 => hex.chars().flat_map(|ch| [ch, ch]).collect::<String>(),
            6 => format!("{hex}ff"),
            8 => hex.to_string(),
            _ => return None,
        };
        let mut rgba = [0; 4];
        for (index, channel) in rgba.iter_mut().enumerate() {
            *channel = u8::from_str_radix(&expanded[index * 2..index * 2 + 2], 16).ok()?;
        }
        return Some((
            rgba,
            format!(
                "#{:02X}{:02X}{:02X}{:02X}",
                rgba[0], rgba[1], rgba[2], rgba[3]
            ),
        ));
    }
    let (name, body) = if let Some(body) = text.strip_prefix("rgb(") {
        ("rgb", body.strip_suffix(')')?)
    } else if let Some(body) = text.strip_prefix("rgba(") {
        ("rgba", body.strip_suffix(')')?)
    } else {
        return None;
    };
    let values: Vec<&str> = body.split(',').map(str::trim).collect();
    if (name == "rgb" && values.len() != 3) || (name == "rgba" && values.len() != 4) {
        return None;
    }
    let mut rgba = [0; 4];
    for (index, value) in values.iter().take(3).enumerate() {
        rgba[index] = value.parse::<u8>().ok()?;
    }
    rgba[3] = if name == "rgb" {
        255
    } else {
        let alpha = values[3].parse::<f32>().ok()?;
        if !(0.0..=1.0).contains(&alpha) {
            return None;
        }
        (alpha * 255.0).round() as u8
    };
    Some((
        rgba,
        format!(
            "#{:02X}{:02X}{:02X}{:02X}",
            rgba[0], rgba[1], rgba[2], rgba[3]
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_json_and_rejects_scalars() {
        assert!(matches!(
            classify(r#"{"name":1}"#).unwrap().kind,
            SmartKind::Json { .. }
        ));
        assert!(classify("42").is_none());
        assert!(classify("{broken").is_none());
    }

    #[test]
    fn detects_jwt_without_validating_signature() {
        let token = "eyJhbGciOiJub25lIn0.eyJzdWIiOiIxMjMifQ.c2ln";
        let preview = classify(token).unwrap();
        assert!(matches!(preview.kind, SmartKind::Jwt { .. }));
        assert!(classify("a.b.c.d").is_none());
    }

    #[test]
    fn detects_colors_with_bounds() {
        let preview = classify("#09f").unwrap();
        assert_eq!(preview.color(), Some([0, 153, 255, 255]));
        assert!(classify("rgb(300, 0, 0)").is_none());
        assert_eq!(
            classify("rgba(1, 2, 3, 0.5)").unwrap().color(),
            Some([1, 2, 3, 128])
        );
    }

    #[test]
    fn url_cards_keep_the_complete_original_address() {
        for text in [
            "https://github.com/emilk/egui",
            "https://linux.sb/topics/123?q=rust#reply-4",
            "http://example.com:8080/a%2Fb?name=%E4%B8%AD&sort=DESC#section",
        ] {
            let preview = classify(text).unwrap();
            assert_eq!(preview.card_text(), text);
            let SmartKind::Url { original, .. } = preview.kind else {
                panic!()
            };
            assert_eq!(original, text);
        }
    }
    #[test]
    fn json_arrays_and_summaries_preserve_useful_content() {
        for text in [r#"{"name":1}"#, "[1, {\"name\": true}]"] {
            let preview = classify(text).unwrap();
            assert!(matches!(preview.kind, SmartKind::Json { .. }));
            assert!(preview.card_text().starts_with("JSON · "));
            assert!(preview.card_text().contains("name"));
        }
        for text in ["null", "true", "\"text\"", "[1,]", "{} trailing"] {
            assert!(classify(text).is_none(), "{text}");
        }
        assert!(classify(&format!("[\"{}\"]", "a".repeat(MAX_CHARS))).is_none());
    }

    #[test]
    fn jwt_requires_three_canonical_base64url_segments_and_object_claims() {
        let encode = |s: &str| URL_SAFE_NO_PAD.encode(s);
        let header = encode(r#"{"alg":"HS256"}"#);
        let payload = encode(r#"{"sub":"123"}"#);
        let token = format!("{header}.{payload}.c2ln");
        let SmartKind::Jwt {
            header: decoded,
            payload: claims,
        } = classify(&token).unwrap().kind
        else {
            panic!()
        };
        assert!(decoded.contains("HS256"));
        assert!(claims.contains("123"));
        for invalid in [
            format!("{header}.{payload}"),
            format!("{token}.extra"),
            format!("{header}.{payload}."),
            format!("{header}.{payload}.!"),
            format!("{header}.{payload}.a"),
            format!("{header}.{payload}.Zh"),
            format!("{header}=.{payload}.c2ln"),
            format!("{}.{payload}.c2ln", encode("[]")),
            format!("{header}.{}.c2ln", encode("null")),
            format!("{header}.{}.c2ln", encode("not json")),
            format!("{header}.{}.c2ln", URL_SAFE_NO_PAD.encode([255])),
        ] {
            assert!(classify(&invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn colors_are_strict_and_unicode_is_safe() {
        for (input, rgba) in [
            ("#abcd", [170, 187, 204, 221]),
            ("#123456", [18, 52, 86, 255]),
            ("#12345678", [18, 52, 86, 120]),
            ("rgb(0, 255, 10)", [0, 255, 10, 255]),
            ("rgba(1,2,3,1)", [1, 2, 3, 255]),
            ("rgba(1,2,3,0)", [1, 2, 3, 0]),
        ] {
            assert_eq!(classify(input).unwrap().color(), Some(rgba), "{input}");
        }
        for input in [
            "#a中ab",
            "#中",
            "#😀",
            "#12",
            "#12345",
            "#ggg",
            "text #fff",
            "#fff trailing",
            "rgb(1,2)",
            "rgb(1,2,3,4)",
            "rgb(-1,0,0)",
            "rgba(1,2,3,2)",
            "rgba(1,2,3,-0.1)",
            "rgba(1,2,3,NaN)",
            "rgba(1,2,3,inf)",
            "rgba(1,2,3,1.1)",
        ] {
            assert!(classify(input).is_none(), "{input}");
        }
    }

    #[test]
    fn urls_require_a_host_and_keep_the_original() {
        for text in [
            "https:///",
            "https://?q=1",
            "http://",
            "https://example.com with text",
        ] {
            assert!(classify(text).is_none(), "{text}");
        }
        let text = "https://example.com/path?q=1#section";
        let SmartKind::Url { original, .. } = classify(text).unwrap().kind else {
            panic!()
        };
        assert_eq!(original, text);
    }

    #[test]
    fn long_url_cards_truncate_summary_but_keep_preview_original() {
        let text = format!(
            "https://example.com/{}",
            "a".repeat(CARD_SUMMARY_MAX_CHARS * 2)
        );
        let preview = classify(&text).unwrap();
        assert_eq!(preview.card_text().chars().count(), CARD_SUMMARY_MAX_CHARS);
        assert!(preview.card_text().ends_with('…'));
        let SmartKind::Url { original, .. } = preview.kind else {
            panic!()
        };
        assert_eq!(original, text);
    }

    #[test]
    fn cache_shares_results_caches_misses_and_preserves_rich_text() {
        use devtools_clipboard::{uti, Capture, ItemQuery, Representation, Snapshot, SourceApp};
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        for snapshot in [
            Snapshot::from_text("{\"key\":1}"),
            Snapshot::from_text("plain"),
            Snapshot {
                items: vec![vec![
                    Representation::new(uti::PLAIN_TEXT, b"{\"key\":2}"),
                    Representation::new(uti::HTML, b"<pre style='color:red'>{\"key\":2}</pre>"),
                ]],
            },
        ] {
            let analysis = uti::analyze(&snapshot);
            store
                .record(
                    &Capture {
                        snapshot,
                        source: SourceApp::default(),
                        captured_at_ms: 1,
                    },
                    &analysis,
                    None,
                )
                .unwrap();
        }
        let items = store.items(&ItemQuery::default()).unwrap();
        let mut cache = SmartPreviewCache::default();
        let rich = items
            .iter()
            .find(|i| i.kind == ContentKind::RichText)
            .unwrap();
        assert!(cache.get(&store, rich).is_none());
        assert!(!cache.map.contains_key(&rich.id));
        let json = items
            .iter()
            .find(|i| i.kind == ContentKind::Text && i.title.contains("key"))
            .unwrap();
        let a = cache.get(&store, json).unwrap();
        let b = cache.get(&store, json).unwrap();
        assert!(Arc::ptr_eq(&a, &b));
        let plain = items.iter().find(|i| i.title == "plain").unwrap();
        assert!(cache.get(&store, plain).is_none());
        assert!(cache.map.contains_key(&plain.id));
        cache.forget(json.id);
        assert!(!cache.map.contains_key(&json.id));

        // id 相同但条目已变（行被清空/清理后复用）：指纹不匹配时重新解析。
        let mut reused = json.clone();
        reused.created_at_ms += 1;
        let changed = cache.get(&store, &reused).unwrap();
        assert!(!Arc::ptr_eq(&a, &changed));
        let again = cache.get(&store, &reused).unwrap();
        assert!(Arc::ptr_eq(&changed, &again));

        // 超过上限只淘汰最久未使用的条目，不清空整张缓存。
        cache.clear();
        for id in 1..=MAX_ENTRIES as i64 {
            cache.map.insert(
                -id,
                CacheEntry {
                    fingerprint: Fingerprint::of(json),
                    preview: None,
                },
            );
            cache.order.push_back(-id);
        }
        let _ = cache.get(&store, &reused);
        assert_eq!(cache.map.len(), MAX_ENTRIES);
        assert!(!cache.map.contains_key(&-1));
        assert!(cache.map.contains_key(&reused.id));
        cache.forget(reused.id);
        assert!(!cache.map.contains_key(&reused.id));
        cache.clear();
        assert!(cache.map.is_empty());
        assert!(cache.order.is_empty());
    }
}
