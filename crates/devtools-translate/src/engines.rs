//! 固定引擎目录；来自网页的字符串不能扩展宿主能力。

#[derive(Clone, Copy, Debug)]
pub struct Engine {
    pub id: &'static str,
    pub name: &'static str,
    pub home: &'static str,
}

pub const ENGINES: [Engine; 8] = [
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

pub fn engine(id: &str) -> Option<&'static Engine> {
    ENGINES.iter().find(|engine| engine.id == id)
}

impl Engine {
    pub fn url(&self, text: Option<&str>) -> String {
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
        matches!(self.id, "bing" | "google" | "deepl")
    }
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
