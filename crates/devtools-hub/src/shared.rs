//! UI 线程、监听线程、热键与菜单栏回调之间共享的状态。

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use devtools_clipboard::CaptureRules;

use crate::platform::panel::Placement;
use crate::settings::Settings;
use crate::update::UpdateState;

/// FIXME: 临时调试：退出链路打点（release 是 GUI 子系统没有控制台，tracing 看不见），
/// 写入临时目录 `devtools-hub-quit-debug.log`，定位退出卡死后删除。
pub fn quit_trace(msg: &str) {
    use std::io::Write as _;
    let path = std::env::temp_dir().join("devtools-hub-quit-debug.log");
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let _ = writeln!(file, "{now} {msg}");
    }
}

/// 打开搜索页的来源（决定预填内容与是否按字面短语搜索，见 devtools-search 的 SearchOptions）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchEntry {
    /// 热键 / 托盘菜单：打开上次的页面状态。
    Hotkey,
    /// 快捷面板选中的文本：按字面短语搜索。
    Text(String),
    /// 快捷面板选中的路径：作为范围或取文件所在目录。
    Paths(Vec<String>),
}

/// 从热键、菜单栏发往 UI 的事件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppEvent {
    /// 面板刚刚显示：重置搜索、刷新列表、聚焦搜索框。
    PanelShown,
    /// 需要在主线程显示/切换面板（回调不在主线程时的兜底）。
    TogglePanel,
    OpenSettings,
    OpenTranslateSettings,
    /// 从托盘直接打开工具，不读取或复用中键面板上次的选中内容。
    OpenTool(crate::tools::QuickAction),
    PauseChanged,
    /// 在其他应用中按下了鼠标中键：读取选中内容并弹出快捷面板。
    MiddleClick,
    /// 检查更新的状态变了：刷新托盘菜单与面板上的新版本提示。
    UpdateChanged,
    /// 点击了托盘菜单的“发现新版本”：设置页滚动到底部的更新信息。
    RevealUpdate,
    /// 在面板的原生右键菜单里选中了一项，值是菜单项 id。
    MenuCommand(String),
    /// 截屏（快捷键、菜单栏菜单）。
    Snip,
    /// 后台截屏完成（成功或失败），结果在界面持有的通道里。
    SnipCaptured,
    /// 原生截屏遮罩会话结束，结果在 `Shared::take_snip_finished` 中。
    SnipFinished,
    /// 把剪贴板里的图片贴到屏幕上。
    PinClipboard,
    /// 关闭所有贴图（菜单栏菜单）。
    ClosePins,
    /// 贴图窗口请求界面执行的操作，第一项是贴图的编号。
    Pin(u64, PinRequest),
    /// 后台的文字识别完成（成功或失败），结果在界面持有的通道里。
    OcrDone,
    /// 诊断信息已复制到剪贴板。
    DiagnosticsCopied,
    /// 收起当前窗口（热键、托盘点击、失焦逻辑都走事件，§4.4 不再直接 hide）。
    HidePanel,
    /// 打开 / 切换到文件搜索页。
    ShowSearch(SearchEntry),
    ShowTranslate(Option<String>),
    /// 翻译快捷键：保持原应用焦点，读取选区后再前置翻译窗。
    TranslateHotkey,
    Translate(devtools_translate::TranslateEvent),
    /// 退出应用：托盘、更新重启和系统会话结束统一走清理流程。
    Quit,
}

/// 贴图窗口自己做不了、交给界面执行的操作（需要剪贴板、对话框或弹出菜单）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PinRequest {
    /// 弹出右键菜单。
    Menu,
    Copy,
    /// 复制贴图中拖选的文字（照常进入剪贴板历史）。
    CopyText(String),
    Save,
    /// 编辑标注：在贴图上重新打开截屏遮罩和标注工具栏。
    Edit,
    /// 提取贴图里的文字。
    Ocr,
}

/// 监听线程需要的配置快照。
#[derive(Clone, Debug)]
pub struct MonitorConfig {
    pub rules: CaptureRules,
    pub retention_ms: Option<i64>,
    pub max_items: Option<usize>,
}

