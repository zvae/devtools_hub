# 网页聚合翻译首版实现

初版：2026-12-11；最近修订：2026-12-12。对应《预研-翻译工具设计方案》第四版，已实现首版入口和窗口生命周期。双平台人工验收尚未全部完成，以下分别记录已验证与待验证部分。

## 使用

1. 在应用设置的「翻译」分区打开「启用翻译」。默认关闭，不预先创建 WebView。
2. 从托盘「翻译」、设置里的「立即翻译…」打开；全局快捷键默认留空，可自行录制。
3. 开启中键翻译后，选中非空文本再按中键，选择「翻译」。文件选区和空文本不显示该入口。
4. 默认启用有道、腾讯、搜狗；窗口齿轮或主设置可勾选其余引擎，始终至少保留一家。标签右侧的关闭按钮会移除该引擎，可从设置重新启用；关闭当前标签切到相邻标签，关闭后台标签不切页。最后一个标签的关闭按钮置灰，后端也禁止关闭；关闭结果会独立持久化。其余内置引擎为 DeepL、微软、彩云、CNKI、Google。
5. 微软、DeepL、Google 尝试用 URL 带入文本。国内 SPA 暂不注入 DOM，使用顶栏「复制原文」后再粘贴。导航完成不会自动移除原文条。
6. 共享浮层在翻译页激活前收起；无文本入口再次唤起已聚焦窗口时会隐藏，失焦时前置。标签和设置等操作已合并到顶部单行标题栏，空白处可拖动，双击执行窗口缩放（macOS 遵循系统双击标题栏偏好）。远程网页内的 Esc 交给网页 / 输入法处理，使用窗口控制按钮关闭窗口，macOS 也支持「窗口 → 关闭窗口」（⌘W，通过 responder chain 调用 `performClose:`）。
7. 关闭窗口先隐藏，默认 180 秒后回收所有 WebView；可配置 0–3600 秒，0 表示立即回收。最小化仍视为已打开。

macOS 的翻译功能要求 14+；宿主的其他功能继续遵循既有系统要求。Windows 使用系统 WebView2，需要安装 Microsoft Edge WebView2 Runtime，未安装时给出可读错误。

## 代码边界

- `crates/devtools-translate`：引擎、配置、消息协议、会话状态、数据清理、原生窗口及 WebView。`wry = 0.58.2`，关闭默认特性，仅开启 `os-webview`。
- `ui/translate_host.rs`：宿主的剪贴板写入与读回校验、ROOT 唤醒、外部浏览器、鼠标显示器定位、macOS 编辑 / 窗口菜单和 Dock 协调。
- `ui/translate_lifecycle.rs`：模块启停、入口与事件分派、错误提示及 `logic()` 中的闲置推进。
- `settings.json`：仅新增 `translate_enabled`、`translate_hotkey`、`translate_quick_action`。
- `translate.json`：引擎集合、活跃引擎、窗口尺寸 / 位置、置顶、闲置时长；缺失字段使用默认值，未知和重复引擎会被过滤。

窗口使用独立 `NSWindow` / `HWND`，不复用共享面板或额外创建 wgpu 视口。首次打开仅创建本地顶栏与当前引擎；其他引擎按点击创建。标题栏与网页顶栏合并为 40px 的一行：macOS 使用 FullSizeContentView、隐藏标题文字及透明标题栏，保留并避让原生红黄绿按钮；Windows 保留原生缩放边框、去除原生标题内容，将窗口控制按钮放入同一行。选词提示仅在需要时额外占 38px。原生 `WM_SIZE` / `windowDidResize:` 直接同步更新所有 WebView 边界，ROOT 事件只负责延迟保存几何信息。布局回调以弱引用访问视图，不借用窗口业务状态。正常析构顺序为内容 WebView、顶栏、WebContext、原生窗口；Windows 缓存任务会额外保活所需资源直到回调完成。

## 消息与状态

顶栏使用内置 HTML，无远程资源。顶栏独立配置 IPC、无痕存储、禁止外部导航及弹窗，消息只允许固定动作；拖动请求校验坐标必须落在顶栏范围，仅空白区域发起拖动 / 双击。Windows 顶栏现在提供窗口控制按钮，最小化 IPC 仅在 Windows 编译启用。远程内容页没有这些窗口操作桥接。额外字段、未知动作、非内置引擎和未启用引擎会被拒绝。远程内容 WebView 不注册宿主 IPC。

回调经 `HostServices::post_event` → `Shared::post` → `HubApp::logic()` 回流，带模块代际和窗口代际；导航请求另带请求 ID 与文本版本。旧窗口、旧请求、旧文本不能清除新选区。标签按已应用的文本版本决定是否重导航，同一选区切回标签保留登录页面，相同文本的新选区仍重新带入；请求仅在新建标签或实际导航时分配，单纯切回正在加载的标签、更新设置不会覆盖在途请求；加载完成使用 Started 时捕获的请求，允许 URL 重定向。首版不做站点脚本填词；只有经过版本校验的明确填词成功事件、用户关闭原文条、闲置回收或模块关闭会清空待翻译文本。

