# 网页聚合翻译首版实现

日期：2026-12-11。对应《预研-翻译工具设计方案》第四版，已实现首版入口和窗口生命周期。双平台人工验收尚未全部完成，以下分别记录已验证与待验证部分。

## 使用

1. 在应用设置的「翻译」分区打开「启用翻译」。默认关闭，不预先创建 WebView。
2. 从托盘「翻译」、设置里的「立即翻译…」打开；全局快捷键默认留空，可自行录制。
3. 开启中键翻译后，选中非空文本再按中键，选择「翻译」。文件选区和空文本不显示该入口。
4. 默认启用有道、腾讯、搜狗；窗口齿轮或主设置可勾选其余引擎，始终至少保留一家。其余内置引擎为 DeepL、微软、彩云、CNKI、Google。
5. 微软、DeepL、Google 尝试用 URL 带入文本。国内 SPA 暂不注入 DOM，使用顶栏「复制原文」后再粘贴。导航完成不会自动移除原文条。
6. 关闭窗口先隐藏，默认 180 秒后回收所有 WebView；可配置 0–3600 秒，0 表示立即回收。最小化仍视为已打开。

macOS 的翻译功能要求 14+；宿主的其他功能继续遵循既有系统要求。Windows 使用系统 WebView2，需要安装 Microsoft Edge WebView2 Runtime，未安装时给出可读错误。

## 代码边界

- `crates/devtools-translate`：引擎、配置、消息协议、会话状态、数据清理、原生窗口及 WebView。`wry = 0.58.2`，关闭默认特性，仅开启 `os-webview`。
- `ui/translate_host.rs`：宿主的剪贴板写入与读回校验、ROOT 唤醒、外部浏览器、鼠标显示器定位、macOS Edit 菜单和 Dock 协调。
- `ui/translate_lifecycle.rs`：模块启停、入口与事件分派、错误提示及 `logic()` 中的闲置推进。
- `settings.json`：仅新增 `translate_enabled`、`translate_hotkey`、`translate_quick_action`。
- `translate.json`：引擎集合、活跃引擎、窗口尺寸 / 位置、置顶、闲置时长；缺失字段使用默认值，未知和重复引擎会被过滤。

窗口使用独立 `NSWindow` / `HWND`，不复用共享面板或额外创建 wgpu 视口。首次打开仅创建本地顶栏与当前引擎；其他引擎按点击创建。析构顺序为内容 WebView、顶栏、WebContext、原生窗口。

## 消息与状态

顶栏使用内置 HTML，无远程资源。顶栏独立配置 IPC、无痕存储、禁止外部导航及弹窗，消息只允许固定动作。额外字段、未知动作、非内置引擎和未启用引擎会被拒绝。远程内容 WebView 不注册宿主 IPC。

回调经 `HostServices::post_event` → `Shared::post` → `HubApp::logic()` 回流，带模块代际和窗口代际；导航请求另带请求 ID 与文本版本。旧窗口、旧请求、旧文本不能清除新选区。首版不做站点脚本填词；只有经过版本校验的明确填词成功事件、用户关闭原文条、闲置回收或模块关闭会清空待翻译文本。

点「复制原文」才写剪贴板，写完读回确认，再反馈粘贴提示。剪贴板监听沿用宿主的自身写入标记。搜索窗口和翻译窗口的 Dock 需求由宿主统一合并。

普通新窗口链接交给系统浏览器，允许的登录 / OAuth 域名在当前标签继续。依赖 `window.opener` 的授权流程可能仍需后续受控弹窗适配，首版没有承诺所有站点登录均可用。

## 网页数据

- Windows 的所有 WebView 环境使用 `data_dir/webview/translate`。顶栏采用 InPrivate 控制器；内容使用持久配置。清缓存仅调用 `ICoreWebView2Profile2::ClearBrowsingData(DISK_CACHE)`。
- macOS 使用规范化数据目录的 SHA-256 派生固定 UUID，经 `with_data_store_identifier` 交给 WKWebView。不同数据目录使用不同网站数据存储。清缓存仅包含 DiskCache、MemoryCache、FetchCache；全部重置使用全部网站数据类型。
- 「重置全部网页数据」在设置中要求二次确认。Windows 先销毁全部 WebView / WebContext / 原生窗口，再后台有界退避删除目录；可取消，失败保留错误供重试。
- `HubApp` 按自身数据目录持有 `StorageCoordinator`。模块禁用并重启不会释放正在清理的互斥状态；完成校验任务 ID，过期事件不操作新模块。结果保留在协调器，重新启用后仍可查看。
- `prepare_exit()` 保存配置、主线程销毁窗口，取消并有界等待目录清理任务。

## 验证记录

```sh
cargo test --workspace
cargo check -p devtools-hub --features windows-typecheck
cargo check -p devtools-translate --target x86_64-pc-windows-msvc
cargo run -p devtools-translate --example native_smoke
```

完整工作区自动测试结果为 334 项通过、33 项跳过、0 项失败。自动测试覆盖引擎 URL 编码、配置修复、IPC 校验、选区版本、请求 / 窗口代际、懒加载、复制兜底、隐藏回收、跨模块清理互斥、宿主私有剪贴板以及退出时独立配置保存。macOS 私有剪贴板、图标和 GPU 的既有测试需要在正常桌面权限环境运行。

在 macOS 26.6.2 上运行真实 `native_smoke`，使用临时数据目录、内存剪贴板和现有 eframe 事件循环，已通过：

- 本地顶栏 Ready IPC 回流、微软与有道两个实际 WebView 的创建与切换。
- 原文复制兜底、隐藏后销毁、重新打开得到新窗口代际。
- 清缓存期间禁用并重建模块，新实例无法创建窗口。
- 缓存清理、全部数据重置、所有 egui 窗口隐藏时的完成回流，以及正常退出。

冒烟检查验证本地回流和生命周期，不代表第三方页面网络加载成功或账号操作通过。可视 UI 自动化未能连接隔离测试包，没有据此认定视觉、输入法或登录验收完成。

Windows 翻译模块本身已通过真实 MSVC 目标类型检查；完整宿主跨目标检查受当前 macOS 环境缺少 Windows C SDK 限制（SQLite 的 `stdlib.h` 无法解析）。宿主在 macOS 的 `windows-typecheck` 检查通过。尚未在 Windows 实机运行。

引入后的锁文件新增 88 个包版本、移除 40 个包版本，其中包含 Linux / Android 平台依赖变化。既有 `objc2`、`objc2-app-kit`、`objc2-foundation`、`windows 0.62.2`、`windows-core 0.62.2` 版本集合保持不变。新增 `windows-sys 0.45.0` 来自 wry 的 Android JNI 依赖，不进入 macOS / Windows 翻译模块的正常依赖树。

关闭 `tray-icon` 的默认 Linux GTK 特性，解决其 GTK 0.18 与 wry GTK 0.19 的 Cargo `links = gtk-3` 解析冲突；项目目前仅支持 macOS / Windows，两端托盘仍使用原来的实现。

待专项验收：输入法候选框与完整编辑快捷键、登录态跨重启、OAuth、文档上传 / 下载、系统代理、Windows Runtime 缺失、高 DPI 与多屏拖动、搜索与翻译窗口并存的 Dock 行为、完整进程树内存和退出残留、release 编译时间与安装包体积增量。

API 依据：[wry 0.58.2 WebViewBuilder](https://docs.rs/wry/0.58.2/wry/struct.WebViewBuilder.html)。