/// 跨线程共享的状态：简单的开关用原子变量，其余用互斥锁保护。
pub struct Shared {
    /// 暂停记录。
    pub paused: AtomicBool,
    /// 监听线程检查剪贴板的间隔（毫秒）。
    pub poll_interval_ms: AtomicU64,
    /// 本应用自己写剪贴板时产生的 changeCount，监听线程遇到它直接跳过。
    pub ignore_change_count: AtomicIsize,
    /// 本应用正在写剪贴板（Windows 上写入过程中序号会多次变化），监听线程暂停读取。
    pub writing: AtomicBool,
    /// 每记录一条就加一，UI 据此判断是否需要刷新列表。
    pub revision: AtomicU64,
    /// 所有退出入口共用的停止信号、任务回收与完成通知。
    pub shutdown: Arc<crate::shutdown::Shutdown>,
    /// 鼠标中键快捷面板是否开启（监听线程据此决定是否拦截中键）。
    pub middle_click: AtomicBool,
    /// 是否定时检查更新（检查更新线程据此决定是否检查）。
    pub auto_check_updates: AtomicBool,
    /// UI 线程已消费 `AppEvent::Quit`（托盘退出看门狗据此判断是否需要强杀）。
    pub quit_consumed: AtomicBool,
    config: Mutex<MonitorConfig>,
    placement: Mutex<Placement>,
    /// 剪贴板面板的大小（逻辑像素）。窗口也用作快捷面板和 JSON 编辑器，
    /// 快捷键和托盘弹出面板时据此恢复大小。
    panel_size: Mutex<[f32; 2]>,
    settings_size: Mutex<[f32; 2]>,
    update: Mutex<UpdateState>,
    events: Mutex<VecDeque<AppEvent>>,
    snip_finished: Mutex<Option<(crate::platform::snip_host::SnipOutcome, Option<(u64, bool)>)>>,
    ctx: OnceLock<egui::Context>,
}

impl Shared {
    /// 按启动时的设置创建。
    pub fn new(settings: &Settings) -> Arc<Self> {
        Arc::new(Self {
            paused: AtomicBool::new(settings.paused),
            poll_interval_ms: AtomicU64::new(settings.poll_interval_ms),
            ignore_change_count: AtomicIsize::new(-1),
            writing: AtomicBool::new(false),
            revision: AtomicU64::new(0),
            shutdown: Arc::default(),
            middle_click: AtomicBool::new(settings.middle_click),
            auto_check_updates: AtomicBool::new(settings.auto_check_updates),
            quit_consumed: AtomicBool::new(false),
            config: Mutex::new(MonitorConfig {
                rules: settings.rules.clone(),
                retention_ms: settings.retention.millis(),
                max_items: settings.max_items(),
            }),
            placement: Mutex::new(settings.placement),
            panel_size: Mutex::new(settings.panel_size()),
            settings_size: Mutex::new(settings.settings_window_size()),
            update: Mutex::new(UpdateState::default()),
            events: Mutex::new(VecDeque::new()),
            snip_finished: Mutex::new(None),
            ctx: OnceLock::new(),
        })
    }

    /// 设置变化后同步给其他线程。
    pub fn apply_settings(&self, settings: &Settings) {
        self.paused.store(settings.paused, Ordering::Relaxed);
        self.poll_interval_ms
            .store(settings.poll_interval_ms, Ordering::Relaxed);
        *self.config.lock().unwrap() = MonitorConfig {
            rules: settings.rules.clone(),
            retention_ms: settings.retention.millis(),
            max_items: settings.max_items(),
        };
        *self.placement.lock().unwrap() = settings.placement;
        *self.panel_size.lock().unwrap() = settings.panel_size();
        *self.settings_size.lock().unwrap() = settings.settings_window_size();
        self.middle_click
            .store(settings.middle_click, Ordering::Relaxed);
        self.auto_check_updates
            .store(settings.auto_check_updates, Ordering::Relaxed);
    }

    /// 监听线程当前使用的过滤规则与清理条件。
    pub fn config(&self) -> MonitorConfig {
        self.config.lock().unwrap().clone()
    }

    /// 快捷键唤起面板时的位置。
    pub fn placement(&self) -> Placement {
        *self.placement.lock().unwrap()
    }

