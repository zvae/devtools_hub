use crate::engines::{self, Engine};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Website {
    pub id: String,
    pub name: String,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TranslateSettings {
    pub enabled_engines: Vec<String>,
    pub active_engine: String,
    pub window_size: [f64; 2],
    /// 平台桌面坐标；macOS 为 AppKit 点，Windows 为物理像素。
    pub window_position: Option<[f64; 2]>,
    pub pinned: bool,
    pub idle_seconds: u64,
    pub websites: Vec<Website>,
    pub auto_fill: bool,
    pub compact_mode: bool,
}

impl Default for TranslateSettings {
    fn default() -> Self {
        Self {
            enabled_engines: vec!["youdao".into(), "tencent".into(), "sogou".into()],
            active_engine: "youdao".into(),
            window_size: [960.0, 680.0],
            window_position: None,
            pinned: false,
            idle_seconds: 180,
            websites: engines::ENGINES
                .iter()
                .map(|engine| Website {
                    id: engine.id.into(),
                    name: engine.name.into(),
                    url: engine.home.into(),
                })
                .collect(),
            auto_fill: true,
            compact_mode: false,
        }
    }
}

impl TranslateSettings {
    pub fn normalize(&mut self) {
        let mut ids = std::collections::HashSet::new();
        self.websites.retain_mut(|website| {
            website.name = website.name.trim().into();
            website.url = website.url.trim().into();
            engines::valid_engine_id(&website.id)
                && engines::validate_custom(&website.name, &website.url).is_ok()
                && ids.insert(website.id.clone())
        });
        self.websites.truncate(24);
        let mut seen = std::collections::HashSet::new();
        self.enabled_engines.retain(|id| {
            self.websites.iter().any(|website| website.id == *id) && seen.insert(id.clone())
        });
        if self.enabled_engines.is_empty() {
            if let Some(website) = self.websites.first() {
                self.enabled_engines.push(website.id.clone());
            }
        }
        if !self.enabled_engines.contains(&self.active_engine) {
            self.active_engine = self.enabled_engines.first().cloned().unwrap_or_default();
        }
        for (value, (min, max, fallback)) in self
            .window_size
            .iter_mut()
            .zip([(640.0, 3840.0, 960.0), (460.0, 2160.0, 680.0)])
        {
            *value = if value.is_finite() {
                value.clamp(min, max)
            } else {
                fallback
            };
        }
        if self
            .window_position
            .is_some_and(|p| p.iter().any(|v| !v.is_finite()))
        {
            self.window_position = None;
        }
        self.idle_seconds = self.idle_seconds.min(3600);
    }
    pub fn load(dir: &Path) -> Result<Self> {
        let path = dir.join("translate.json");
        let mut settings: Self = match std::fs::read(&path) {
            Ok(bytes) => {
                let mut value: serde_json::Value =
                    serde_json::from_slice(&bytes).context("翻译设置格式无效")?;
                if let Some(object) = value.as_object_mut() {
                    if !object.contains_key("websites") {
                        // M1 / 早期 M2：只在旧格式中补默认网站；显式空列表绝不恢复。
                        let mut websites = Self::default().websites;
                        if let Some(custom) = object
                            .remove("custom_engines")
                            .and_then(|value| value.as_array().cloned())
                        {
                            websites.extend(
                                custom
                                    .into_iter()
                                    .filter_map(|value| {
                                        serde_json::from_value::<Website>(value).ok()
                                    })
                                    .filter(|website| engines::is_custom_id(&website.id)),
                            );
                        }
                        object.insert("websites".into(), serde_json::to_value(websites)?);
                    }
                }
                serde_json::from_value(value).context("翻译设置格式无效")?
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(error) => return Err(error).context("读取翻译设置失败"),
        };
        settings.normalize();
        Ok(settings)
    }
    pub fn save(&self, dir: &Path) -> Result<()> {
        std::fs::create_dir_all(dir)?;
        // 先完成序列化和临时文件写入，再替换目标，避免半写入的 JSON。
        let temp = dir.join("translate.json.tmp");
        std::fs::write(&temp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(temp, dir.join("translate.json")).context("保存翻译设置失败")
    }
    pub fn toggle_engine(&mut self, id: &str) -> bool {
        if self.engine(id).is_none() {
            return false;
        }
        if self.enabled_engines.iter().any(|value| value == id) {
            return self.close_engine(id);
        }
        self.enabled_engines.push(id.into());
        self.normalize();
        true
    }
    pub fn engine(&self, id: &str) -> Option<Engine<'_>> {
        self.engines().find(|engine| engine.id == id)
    }
    pub fn engines(&self) -> impl Iterator<Item = Engine<'_>> {
        self.websites.iter().map(|website| Engine {
            id: &website.id,
            name: &website.name,
            home: &website.url,
        })
    }
    pub fn can_enable(&self) -> bool {
        !self.websites.is_empty()
    }
    /// 默认网站与新增网站使用同一条编辑路径；编辑保留 ID，新建自动启用。
    pub fn save_website(&mut self, id: Option<&str>, name: &str, template: &str) -> Result<String> {
        let name = name.trim();
        let template = template.trim();
        engines::validate_custom(name, template)?;
        if let Some(id) = id {
            let website = self
                .websites
                .iter_mut()
                .find(|website| website.id == id)
                .context("网站已被删除")?;
            website.name = name.into();
            website.url = template.into();
            return Ok(id.into());
        }
        anyhow::ensure!(self.websites.len() < 24, "最多添加 24 个翻译网站");
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        let suffix = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let id = format!("custom-{now:x}{suffix:x}");
        self.websites.push(Website {
            id: id.clone(),
            name: name.into(),
            url: template.into(),
        });
        self.enabled_engines.push(id.clone());
        self.normalize();
        Ok(id)
    }
    /// 删除网站允许清空目录；关闭标签仍保护最后一个标签。
    pub fn remove_website(&mut self, id: &str) -> bool {
        if !self.websites.iter().any(|website| website.id == id) {
            return false;
        }
        let position = self.enabled_engines.iter().position(|engine| engine == id);
        self.websites.retain(|website| website.id != id);
        self.enabled_engines.retain(|engine| engine != id);
        if self.active_engine == id {
            self.active_engine = position
                .and_then(|index| {
                    self.enabled_engines
                        .get(index.min(self.enabled_engines.len().saturating_sub(1)))
                })
                .cloned()
                .unwrap_or_default();
        }
        self.normalize();
        true
    }
    /// 关闭是幂等删除，不能用 toggle，避免重复 IPC 把刚关闭的标签重新开启。
    pub fn close_engine(&mut self, id: &str) -> bool {
        let Some(index) = self.enabled_engines.iter().position(|engine| engine == id) else {
            return false;
        };
        if self.enabled_engines.len() <= 1 {
            return false;
        }
        self.enabled_engines.remove(index);
        if self.active_engine == id {
            self.active_engine =
                self.enabled_engines[index.min(self.enabled_engines.len() - 1)].clone();
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn custom_websites_round_trip_edit_without_reusing_ids_and_protect_the_last_tab() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = TranslateSettings::default();
        let id = settings
            .save_website(None, "我的词典", "https://example.org/?text={text}")
            .unwrap();
        assert!(settings.enabled_engines.contains(&id));
        settings
            .save_website(
                Some(&id),
                "词典改名",
                "https://example.net/translate#{text}",
            )
            .unwrap();
        assert_eq!(settings.engine(&id).unwrap().name, "词典改名");
        settings.enabled_engines = vec![id.clone()];
        settings.active_engine = id.clone();
        settings.normalize();
        assert!(!settings.close_engine(&id));
        settings.save(dir.path()).unwrap();
        assert_eq!(TranslateSettings::load(dir.path()).unwrap(), settings);
        assert!(settings.toggle_engine("youdao"));
        assert!(settings.remove_website(&id));
        let next = settings
            .save_website(None, "另一词典", "https://example.org/")
            .unwrap();
        assert_ne!(id, next, "删掉再添加不能让旧标签的回调获得同一个 ID");
    }
    #[test]
    fn malformed_custom_engines_are_dropped_and_m1_settings_get_m2_defaults() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("translate.json"), r#"{"enabled_engines":["custom-ab","youdao"],"custom_engines":[{"id":"custom-ab","name":"bad","url":"javascript:alert(1)"},{"id":"bing","name":"override","url":"https://evil.test"}]}"#).unwrap();
        let settings = TranslateSettings::load(dir.path()).unwrap();
        assert_eq!(settings.enabled_engines, ["youdao"]);
        assert_eq!(settings.websites.len(), 8);
        assert!(settings.auto_fill);
        assert!(!settings.compact_mode);
    }
    #[test]
    fn closing_tabs_chooses_neighbor_and_keeps_the_last_engine() {
        let mut settings = TranslateSettings::default();
        settings.active_engine = "tencent".into();
        assert!(settings.close_engine("tencent"));
        assert_eq!(settings.active_engine, "sogou");
        assert!(
            !settings.close_engine("tencent"),
            "重复关闭不能重新开启标签"
        );
        assert!(settings.close_engine("sogou"));
        assert_eq!(settings.active_engine, "youdao");
        let last = settings.clone();
        assert!(!settings.close_engine("youdao"));
        assert!(!settings.close_engine("unknown"));
        assert_eq!(settings, last);
    }
    #[test]
    fn migrates_partial_settings_and_repairs_invalid_engines() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("translate.json"), r#"{"enabled_engines":["bad","bing","bing"],"active_engine":"bad","idle_seconds":0,"window_size":[1,999999]}"#).unwrap();
        let mut settings = TranslateSettings::load(dir.path()).unwrap();
        assert_eq!(settings.enabled_engines, ["bing"]);
        assert_eq!(settings.active_engine, "bing");
        assert_eq!(settings.window_size, [640.0, 2160.0]);
        assert_eq!(settings.idle_seconds, 0);
        assert!(!settings.toggle_engine("bing"));
        assert!(!settings.toggle_engine("javascript:alert(1)"));
        settings.save(dir.path()).unwrap();
        assert_eq!(TranslateSettings::load(dir.path()).unwrap(), settings);
    }
}

