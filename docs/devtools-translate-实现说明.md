# 网页聚合翻译实现说明

初版：2026-12-11；最近修订：2026-12-12。对应《预研-翻译工具设计方案》第四版，已实现 M1 入口和窗口生命周期，以及 M2 自动填词、自定义网站和可选网页精简。双平台人工验收尚未全部完成，以下分别记录已验证与待验证部分。

## 使用

1. 在应用设置的「翻译」分区打开「启用翻译」。默认关闭，不预先创建 WebView。
2. 从托盘「翻译」、设置里的「立即翻译…」打开；全局快捷键默认留空，可自行录制。在其他应用中选中文字后按翻译快捷键，会先模拟复制读取选区、恢复原剪贴板，再打开窗口并带入文本；没有选区 / 选中文件 / 缺少取词权限时照常打开，不使用旧剪贴板作为原文。翻译窗口已聚焦时再次按快捷键仍收起窗口，不复制网页内选区。macOS 取选区需要“辅助功能”权限。
3. 开启中键翻译后，选中非空文本再按中键，选择「翻译」。文件选区和空文本不显示该入口。
4. 默认启用有道、腾讯、搜狗；窗口齿轮或主设置可勾选其余引擎，始终至少保留一家。标签右侧的关闭按钮会移除该引擎，可从设置重新启用；关闭当前标签切到相邻标签，关闭后台标签不切页。最后一个标签的关闭按钮置灰，后端也禁止关闭；关闭结果会独立持久化。其余内置引擎为 DeepL、微软、彩云、CNKI、Google。
5. 微软、DeepL、Google 尝试用 URL 带入文本；有道、腾讯、搜狗默认尝试 JS 自动填词，可在设置中关闭。页面导航完成不会自动移除原文条，只有写入并再次确认内容保留后才收起；失败时使用「复制原文」后再粘贴。有道 AI 页面只填入原文，不自动点击提交或付费按钮。
6. 共享浮层在翻译页激活前收起；无文本入口再次唤起已聚焦窗口时会隐藏，失焦时前置。标签和设置等操作已合并到顶部单行标题栏，空白处可拖动，双击执行窗口缩放（macOS 遵循系统双击标题栏偏好）。远程网页内的 Esc 交给网页 / 输入法处理，使用窗口控制按钮关闭窗口，macOS 也支持「窗口 → 关闭窗口」（⌘W，通过 responder chain 调用 `performClose:`）。
7. 在「设置 → 翻译」统一添加、编辑或删除网站，八个默认网站也可修改名称和网址或删除，总计最多 24 个。网站管理在功能关闭时仍可使用。仅支持 HTTP(S) 网页；`{text}` 可放在路径、查询参数或片段中，原文按 UTF-8 百分号编码替换，不含占位符时打开首页。新网站自动加入标签，之后可从齿轮菜单勾选。齿轮菜单「更多设置…」会直接定位到翻译设置。可删除最后一个网站；列表为空时自动关闭翻译窗口、停用翻译入口并禁止启用。重新添加网站后需主动开启翻译。关闭标签仅移除启用项，最后一个标签仍不能关闭。
8. 「精简翻译网页」默认关闭，仅对有道、腾讯、搜狗隐藏指定侧边导航或页脚；关闭开关会移除注入样式，不修改新增网站或网址已更改的默认网站。
9. 关闭窗口先隐藏，默认 180 秒后回收所有 WebView；可配置 0–3600 秒，0 表示立即回收。最小化仍视为已打开。

macOS 的翻译功能要求 14+；宿主的其他功能继续遵循既有系统要求。Windows 使用系统 WebView2，需要安装 Microsoft Edge WebView2 Runtime，未安装时给出可读错误。

## 代码边界

- `crates/devtools-translate`：引擎、配置、消息协议、会话状态、数据清理、原生窗口及 WebView。`wry = 0.58.2`，关闭默认特性，仅开启 `os-webview`。
- `ui/translate_host.rs`：宿主的剪贴板写入与读回校验、ROOT 唤醒、外部浏览器、鼠标显示器定位、macOS 编辑 / 窗口菜单和 Dock 协调。
- `ui/translate_lifecycle.rs`：模块启停、入口与事件分派、错误提示及 `logic()` 中的闲置推进。
- `settings.json`：仅新增 `translate_enabled`、`translate_hotkey`、`translate_quick_action`。
- `translate.json`：引擎集合、活跃引擎、自定义网址、自动填词 / 网页精简开关、窗口尺寸 / 位置、置顶、闲置时长；M1 / 早期 M2 配置会迁移为统一的 `websites` 表，保留原自定义网址、已启用项与当前标签。新版显式 `websites: []` 会原样保留，重启不恢复已删除的默认网站；未知 / 重复 ID 和无效网址会被过滤。
- `adapters.rs` / `fill.js`：内置站点的固定选择器、受限填词脚本和可撤销的精简样式。网站设置不能提供脚本或 CSS。默认网站仅在网址保持原值时使用原有 URL 参数、填词及样式适配；改成其他网址后按普通网址 / `{text}` 模板处理，不向新网址注入原站脚本。

