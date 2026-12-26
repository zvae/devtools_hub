//! Windows：把程序图标和名称嵌入 exe（资源管理器、任务管理器中显示）。
//! macOS 的应用图标由 scripts/bundle-macos.sh 放进 .app。

/// Windows 应用清单：显式声明按显示器感知 DPI（PerMonitorV2），
/// 避免仅依赖运行时调用时被系统兼容选项（如 `~ HIGHDPIAWARE`）压制或降级。
#[cfg(windows)]
const WINDOWS_MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
    </windowsSettings>
  </application>
</assembly>
"#;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    embed_licenses();
    // winresource 只是 Windows 主机上的构建依赖，项目也不支持从其他系统交叉编译到 Windows。
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=assets/icon.ico");
        winresource::WindowsResource::new()
            .set_icon("assets/icon.ico")
            // 任务管理器把 FileDescription 当作程序名显示，默认是包名 devtools-hub。
            .set("FileDescription", "DevTools Hub")
            .set("ProductName", "DevTools Hub")
            .set_manifest(WINDOWS_MANIFEST)
            .compile()
            .expect("嵌入 Windows 程序资源失败");
    }
}

/// 将许可随可执行文件分发，保证 Windows 单文件发布及自动更新也携带声明。
fn embed_licenses() {
    use std::{env, fs, path::PathBuf};

    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../..");
    println!("cargo:rerun-if-env-changed=DEVTOOLS_HUB_REQUIRE_LICENSES");
    // 本地编译只提示；正式发布流程显式开启严格检查。
    let require_complete = env::var("DEVTOOLS_HUB_REQUIRE_LICENSES").as_deref() == Ok("1");
    let lock_path = root.join("Cargo.lock");
    println!("cargo:rerun-if-changed={}", lock_path.display());
    // 已随程序提供的源码和字体声明绑定具体版本，防止升级依赖后误带旧版本材料。
    let lock = fs::read_to_string(&lock_path).expect("读取锁文件失败");
    for (name, version) in [("option-ext", "0.2.0"), ("epaint_default_fonts", "0.36.2")] {
        for package in lock.split("[[package]]").skip(1) {
            if package
                .lines()
                .any(|line| line.trim() == format!("name = \"{name}\""))
            {
                if !package
                    .lines()
                    .any(|line| line.trim() == format!("version = \"{version}\""))
                {
                    let message = format!("{name} 的版本已改变；请同步核对 licenses/ 中的源码、字体许可及第三方声明，再重新生成报告");
                    if require_complete {
                        panic!("{message}");
                    }
                    println!("cargo:warning={message}");
                }
            }
        }
    }
    let report = root.join("target/THIRD_PARTY_LICENSES.html");
    println!("cargo:rerun-if-changed={}", report.display());
    let mut html = match fs::read_to_string(&report) {
        Ok(html) if html.contains("</body>") && html.contains("<pre>") => html,
        result => {
            if require_complete {
                panic!(
                    "发布构建需要完整的许可报告（读取结果：{:?}）。请先运行：cargo about generate --workspace --locked --fail -o target/THIRD_PARTY_LICENSES.html about.hbs",
                    result.err()
                );
            }
            println!("cargo:warning=第三方许可报告缺失或格式不完整，继续本地编译；对外分发前请补齐许可材料");
            "<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\"><title>DevTools Hub 许可</title></head><body><h1>第三方依赖许可清单不完整</h1><p>本构建未附带完整的自动生成报告。下方保留项目及已收集的第三方声明，对外分发前应补齐其余材料。</p></body></html>".to_owned()
        }
    };
    let mut supplement = String::from("<h1>项目许可与附加声明</h1>");
    for name in [
        "LICENSE",
        "THIRD_PARTY_NOTICES.md",
        "licenses/EverythingMac/LICENSE",
        "licenses/EverythingMac/README.md",
        "licenses/egui/LICENSE-MIT",
        "licenses/option-ext-0.2.0/LICENSE.txt",
        "licenses/option-ext-0.2.0/Cargo.toml",
        "licenses/option-ext-0.2.0/Cargo.toml.orig",
        "licenses/option-ext-0.2.0/README.md",
        "licenses/option-ext-0.2.0/src/lib.rs",
        "licenses/option-ext-0.2.0/src/impl.rs",
        "licenses/fonts/COPYRIGHT.txt",
        "licenses/fonts/Hack-Regular.txt",
        "licenses/fonts/OFL.txt",
        "licenses/fonts/UFL.txt",
        "licenses/fonts/emoji-icon-font-mit-license.txt",
    ] {
        let path = root.join(name);
        println!("cargo:rerun-if-changed={}", path.display());
        let text = fs::read_to_string(&path).expect("读取项目或字体许可失败");
        supplement.push_str(&format!("<h2>{name}</h2><pre>{}</pre>", escape_html(&text)));
    }
    html = html.replace("</body>", &format!("{supplement}</body>"));
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("licenses.html");
    fs::write(output, html).expect("写入内嵌许可报告失败");
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
