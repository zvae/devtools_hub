//! 发布版内嵌的项目、字体及依赖许可；导出时不启动应用后台服务。

use std::{fs::OpenOptions, io::Write, path::Path};

const REPORT: &str = include_str!(concat!(env!("OUT_DIR"), "/licenses.html"));

/// 只创建新文件，避免误覆盖用户已有文件。
pub fn export(path: &Path) -> std::io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(REPORT.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_embedded_project_and_font_notices() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("licenses.html");
        export(&path).unwrap();
        let text = std::fs::read_to_string(path).unwrap();
        assert_eq!(text, REPORT);
        assert!(text.contains("Copyright (c) 2026 zvae"));
        assert!(text.contains("Source Foundry Authors"));
        assert!(text.contains("UBUNTU FONT LICENCE"));
        assert!(text.contains("SIL OPEN FONT LICENSE"));
    }

    #[test]
    fn refuses_to_replace_an_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("existing.html");
        std::fs::write(&path, "保留已有文件").unwrap();
        assert_eq!(
            export(&path).unwrap_err().kind(),
            std::io::ErrorKind::AlreadyExists
        );
        assert_eq!(std::fs::read_to_string(path).unwrap(), "保留已有文件");
    }
}
