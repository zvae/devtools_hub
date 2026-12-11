use crate::engines::engine;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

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
        }
    }
}

impl TranslateSettings {
    pub fn normalize(&mut self) {
        let mut seen = std::collections::HashSet::new();
        self.enabled_engines
            .retain(|id| engine(id).is_some() && seen.insert(id.clone()));
        if self.enabled_engines.is_empty() {
            self.enabled_engines.push("youdao".into());
        }
        if !self.enabled_engines.contains(&self.active_engine) {
            self.active_engine = self.enabled_engines[0].clone();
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
            Ok(bytes) => serde_json::from_slice(&bytes).context("翻译设置格式无效")?,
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
        if engine(id).is_none() {
            return false;
        }
        if self.enabled_engines.iter().any(|value| value == id) {
            if self.enabled_engines.len() == 1 {
                return false;
            }
            self.enabled_engines.retain(|value| value != id);
        } else {
            self.enabled_engines.push(id.into());
        }
        self.normalize();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