点「复制原文」才写剪贴板，写完读回确认，再反馈粘贴提示。剪贴板监听沿用宿主的自身写入标记。可见翻译窗口内的复制 / 外链失败显示在顶栏；窗口无法打开时才显示主设置页。搜索窗口和翻译窗口的 Dock 需求由宿主统一合并。

普通新窗口链接交给系统浏览器，允许的登录 / OAuth 域名在当前标签继续。依赖 `window.opener` 的授权流程可能仍需后续受控弹窗适配，首版没有承诺所有站点登录均可用。

## 网页数据

- Windows 的所有 WebView 环境使用 `data_dir/webview/translate`。顶栏采用 InPrivate 控制器；内容使用持久配置。清缓存仅调用 `ICoreWebView2Profile2::ClearBrowsingData(DISK_CACHE)`。没有已加载引擎时使用隐藏、不聚焦的持久 `about:blank` WebView 取得 profile，清缓存不会为此访问翻译站。异步回调保活 environment、profile、WebView 和父 HWND，保活资源按 WebView → profile → environment → 父 HWND 的顺序释放，任务期间闲置回收暂停；模块禁用会先隐藏窗口，回调后再释放全部保活资源。
- macOS 使用规范化数据目录的 SHA-256 派生固定 UUID，经 `with_data_store_identifier` 交给 WKWebView。不同数据目录使用不同网站数据存储。清缓存仅包含 DiskCache、MemoryCache、FetchCache；全部重置使用全部网站数据类型。清缓存保留已打开的翻译窗口，全部重置会关闭窗口；两种完成通知分别说明实际操作。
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

完整工作区自动测试结果为 345 项通过、33 项跳过、0 项失败；本轮补充聚焦切换、真实原生同步布局、登录期间切标签、相同文本新版本、加载中切回标签保持请求，以及清缓存与闲置回收的回归检查。自动测试覆盖引擎 URL 编码、配置修复、IPC 校验、选区版本、请求 / 窗口代际、懒加载、复制兜底、隐藏回收、跨模块清理互斥、宿主私有剪贴板以及退出时独立配置保存。macOS 私有剪贴板、图标和 GPU 的既有测试需要在正常桌面权限环境运行。

在 macOS 26.6.2 上运行真实 `native_smoke`，使用临时数据目录、内存剪贴板和现有 eframe 事件循环，已通过：

- 本地顶栏 Ready IPC 回流、微软与有道两个实际 WebView 的创建与切换。
- 连续改变原生窗口尺寸，在 ROOT 尚未消费 GeometryChanged 时直接检查顶栏、活动与隐藏网页的实际边界已更新。
- 检查内容视图覆盖原生标题栏、不保留第二行标题；红黄绿按钮以及顶部标签和操作按钮的原生命中测试通过，双方互不遮挡。
- 原文复制兜底、隐藏后销毁、重新打开得到新窗口代际。
- 关闭当前标签释放其 WebView，重复关闭不重新开启；仅剩一页时直接发送关闭 IPC 也无法移除最后一个标签。
- 清缓存期间禁用并重建模块，新实例无法创建窗口。
- 缓存清理、全部数据重置、所有 egui 窗口隐藏时的完成回流，以及正常退出。

冒烟检查验证本地回流和生命周期，不代表第三方页面网络加载成功或账号操作通过。可视 UI 自动化未能连接隔离测试包，没有据此认定视觉、输入法或登录验收完成。

Windows 翻译模块本身已通过真实 MSVC 目标类型检查；完整宿主跨目标检查受当前 macOS 环境缺少 Windows C SDK 限制（SQLite 的 `stdlib.h` 无法解析）。宿主在 macOS 的 `windows-typecheck` 检查通过。尚未在 Windows 实机运行。

引入后的锁文件新增 88 个包版本、移除 40 个包版本，其中包含 Linux / Android 平台依赖变化。既有 `objc2`、`objc2-app-kit`、`objc2-foundation`、`windows 0.62.2`、`windows-core 0.62.2` 版本集合保持不变。新增 `windows-sys 0.45.0` 来自 wry 的 Android JNI 依赖，不进入 macOS / Windows 翻译模块的正常依赖树。

关闭 `tray-icon` 的默认 Linux GTK 特性，解决其 GTK 0.18 与 wry GTK 0.19 的 Cargo `links = gtk-3` 解析冲突；项目目前仅支持 macOS / Windows，两端托盘仍使用原来的实现。

待专项验收：输入法候选框与完整编辑快捷键、登录态跨重启、OAuth、文档上传 / 下载、系统代理、Windows Runtime 缺失、高 DPI 与多屏拖动、搜索与翻译窗口并存的 Dock 行为、完整进程树内存和退出残留、release 编译时间与安装包体积增量。

API 依据：[wry 0.58.2 WebViewBuilder](https://docs.rs/wry/0.58.2/wry/struct.WebViewBuilder.html)、[WebView::set_bounds](https://docs.rs/wry/0.58.2/wry/struct.WebView.html#method.set_bounds)、[Windows 前台窗口规则](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setforegroundwindow)。