#[cfg(test)]
mod website_tests {
    use super::*;
    #[test]
    fn defaults_are_editable_and_can_be_deleted_without_resurrection() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = TranslateSettings::default();
        settings
            .save_website(
                Some("bing"),
                "我的微软入口",
                "https://example.org/?q={text}",
            )
            .unwrap();
        assert_eq!(settings.engine("bing").unwrap().name, "我的微软入口");
        assert!(!settings.engine("bing").unwrap().is_builtin());
        for id in settings
            .websites
            .iter()
            .map(|site| site.id.clone())
            .collect::<Vec<_>>()
        {
            assert!(settings.remove_website(&id));
        }
        settings.normalize();
        assert!(!settings.can_enable());
        assert!(settings.enabled_engines.is_empty());
        assert!(settings.active_engine.is_empty());
        settings.save(dir.path()).unwrap();
        let mut loaded = TranslateSettings::load(dir.path()).unwrap();
        assert_eq!(loaded, settings, "重启不能把已删除的默认网站加回来");
        let id = loaded
            .save_website(None, "新网站", "https://example.net/?q={text}")
            .unwrap();
        assert!(loaded.can_enable());
        assert_eq!(loaded.enabled_engines, [id.clone()]);
        assert_eq!(loaded.active_engine, id);
    }
    #[test]
    fn legacy_custom_sites_and_tab_choices_migrate_but_explicit_empty_catalog_wins() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("translate.json"), r#"{"custom_engines":[{"id":"custom-ab","name":"原网站","url":"https://example.org/?q={text}"}],"enabled_engines":["custom-ab"],"active_engine":"custom-ab"}"#).unwrap();
        let mut settings = TranslateSettings::load(dir.path()).unwrap();
        assert_eq!(settings.websites.len(), 9);
        assert_eq!(settings.active_engine, "custom-ab");
        assert_eq!(settings.enabled_engines, ["custom-ab"]);
        settings.websites.clear();
        settings.normalize();
        settings.save(dir.path()).unwrap();
        assert!(!TranslateSettings::load(dir.path()).unwrap().can_enable());
    }
}