    pub fn panel_size(&self) -> [f32; 2] {
        *self.panel_size.lock().unwrap()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn settings_size(&self) -> [f32; 2] {
        *self.settings_size.lock().unwrap()
    }

    /// 检查更新与安装状态的快照。
    pub fn update_state(&self) -> UpdateState {
        self.update.lock().unwrap().clone()
    }

    /// 修改检查更新的状态，并通知 UI 刷新提示。
    pub fn modify_update<R>(&self, modify: impl FnOnce(&mut UpdateState) -> R) -> R {
        let result = modify(&mut self.update.lock().unwrap());
        self.post(AppEvent::UpdateChanged);
        result
    }

    /// 记下 egui 的上下文，后台线程用它唤醒 UI。
    pub fn set_ctx(&self, ctx: egui::Context) {
        let _ = self.ctx.set(ctx);
    }

    /// 让 UI 线程尽快重绘一帧（处理事件、刷新列表）。
    pub fn request_repaint(&self) {
        if let Some(ctx) = self.ctx.get() {
            // 事件都由主界面处理：在贴图、截屏遮罩的回调里调用时，`request_repaint()` 只会重绘那个窗口，
            // 主界面要等别的事件才运行（贴图的右键菜单就会迟迟不弹出），所以总是指明主界面。
            ctx.request_repaint_of(egui::ViewportId::ROOT);
        }
    }

    /// 给 UI 线程发事件，并唤醒它。
    pub fn post(&self, event: AppEvent) {
        if event == AppEvent::Quit {
            self.request_exit(false);
            return;
        }
        if self.shutdown.requested() {
            return;
        }
        self.events.lock().unwrap().push_back(event);
        self.request_repaint();
    }

    /// 退出后不再接收新工作；看门狗覆盖 UI 未响应和收尾被系统调用卡住两种情况。
    pub fn request_exit(&self, system_session: bool) {
        if !self.shutdown.request(system_session) {
            return;
        }
        self.middle_click.store(false, Ordering::Release);
        self.auto_check_updates.store(false, Ordering::Release);
        let mut events = self.events.lock().unwrap_or_else(|p| p.into_inner());
        events.clear();
        events.push_back(AppEvent::Quit);
        drop(events);
        self.request_repaint();
        // 单元测试只验证状态机，不允许测试失败时的看门狗终止整个测试进程。
        #[cfg(not(test))]
        {
            let shutdown = self.shutdown.clone();
            std::thread::spawn(move || {
                if !shutdown.wait_exited(crate::shutdown::EXIT_WATCHDOG) {
                    tracing::error!("退出清理或事件循环结束超时，结束进程");
                    std::process::exit(0);
                }
            });
        }
    }

    /// 取出所有待处理的事件（UI 线程每帧调用）。
    pub fn drain_events(&self) -> Vec<AppEvent> {
        self.events.lock().unwrap().drain(..).collect()
    }

    /// 推送原生截屏遮罩的最终结果，并唤醒 UI 线程处理。
    /// `edit_pin` 为 `Some((pin_id, has_marks))` 表示本次为编辑贴图模式。
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn post_snip_finished(
        &self,
        outcome: crate::platform::snip_host::SnipOutcome,
        edit_pin: Option<(u64, bool)>,
    ) {
        if let Ok(mut slot) = self.snip_finished.lock() {
            *slot = Some((outcome, edit_pin));
        }
        self.post(AppEvent::SnipFinished);
    }

    /// 取出原生截屏遮罩回传的结果。
    pub fn take_snip_finished(
        &self,
    ) -> Option<(crate::platform::snip_host::SnipOutcome, Option<(u64, bool)>)> {
        self.snip_finished.lock().ok().and_then(|mut s| s.take())
    }

    /// 由本应用写剪贴板：写入期间监听线程暂停，写完登记最终的序号让它跳过。
    pub fn write_pasteboard(&self, write: impl FnOnce() -> isize) {
        self.writing.store(true, Ordering::SeqCst);
        let count = write();
        self.ignore_change_count.store(count, Ordering::SeqCst);
        self.writing.store(false, Ordering::SeqCst);
    }

    /// 记录了新内容：修订号加一，通知 UI 刷新列表。
    pub fn bump_revision(&self) {
        self.revision.fetch_add(1, Ordering::Relaxed);
        self.request_repaint();
    }
}
