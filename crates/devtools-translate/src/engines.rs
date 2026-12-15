//! 内置引擎和经过设置校验的自定义网址；网页不能扩展宿主能力。

#[derive(Clone, Copy, Debug)]
pub struct Engine<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub home: &'a str,
}

pub const ENGINES: [Engine<'static>; 8] = [
    Engine {
        id: "youdao",
        name: "有道翻译",
        home: "https://fanyi.youdao.com/",
    },
    Engine {
        id: "tencent",
        name: "腾讯翻译君",
        home: "https://fanyi.qq.com/",
    },
    Engine {
        id: "sogou",
        name: "搜狗翻译",
        home: "https://fanyi.sogou.com/",
    },
    Engine {
        id: "deepl",
        name: "DeepL",
        home: "https://www.deepl.com/translator",
    },
    Engine {
        id: "bing",
        name: "微软翻译",
        home: "https://cn.bing.com/translator/",
    },
    Engine {
        id: "caiyun",
        name: "彩云小译",
        home: "https://fanyi.caiyunapp.com/",
    },
    Engine {
        id: "cnki",
        name: "CNKI 学术翻译",
        home: "https://dict.cnki.net/",
    },
    Engine {
        id: "google",
        name: "Google 翻译",
        home: "https://translate.google.com/",
    },
];

pub fn engine(id: &str) -> Option<&'static Engine<'static>> {
    ENGINES.iter().find(|engine| engine.id == id)
}

impl Engine<'_> {
    pub fn url(&self, text: Option<&str>) -> String {
        if !self.is_builtin() || self.home.contains("{text}") {
            let encoded: String =
                url::form_urlencoded::byte_serialize(text.unwrap_or_default().as_bytes()).collect();
            return self.home.replace("{text}", &encoded.replace('+', "%20"));
        }
        let Some(text) = text.filter(|text| !text.trim().is_empty()) else {
            return self.home.into();
        };
        let mut url = url::Url::parse(self.home).expect("内置 URL");
        match self.id {
            "bing" => {
                url.query_pairs_mut()
                    .append_pair("from", "auto")
                    .append_pair("to", "zh-Hans")
                    .append_pair("text", text);
            }
            "google" => {
                url.query_pairs_mut()
                    .append_pair("sl", "auto")
                    .append_pair("tl", "zh-CN")
                    .append_pair("text", text)
                    .append_pair("op", "translate");
            }
            "deepl" => {
                let encoded: String =
                    url::form_urlencoded::byte_serialize(text.as_bytes()).collect();
                url.set_fragment(Some(&format!("auto/zh/{}", encoded.replace('+', "%20"))));
            }
            _ => {}
        }
        url.into()
    }

    pub fn accepts_text_url(&self) -> bool {
        (self.is_builtin() && matches!(self.id, "bing" | "google" | "deepl"))
            || self.home.contains("{text}")
    }
    pub fn is_builtin(&self) -> bool {
        engine(self.id).is_some_and(|original| original.home == self.home)
    }
}

pub(crate) fn is_custom_id(id: &str) -> bool {
    id.strip_prefix("custom-").is_some_and(|suffix| {
        !suffix.is_empty() && suffix.len() <= 40 && suffix.bytes().all(|c| c.is_ascii_hexdigit())
    })
}

pub(crate) fn valid_engine_id(id: &str) -> bool {
    engine(id).is_some() || is_custom_id(id)
}

pub(crate) fn validate_custom(name: &str, template: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        !name.trim().is_empty()
            && name.chars().count() <= 40
            && !name.chars().any(char::is_control),
        "名称请填写 1–40 个字符"
    );
    anyhow::ensure!(template.len() <= 4096, "网址过长");
    anyhow::ensure!(
        !template.chars().any(char::is_control),
        "网址中不能包含换行或控制字符"
    );
    let url = url::Url::parse(&template.replace("{text}", "DEVTOOLS_TEXT"))
        .map_err(|_| anyhow::anyhow!("请输入完整的 http:// 或 https:// 网址"))?;
    anyhow::ensure!(
        matches!(url.scheme(), "http" | "https") && url.host_str().is_some(),
        "只支持 http:// 或 https:// 网址"
    );
    anyhow::ensure!(
        url.username().is_empty() && url.password().is_none(),
        "网址中不能包含账号或密码"
    );
    anyhow::ensure!(
        !url.host_str()
            .unwrap()
            .to_ascii_uppercase()
            .contains("DEVTOOLS_TEXT"),
        "{{text}} 只能放在网址路径、查询参数或片段中"
    );
    // 未知模板变量通常是拼写错误，不把它们静默当成站点地址。
    let remaining = template.replace("{text}", "");
    anyhow::ensure!(
        !remaining.contains(['{', '}']),
        "网址模板仅支持 {{text}} 占位符"
    );
    Ok(())
}

/// 外部浏览器只接收普通网页链接，不执行站点提供的本地协议。
pub fn is_web_url(value: &str) -> bool {
    url::Url::parse(value)
        .is_ok_and(|url| matches!(url.scheme(), "https" | "http") && url.host_str().is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn edited_default_websites_use_templates_instead_of_original_site_parameters() {
        for id in ["bing", "google", "deepl", "youdao"] {
            let changed = Engine {
                id,
                name: "edited",
                home: "https://example.org/?q={text}",
            };
            assert!(!changed.is_builtin());
            let url = url::Url::parse(&changed.url(Some("hello & 世界"))).unwrap();
            assert_eq!(
                url.query_pairs().collect::<Vec<_>>(),
                [("q".into(), "hello & 世界".into())]
            );
            let plain = Engine {
                home: "https://example.org/",
                ..changed
            };
            assert!(!plain.accepts_text_url());
            assert_eq!(plain.url(Some("hello")), "https://example.org/");
        }
    }
    #[test]
    fn custom_templates_encode_text_and_cannot_change_origin() {
        let engine = Engine {
            id: "custom-ab",
            name: "test",
            home: "https://example.org/{text}?q={text}#{text}",
        };
        validate_custom(engine.name, engine.home).unwrap();
        let text = "中文 / & # ? + \"\n";
        let url = url::Url::parse(&engine.url(Some(text))).unwrap();
        assert_eq!(url.host_str(), Some("example.org"));
        assert_eq!(url.query_pairs().next().unwrap().1, text);
        assert!(!engine.url(None).contains("{text}"));
        for template in [
            "javascript:alert(1)",
            "file:///tmp/a",
            "data:text/html,test",
            "https://{text}.example.org/",
            "https://user:pass@example.org",
            "https://example.org/{query}",
        ] {
            assert!(validate_custom("name", template).is_err(), "{template}");
        }
    }
    #[test]
    fn selected_text_is_encoded_without_changing_url_structure() {
        let text = "中文 & # / + ?\n<script>";
        for id in ["bing", "google"] {
            let url = url::Url::parse(&engine(id).unwrap().url(Some(text))).unwrap();
            assert_eq!(
                url.query_pairs().find(|(key, _)| key == "text").unwrap().1,
                text
            );
            assert!(url.fragment().is_none());
        }
        let url = engine("deepl").unwrap().url(Some(text));
        assert!(url.contains("%2F"));
        assert!(!url.contains("<script>"));
        assert_eq!(engine("youdao").unwrap().url(Some(text)), ENGINES[0].home);
    }
    #[test]
    fn external_links_cannot_run_commands() {
        for url in [
            "javascript:alert(1)",
            "file:///etc/passwd",
            "ms-settings:test",
            "https:",
        ] {
            assert!(!is_web_url(url));
        }
        assert!(is_web_url("https://example.org/help"));
    }
}
