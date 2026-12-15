# DevTools Hub — Desktop Developer Toolkit for macOS and Windows

[简体中文](README.md) | **English**

[Website](https://zvae.github.io/devtools_hub/en/) · [Download the latest stable release](https://github.com/zvae/devtools_hub/releases/latest) · [Release notes](https://github.com/zvae/devtools_hub/releases) · [Report an issue](https://github.com/zvae/devtools_hub/issues)

![macOS and Windows](https://img.shields.io/badge/platform-macOS%20%7C%20Windows-2852e8)
[![MIT license](https://img.shields.io/badge/license-MIT-2852e8)](LICENSE)

DevTools Hub is an open-source desktop toolkit built with **Rust and egui**. It combines a clipboard history manager, local file search, screenshot annotation and image pinning, OCR, a JSON editor, timestamp conversion, a secure random password generator, encoding utilities and web translation.

Open tools from the menu bar or system tray, customize global shortcuts, or use the middle-click panel to pass selected text directly to a matching tool.

The application interface is currently in Chinese. This README and the website provide English documentation. This README describes the current main branch; features in downloaded builds depend on the corresponding stable release notes.

## Download and install

Choose an asset from the [latest stable GitHub release](https://github.com/zvae/devtools_hub/releases/latest):

| Platform | Asset | Installation |
| --- | --- | --- |
| macOS 12+, Apple Silicon | `DevTools-Hub-<version>-macos-arm64.dmg` | Open the DMG and drag DevTools Hub to Applications |
| Windows 10 / 11, x64 | `DevTools-Hub-<version>-windows-x64.exe` | Download and run the standalone executable |

On macOS, the current distribution uses self-signed or ad-hoc signing and is not Apple-notarized. First launch may require approval in **System Settings → Privacy & Security**. See [Permissions](#permissions) below.

Web translation requires **macOS 14+** or **Microsoft Edge WebView2 Runtime on Windows**. Local tools do not require an account. Web translation, update checks and downloads need network access. No prebuilt Intel Mac package is currently published; see [Build from source](#build-from-source).

## Quick start

1. Launch the app and find its icon in the macOS menu bar or Windows system tray. There is no normal Dock or taskbar window by default.
2. Open clipboard history with **Shift + Command + V** on macOS or **Alt + Shift + V** on Windows. Search, select a result and press Enter to paste.
3. Right-click the icon and use the Tools submenu for JSON, timestamp conversion, passwords and encoding utilities.
4. Enable optional file search or web translation in settings. Adjust shortcuts, appearance, app exclusions and history retention as needed.

## Features

| Tool | Capabilities |
| --- | --- |
| Clipboard history | Text, links, images and files; search, categories, favorites, custom lists, original-format and plain-text paste |
| File search | Persistent local indexes, filename and path queries, directory/type/size/date filters, sorting, detail and icon views |
| Screenshots | Region and scrolling capture, window selection, arrows, shapes, text, pen, mosaic, undo and redo |
| Image pinning and OCR | Keep images on top, move, zoom, rotate, copy and save; extract Chinese and English text using system OCR |
| JSON editor | Format, minify, escape/unescape, syntax highlighting, error locations and path filters; preserve key order, comments and number notation |
| Timestamp converter | Bidirectional seconds/milliseconds and date conversion, negative timestamps, millisecond precision, live clock pause/resume |
| Password generator | 8–100 characters, uppercase/lowercase with optional digits and symbols, operating-system secure randomness |
| Encoding and text | Base64 and URL-safe Base64, URL and UTF-8 encoding/decoding, HTML entities and backslash escapes |
| Web translation | Multiple providers, selected-text input, custom URL templates, on-demand tabs and an optional simplified page view |
| Middle-click panel | Context-sensitive tools for selected JSON, dates, timestamps and encoded text; common tools when no text is selected |

The middle-click panel intercepts middle clicks while enabled. Disable it in settings if you need the original behavior in other apps. It can also be replaced by the tray menu or tool shortcuts.

### Screenshots

These macOS previews are rendered using example data. Windows follows corresponding system appearance and interactions.

| Clipboard history | Settings |
| --- | --- |
| ![Clipboard history with categories, favorites and quick paste shortcuts](docs/screenshots/clipboard.png) | ![Settings with shortcuts, appearance and clipboard behavior](docs/screenshots/settings.png) |

![File search with scope, type filters, sorting and a results list](docs/screenshots/file-search.png)

![JSON editor with syntax highlighting, line numbers and path filtering](docs/screenshots/json-editor.png)

![Screenshot annotation with region selection, drawing, text and mosaic tools](docs/screenshots/screenshot-annotation.png)

### Clipboard and privacy

History and file indexes are stored locally. Clipboard entries retain their available formats; duplicate content updates its timestamp and copy count. Set retention time, maximum entries, application exclusions and size limits. Favorites and custom lists are excluded from automatic history cleanup.

Common password-manager privacy markers are respected by default. Generated passwords are not written to settings or recorded by this app when copied. Review your exclusion and retention settings before working with sensitive information.

Web translation loads third-party websites and passes text to the selected provider. Providers may require login and apply their own privacy terms. Update checks and downloads connect to GitHub.

Data directories:

- macOS: `~/Library/Application Support/DevToolsHub/`
- Windows: `%LOCALAPPDATA%\DevToolsHub\`

### File search

Enable the module in settings and choose indexed folders and exclusions. Queries support filename and path fragments alongside filters such as `project/report`, `ext:pdf`, `folder:`, `size:>10MB` and `dm:today`.

Existing index snapshots can serve results while background validation runs. macOS uses persistent FSEvents where available; local Windows NTFS volumes can use USN Journal when the journal and access permissions permit it. Otherwise the affected index roots are scanned. Icon views use Quick Look on macOS and Explorer thumbnail providers on Windows.

### JSON and text tools

Select text and middle-click to pass recognized content into a tool, or open an empty tool from the tray menu. JSON filtering supports expressions including `.key.subkey`, `[0][1]`, `[-1]` and `.list[].name`. The editor preserves comments, key order and original numeric notation, including large integers.

Timestamp input without a timezone uses fixed **UTC+08:00**. ISO 8601 input with an explicit timezone uses that timezone. Encoding tools update as you type and let you use output as input for a reverse conversion.

### Web translation

Enable translation in settings. Available providers include Youdao, Tencent, Sogou, DeepL, Microsoft, Caiyun, CNKI and Google. Tabs load on demand; text handoff depends on the provider. If automatic input fails, use the Copy original text action.

Custom sites support a `{text}` URL placeholder. Translation uses the system WKWebView on macOS 14+ and WebView2 on Windows. Clearing cache preserves login state; resetting all website data requires confirmation.

## Default shortcuts

Shortcuts are configurable. Inside panels, use Command on macOS and Ctrl on Windows unless specified.

| Action | macOS | Windows |
| --- | --- | --- |
| Open clipboard history | Shift + Command + V | Alt + Shift + V |
| Screenshot | Control + Shift + A | F1 |
| Pin clipboard image | Control + Shift + V | F3 |
| File search | Shift + Command + F | Ctrl + Shift + F |
| Paste selected history item | Enter | Enter |
| Paste as plain text | Shift + Enter | Shift + Enter |
| Copy without pasting | Command + Enter | Ctrl + Enter |
| Quick paste items 1–9 | Command + 1–9 | Ctrl + 1–9 |
| Toggle large preview | Space when search is empty | Space when search is empty |
| Toggle compact / split layout | Command + backslash | Ctrl + backslash |
| Favorite an item | Command + D | Ctrl + D |
| Open settings | Command + comma | Ctrl + comma |

## Permissions

- **macOS Accessibility:** required for automatic paste, middle-click interception and simulated copy of selected text. When running from a terminal, the permission may belong to that terminal.
- **macOS Screen Recording:** required for screenshot capture. Restart the app after granting it if necessary.
- **macOS signing changes:** if the app remains unauthorized after an update, remove its previous Accessibility entry and add the installed app again. Self-signed certificates and ad-hoc builds can have different identities.
- **Windows elevated apps:** Windows prevents a normal process from simulating input into elevated windows. Content is copied, but you may need to paste manually.
- **Windows OCR:** Chinese recognition requires the relevant Windows OCR language component. Other available user languages are used when Chinese is unavailable.

## Build from source

Requirements: Rust **1.95 or later**, a supported macOS or Windows host, and the platform build tools. Windows needs the MSVC toolchain and Visual Studio Build Tools with the C++ desktop workload. SQLite and zstd require a C compiler.

```bash
git clone https://github.com/zvae/devtools_hub.git
cd devtools_hub
cargo run -p devtools-hub --release
```

Use an isolated data directory for development:

```bash
cargo run -p devtools-hub -- --show --data-dir /tmp/dth-dev
```

Package a macOS application:

```bash
zsh scripts/bundle-macos.sh
```

Build a Windows release executable:

```powershell
cargo build --locked --release -p devtools-hub
```

Local builds can run without a complete generated license report and emit a warning. Before distributing a build, generate and include the complete third-party license materials:

```bash
cargo install cargo-about --version 0.9.3 --locked --features cli
```

Create `target/` if needed, then run:

```bash
cargo about generate --workspace --locked --fail -o target/THIRD_PARTY_LICENSES.html about.hbs
```

Official packaging generates the report and enables strict verification with `DEVTOOLS_HUB_REQUIRE_LICENSES=1`. Dependencies, lockfiles, license configuration or template changes require regenerating the report. See the [release and licensing guide (Chinese)](docs/发布与第三方许可.md).

Useful arguments include `--show`, `--data-dir <directory>`, `--snip`, `--pin <image>`, `--pasteboard <name>` (macOS private pasteboard) and `--licenses <new-file-path>` (export embedded licenses without launching clipboard monitoring).

## Updates and contribution

The application checks GitHub's latest stable release at startup and periodically afterward. Drafts and prereleases are excluded. Settings provide manual checks, version skipping and an option to disable automatic checks. Available updates can be downloaded, verified and installed in the app.

When reporting issues, include the OS, application version and reproduction steps. Remove sensitive clipboard content, paths and credentials from screenshots or logs.

For development:

```bash
cargo check --workspace
cargo test --workspace
```

See the [full Chinese guide](README.md) and implementation notes for [clipboard and capture](docs/功能实现说明.md), [screenshots and pinning](docs/截图与贴图实现说明.md), [file search](docs/devtools-search-实现说明.md), [translation](docs/devtools-translate-实现说明.md), [adding tools](docs/添加工具.md) and [website deployment and SEO](docs/官网与SEO.md).

## License and acknowledgments

Original project code and documentation use the [MIT license](LICENSE). Third-party dependencies, fonts, resources and referenced material retain their own licenses and applicable conditions; see [third-party notices](THIRD_PARTY_NOTICES.md) and the license report included with releases.

Design and implementation research references include PasteNow, WeChat, Everything, uTools, Snipaste, EverythingMac, MacEverything and [morluto/rea](https://github.com/morluto/rea). See the [full acknowledgments](README.md#致谢) for source links and details. Acknowledgment does not imply affiliation, endorsement or permission to reuse third-party code or assets.

The software is provided as-is without warranty. Review permissions, exclusion rules and retention settings, protect sensitive data and maintain appropriate backups.