窗口使用独立 `NSWindow` / `HWND`，不复用共享面板或额外创建 wgpu 视口。首次打开仅创建本地顶栏与当前引擎；其他引擎按点击创建。标题栏与网页顶栏合并为 40px 的一行：macOS 使用 FullSizeContentView、隐藏标题文字及透明标题栏，保留并避让原生红黄绿按钮；Windows 移除 `WS_CAPTION`，整行 tab、设置、最小化 / 最大化 / 关闭按钮全部由 `toolbar.html` 绘制，不再扩展 DWM 玻璃或为系统按钮留空洞。客户区从窗口顶部开始，顶部保留 4 个逻辑像素的缩放命中区域，其背景同步 HTML 的实际计算样式；Windows 11 通过 `DWMWA_COLOR_NONE` 取消系统颜色边线。最大化时按系统缩放边框保留工作区内缩。父窗口使用 `WS_CLIPCHILDREN`，避免背景重绘覆盖 WebView；移动窗口时同步布局并调用 WebView2 的 `NotifyParentWindowPositionChanged`。选词提示仅在需要时额外占 38px。macOS 首次显示先将窗口摆到前面再请求应用激活，监听应用激活完成通知补齐 key 窗口，并通过 ROOT 在 1 秒内有界重试（最多 3 次）；用户切换到其他应用或最小化时停止重试。显隐意图与原生可见状态分开保存，关闭 / 回收后禁止晚到的激活通知重新摆出窗口。原生 `WM_SIZE` / `windowDidResize:` 直接同步更新所有 WebView 边界，ROOT 事件只负责延迟保存几何信息。布局回调以弱引用访问视图，不借用窗口业务状态。正常析构顺序为内容 WebView、顶栏、WebContext、原生窗口；Windows 缓存任务会额外保活所需资源直到回调完成。

## 消息与状态

顶栏使用内置 HTML，无远程资源。顶栏独立配置 IPC、无痕存储、禁止外部导航及弹窗，消息只允许固定动作；拖动请求校验坐标必须落在顶栏范围，仅空白区域发起拖动 / 双击。Windows WebView2 的 `NavigateToString` 在导航开始时会报告 `data:text/html;charset=utf-8;base64,...`，只有解码后与内置顶栏 HTML 完全一致的地址才放行；加载后的文档与 IPC 来源仍限定为 `about:blank`。只允许 `about:blank` 导航会拦截顶栏自身，导致整块空白、标签及设置按钮全部消失。Windows 的窗口控制按钮统一由 HTML 绘制，操作通过固定 IPC 调用系统窗口接口；本地主题 IPC 只接受 24 位背景色，用于让顶部缩放边缘跟随 CSS。远程内容页没有这些窗口操作桥接。额外字段、未知动作、无效引擎 ID 和未启用引擎会被拒绝；所有引擎必须同时存在于经过校验的网站表中并已启用。远程内容 WebView 不注册宿主 IPC。

回调经 `HostServices::post_event` → `Shared::post` → `HubApp::logic()` 回流，带模块代际和窗口代际；导航请求另带请求 ID 与文本版本。旧窗口、旧请求、旧文本不能清除新选区。标签按已应用的文本版本决定是否重导航，同一选区切回标签保留登录页面，相同文本的新选区仍重新带入；请求仅在新建标签、实际导航或发起新填词任务时分配，单纯切回正在加载的标签、更新设置不会覆盖在途请求；加载完成使用 Started 时捕获的请求，允许 URL 重定向。自动填词任务在加载完成或已有页面收到新选区后启动：每 200ms 等待输入节点，最多 6 秒；写入后约 100ms 再校验一次，校验失败不会反复覆盖输入。原生 JS 回调带文档序号，导航开始会取消旧任务；关闭标签、禁用填词、关闭原文条或回收窗口也会取消任务。只有请求和文本版本均匹配的确认成功才收起当前标签的原文条。当前选区仍暂存于会话内存，用于切换其他标签；用户关闭原文条或回收模块时一并清除，不写入配置。后台标签填词成功不会隐藏活动标签的复制兜底。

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
# macOS 菜单栏应用首次唤起与激活取消：
cargo run -p devtools-translate --example activation_smoke
cargo run -p devtools-translate --example adapter_smoke
# 可联网的桌面会话中手动验证真实站点：
cargo run -p devtools-translate --example live_fill_smoke
```

完整工作区自动测试结果为 359 项通过、35 项跳过、0 项失败；M2 网站设置及空列表禁用状态的离屏 UI 检查另行通过，新增用例覆盖模板编码与持久化、脚本二次确认、后台标签隔离、导航及关闭开关时取消任务，以及快捷键取词后恢复剪贴板、无选区 / 文件 / 空白文本不误带入旧内容。本轮补充聚焦切换、真实原生同步布局、登录期间切标签、相同文本新版本、加载中切回标签保持请求，以及清缓存与闲置回收的回归检查。自动测试覆盖引擎 URL 编码、配置修复、IPC 校验、选区版本、请求 / 窗口代际、懒加载、复制兜底、隐藏回收、跨模块清理互斥、宿主私有剪贴板以及退出时独立配置保存。macOS 私有剪贴板、图标和 GPU 的既有测试需要在正常桌面权限环境运行。

在 macOS 26.6.2 上运行真实 `native_smoke`，使用临时数据目录、内存剪贴板和现有 eframe 事件循环，已通过：

- 本地顶栏 Ready IPC 回流、微软与有道两个实际 WebView 的创建与切换。
- 连续改变原生窗口尺寸，在 ROOT 尚未消费 GeometryChanged 时直接检查顶栏、活动与隐藏网页的实际边界已更新。
- 检查内容视图覆盖原生标题栏、不保留第二行标题；红黄绿按钮以及顶部标签和操作按钮的原生命中测试通过，双方互不遮挡。
- 原文复制兜底、隐藏后销毁、重新打开得到新窗口代际。
- 关闭当前标签释放其 WebView，重复关闭不重新开启；仅剩一页时直接发送关闭 IPC 也无法移除最后一个标签。
- 清缓存期间禁用并重建模块，新实例无法创建窗口。
- 缓存清理、全部数据重置、所有 egui 窗口隐藏时的完成回流，以及正常退出。

冒烟检查验证本地回流和生命周期，不代表第三方页面网络加载成功或账号操作通过。可视 UI 自动化未能连接隔离测试包，没有据此认定视觉、输入法或登录验收完成。

macOS `activation_smoke` 使用与宿主相同的 Accessory 启动策略及 Dock 显隐切换，延迟模拟首次唤起；在根视口隐藏时验证窗口真实可见、应用活跃和键盘焦点，同时覆盖再次打开、唤起后立即关闭及回收后重建。测试只安排阶段截止检查，不用高频刷新代替产品的激活调度。

M2 的 `adapter_smoke` 使用本地 HTTP 页面在真实 WKWebView 中验证 textarea / contenteditable、React 原生 setter 与 input 事件、SPA 延迟挂载、隐藏节点规避、长度限制、用户改写后的确认失败、登录页拒绝、跨来源拒绝，以及精简样式的添加与移除。

2026-12-12 的 `live_fill_smoke` 已验证有道、腾讯、搜狗当前线上页面的填词及二次确认，均通过。选择器核对自三家公开前端资源：有道传统页 `#js_fanyi_input` 与 AI 页 `.prompt-question-normal[contenteditable]`、腾讯 `.content-input.input-left textarea`、搜狗 `textarea#trans-input`。此项只证明固定样例能带入当前输入框，不代表所有语言、长度、登录态或最终翻译结果通过；站点变更后仍可能退回复制兜底。

Windows 首轮仅完成 MSVC 目标类型检查。2026-12-12 在 Windows 实机复现并修复顶栏导航被拦截的问题后，翻译模块的 36 项测试及真实 `native_smoke` 均通过，覆盖顶栏 Ready IPC、标签切换与关闭、复制原文、隐藏回收和窗口重建、缓存清理及全部网页数据重置。桌面可访问性检查确认标签、设置、置顶及最小化 / 最大化 / 关闭按钮已出现。当前标题栏回归检查验证 HTML 按钮区域完整覆盖右侧、顶部客户区无额外内缩、顶部缩放命中，以及最大化工作区边界、还原和最小化。另在真实桌面检查浅色 / 深色完整窗口画面，并点击 HTML 最大化、还原和关闭按钮，确认顶部无异色横条且窗口按钮可见；测试环境外站 DNS 不可用，本次验证不代表真实站点的网络和登录流程通过。

引入后的锁文件新增 88 个包版本、移除 40 个包版本，其中包含 Linux / Android 平台依赖变化。既有 `objc2`、`objc2-app-kit`、`objc2-foundation`、`windows 0.62.2`、`windows-core 0.62.2` 版本集合保持不变。新增 `windows-sys 0.45.0` 来自 wry 的 Android JNI 依赖，不进入 macOS / Windows 翻译模块的正常依赖树。

关闭 `tray-icon` 的默认 Linux GTK 特性，解决其 GTK 0.18 与 wry GTK 0.19 的 Cargo `links = gtk-3` 解析冲突；项目目前仅支持 macOS / Windows，两端托盘仍使用原来的实现。

待专项验收：输入法候选框与完整编辑快捷键、登录态跨重启、OAuth、文档上传 / 下载、系统代理、Windows Runtime 缺失、高 DPI 与多屏拖动、搜索与翻译窗口并存的 Dock 行为、完整进程树内存和退出残留、release 编译时间与安装包体积增量。

API 依据：[wry 0.58.2 WebViewBuilder](https://docs.rs/wry/0.58.2/wry/struct.WebViewBuilder.html)、[WebView::set_bounds](https://docs.rs/wry/0.58.2/wry/struct.WebView.html#method.set_bounds)、[Windows 前台窗口规则](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setforegroundwindow)、[NSApplication.activate()](https://developer.apple.com/documentation/appkit/nsapplication/activate())（激活是请求，不能当成同步完成）。
