//! Windows 原生贴图窗口：单常驻 Win32 窗口线程 + 分层窗口（`WS_EX_LAYERED` + `UpdateLayeredWindow`）。
//!
//! 关键设计约束（见 `docs/截图与贴图渐进原生化方案.md`）：
//! - 所有原生贴图共用 **1 个常驻 Win32 消息线程**，通过自定义消息与主线程通信，退出时发送 `WM_QUIT` 回收；
//! - 窗口样式为 `WS_POPUP` + `WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW`，**不加 `WS_EX_NOACTIVATE`**，
//!   以保留键盘快捷键与 `menu::popup_owned` 所需的前台/消息亲和性；创建时使用 `SW_SHOWNOACTIVATE` 避免抢焦点；
//! - 通过 `BLENDFUNCTION.SourceConstantAlpha` 原生支持不透明度调整，且零重绘开销；
//! - 悬停 250ms 后自动后台 OCR（与 macOS 原生贴图、`ui::pin` 保持一致），支持直接拖选高亮文字并 `Ctrl+C` 复制；
//! - 右键菜单在贴图所在 Win32 线程内直接调用 `menu::popup_owned(hwnd, ...)`，业务动作再经 `AppEvent` 发回主线程。

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::{mpsc, Arc, Mutex, Once};
use std::thread;
use std::time::{Duration, Instant};

use egui::Pos2;
use image::RgbaImage;
use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW, GdiFlush,
    GetDC, ReleaseDC, ScreenToClient, SelectObject, SetBkMode, SetBrushOrgEx, SetStretchBltMode,
    SetTextColor, StretchBlt, AC_SRC_ALPHA, AC_SRC_OVER, ANTIALIASED_QUALITY, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH,
    DIB_RGB_COLORS, DT_CALCRECT, DT_CENTER, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, FF_DONTCARE,
    FW_NORMAL, HALFTONE, HFONT, OUT_DEFAULT_PRECIS, SRCCOPY, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ADD,
    VK_CONTROL, VK_ESCAPE, VK_NUMPAD0, VK_OEM_MINUS, VK_OEM_PLUS, VK_SHIFT, VK_SPACE, VK_SUBTRACT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos,
    GetForegroundWindow, GetMessageW, GetWindowLongPtrW, GetWindowRect, KillTimer, LoadCursorW,
    PostMessageW, PostQuitMessage, RegisterClassExW, SetCursor, SetForegroundWindow, SetTimer,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, UpdateLayeredWindow,
    GWLP_USERDATA, HTCLIENT, HWND_MESSAGE, HWND_NOTOPMOST, HWND_TOPMOST, IDC_ARROW, IDC_IBEAM, MSG,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA,
    WM_ACTIVATE, WM_APP, WM_CHAR, WM_CLOSE, WM_DESTROY, WM_KEYDOWN, WM_LBUTTONDBLCLK,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONUP, WM_SETCURSOR,
    WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use super::menu;
use super::wide;
use crate::platform::drawn_menu::{Colors, Node};
use crate::platform::snip_host::{self, PinAction, PinCreate, ScreenRect};
use crate::shared::{AppEvent, PinRequest, Shared};
use crate::snip::{self, ocr};
use crate::ui::native_menu::Entry;

const CLASS: &str = "DevToolsHubNativePin";
const MSG_CLASS: &str = "DevToolsHubNativePinDispatcher";
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_PIN_CMD: u32 = WM_APP + 10;
const WM_PIN_SHUTDOWN: u32 = WM_APP + 11;
const TIMER_TIP: usize = 1;
const TIMER_OCR: usize = 2;

const MIN_ZOOM: f32 = 0.05;
const MAX_ZOOM: f32 = 8.0;
const MIN_SIDE: f64 = 16.0;
const ZOOM_STEP: f32 = 1.1;
const OPACITY_STEP: f32 = 0.1;
const TIP_DURATION: Duration = Duration::from_millis(1100);
const OCR_HOVER_DELAY_MS: u32 = 250;
const ACCENT_RGB: [u8; 3] = [0x30, 0x7b, 0xf6];
/// 未悬停/未聚焦时的细微 1px 静态边框透明度，让原位贴图在深浅背景上都能清晰辨认。
const IDLE_BORDER_ALPHA: u8 = 128;

/// 贴图后台文字识别状态。
enum PinOcr {
    Idle,
    Running { gen: u64 },
    Ready(Vec<ocr::Line>),
    Failed,
}

/// 主线程或后台 OCR 线程发给常驻贴图线程的指令。
enum Cmd {
    Create {
        spec: PinCreate,
        shared: Arc<Shared>,
        mirror: Arc<Mutex<PinMirror>>,
    },
    ReplaceImage {
        id: u64,
        image: RgbaImage,
        size: [f64; 2],
    },
    Apply {
        id: u64,
        action: PinAction,
    },
    Tip {
        id: u64,
        text: String,
    },
    PopupMenu {
        id: u64,
        nodes: Vec<Node>,
        colors: Colors,
        actions: Vec<PinAction>,
    },
    OcrReady {
        id: u64,
        gen: u64,
        result: anyhow::Result<Vec<ocr::Line>>,
    },
    Close {
        id: u64,
    },
}

/// 与主线程同步的轻量镜像状态（避免跨线程读窗口或持锁阻塞消息循环）。
struct PinMirror {
    image: Arc<RgbaImage>,
    frame: ScreenRect,
    zoom: f32,
    opacity: f32,
    topmost: bool,
    shadow: bool,
    closed: bool,
}

/// 主线程持有的原生贴图句柄。
pub struct NativePin {
    pub id: u64,
    mirror: Arc<Mutex<PinMirror>>,
}

struct PinThread {
    /// 贴图线程内的隐藏消息窗口（`HWND_MESSAGE`）：相比 `PostThreadMessageW`，
    /// 既保证线程消息队列在首次调用前已创建，又不会在右键菜单等嵌套模态循环中被系统丢弃。
    msg_hwnd: isize,
    sender: mpsc::Sender<Cmd>,
}

static PIN_THREAD: Mutex<Option<PinThread>> = Mutex::new(None);
static REGISTER_ONCE: Once = Once::new();

fn ensure_thread() -> Option<(HWND, mpsc::Sender<Cmd>)> {
    let mut guard = PIN_THREAD.lock().ok()?;
    if let Some(t) = guard.as_ref() {
        return Some((t.msg_hwnd as HWND, t.sender.clone()));
    }
    let (cmd_tx, cmd_rx) = mpsc::channel::<Cmd>();
    let (ready_tx, ready_rx) = mpsc::channel::<Option<isize>>();
    let spawned = thread::Builder::new()
        .name("win32-native-pins".into())
        .spawn(move || {
            register_class();
            let msg_class = wide(MSG_CLASS);
            let msg_hwnd = unsafe {
                CreateWindowExW(
                    0,
                    msg_class.as_ptr(),
                    null(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    null_mut(),
                    GetModuleHandleW(null()),
                    null(),
                )
            };
            if msg_hwnd.is_null() {
                let _ = ready_tx.send(None);
                return;
            }
            // 将接收端挂到消息窗口的 thread_local，确保即使在右键菜单模态循环中也能安全处理队列。
            CMD_RX.with(|slot| *slot.borrow_mut() = Some(cmd_rx));
            let _ = ready_tx.send(Some(msg_hwnd as isize));
            run_thread(msg_hwnd);
        });
    if spawned.is_err() {
        return None;
    }
    let msg_hwnd = ready_rx.recv().ok()??;
    *guard = Some(PinThread {
        msg_hwnd,
        sender: cmd_tx.clone(),
    });
    Some((msg_hwnd as HWND, cmd_tx))
}

fn send_cmd(cmd: Cmd) -> bool {
    let Some((msg_hwnd, tx)) = ensure_thread() else {
        return false;
    };
    if tx.send(cmd).is_err() {
        return false;
    }
    // SAFETY: 投递给本进程贴图线程的 HWND_MESSAGE 窗口。
    unsafe { PostMessageW(msg_hwnd, WM_PIN_CMD, 0, 0) != 0 }
}

/// 应用退出时终止常驻贴图线程。
#[allow(dead_code)]
pub fn shutdown_thread() {
    if let Ok(mut guard) = PIN_THREAD.lock() {
        if let Some(t) = guard.take() {
            unsafe {
                let _ = PostMessageW(t.msg_hwnd as HWND, WM_PIN_SHUTDOWN, 0, 0);
            }
        }
    }
}

impl NativePin {
    pub fn new(spec: PinCreate, shared: Arc<Shared>) -> Option<Self> {
        let id = spec.id;
        let mirror = Arc::new(Mutex::new(PinMirror {
            image: Arc::new(spec.image.clone()),
            frame: spec.frame,
            zoom: spec.zoom,
            opacity: 1.0,
            topmost: true,
            shadow: false,
            closed: false,
        }));
        if !send_cmd(Cmd::Create {
            spec,
            shared,
            mirror: mirror.clone(),
        }) {
            return None;
        }
        Some(Self { id, mirror })
    }

    pub fn tick(&self, _ctx: &egui::Context) {}

    pub fn is_closed(&self) -> bool {
        self.mirror.lock().is_ok_and(|m| m.closed)
    }

    pub fn image(&self) -> Arc<RgbaImage> {
        self.mirror
            .lock()
            .map(|m| m.image.clone())
            .unwrap_or_else(|_| Arc::new(RgbaImage::new(1, 1)))
    }

    pub fn screen_rect(&self) -> Option<ScreenRect> {
        self.mirror.lock().ok().map(|m| m.frame)
    }

    pub fn replace_image(&self, image: RgbaImage, size: [f64; 2]) {
        if let Ok(mut m) = self.mirror.lock() {
            m.image = Arc::new(image.clone());
            m.frame.width = size[0];
            m.frame.height = size[1];
            m.zoom = 1.0;
        }
        let _ = send_cmd(Cmd::ReplaceImage {
            id: self.id,
            image,
            size,
        });
    }

    pub fn tip(&self, _ctx: &egui::Context, text: &str) {
        let _ = send_cmd(Cmd::Tip {
            id: self.id,
            text: text.to_owned(),
        });
    }

    pub fn apply(&self, action: PinAction) {
        if matches!(action, PinAction::Close) {
            if let Ok(mut m) = self.mirror.lock() {
                m.closed = true;
            }
        }
        let _ = send_cmd(Cmd::Apply {
            id: self.id,
            action,
        });
    }

    pub fn menu_entries(&self) -> Vec<Entry<PinAction>> {
        let m = self.mirror.lock().unwrap();
        let zoom = (m.zoom * 100.0).round() as u16;
        let opacity = (m.opacity * 100.0).round() as u8;
        snip_host::pin_menu_entries(zoom, opacity, m.topmost, m.shadow, true)
    }

    /// 在贴图所属 Win32 线程内弹出自绘右键菜单（避免跨线程消息亲和性问题）。
    pub fn popup_menu_async(&self, nodes: Vec<Node>, colors: Colors, actions: Vec<PinAction>) {
        let _ = send_cmd(Cmd::PopupMenu {
            id: self.id,
            nodes,
            colors,
            actions,
        });
    }

    pub fn shutdown(&self) {
        if let Ok(mut m) = self.mirror.lock() {
            m.closed = true;
        }
        let _ = send_cmd(Cmd::Close { id: self.id });
    }
}

struct WindowState {
    id: u64,
    hwnd: HWND,
    shared: Arc<Shared>,
    mirror: Arc<Mutex<PinMirror>>,
    image: Arc<RgbaImage>,
    /// 预先转好并贴好白底（若有透明像素）的 32 位 BGRA 原图缓冲，缩放/重绘时免去每帧重复转换。
    source_bgra: Vec<u8>,
    base: [f64; 2],
    zoom: f32,
    opacity: f32,
    topmost: bool,
    hovered: bool,
    dragging: bool,
    drag_offset: POINT,
    ocr: PinOcr,
    ocr_gen: u64,
    text_sel: Option<ocr::Selection>,
    text_dragging: bool,
    tip: Option<(String, Instant)>,
    closed: bool,
}

thread_local! {
    static WINDOWS: RefCell<HashMap<u64, HWND>> = RefCell::new(HashMap::new());
    static CMD_RX: RefCell<Option<mpsc::Receiver<Cmd>>> = const { RefCell::new(None) };
}

fn drain_cmds() {
    loop {
        let next = CMD_RX.with(|slot| {
            slot.borrow()
                .as_ref()
                .and_then(|rx| rx.try_recv().ok())
        });
        let Some(cmd) = next else {
            break;
        };
        handle_cmd(cmd);
    }
}

fn run_thread(msg_hwnd: HWND) {
    // 进入循环前先消费一次已排队指令，彻底杜绝首条消息竞态。
    drain_cmds();
    let mut msg: MSG = unsafe { zeroed() };
    loop {
        let ret = unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) };
        if ret <= 0 {
            break;
        }
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    CMD_RX.with(|slot| *slot.borrow_mut() = None);
    // 退出时销毁仍存活的贴图窗口与消息分发窗口。
    let hwnds: Vec<HWND> = WINDOWS.with(|w| w.borrow_mut().drain().map(|(_, h)| h).collect());
    for hwnd in hwnds {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
    unsafe {
        let _ = DestroyWindow(msg_hwnd);
    }
}

unsafe extern "system" fn msg_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PIN_CMD => {
            drain_cmds();
            0
        }
        WM_PIN_SHUTDOWN => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn handle_cmd(cmd: Cmd) {
    match cmd {
        Cmd::Create {
            spec,
            shared,
            mirror,
        } => create_window(spec, shared, mirror),
        Cmd::ReplaceImage { id, image, size } => with_state(id, |st| {
            st.source_bgra = rgba_to_opaque_bgra(&image);
            st.image = Arc::new(image);
            st.base = size;
            st.zoom = 1.0;
            reset_ocr(st);
            resize_to_zoom(st, None);
        }),
        Cmd::Apply { id, action } => with_state(id, |st| apply_action(st, action)),
        Cmd::Tip { id, text } => with_state(id, |st| {
            set_tip(st, text);
            render(st);
        }),
        Cmd::PopupMenu {
            id,
            nodes,
            colors,
            actions,
        } => {
            let Some(hwnd) = WINDOWS.with(|w| w.borrow().get(&id).copied()) else {
                return;
            };
            if let Some(index) = menu::popup_owned(hwnd, &nodes, &colors) {
                if let Some(&action) = actions.get(index) {
                    with_state(id, |st| match action {
                        PinAction::Copy => st.shared.post(AppEvent::Pin(st.id, PinRequest::Copy)),
                        PinAction::Save => st.shared.post(AppEvent::Pin(st.id, PinRequest::Save)),
                        PinAction::Edit => st.shared.post(AppEvent::Pin(st.id, PinRequest::Edit)),
                        PinAction::Ocr => st.shared.post(AppEvent::Pin(st.id, PinRequest::Ocr)),
                        PinAction::CloseAll => st.shared.post(AppEvent::ClosePins),
                        other => apply_action(st, other),
                    });
                }
            }
        }
        Cmd::OcrReady { id, gen, result } => with_state(id, |st| {
            if matches!(st.ocr, PinOcr::Running { gen: g } if g == gen) && st.ocr_gen == gen {
                st.ocr = match result {
                    Ok(lines) => PinOcr::Ready(lines),
                    Err(err) => {
                        tracing::debug!("Windows 原生贴图 OCR 失败：{err:#}");
                        PinOcr::Failed
                    }
                };
            }
        }),
        Cmd::Close { id } => {
            if let Some(hwnd) = WINDOWS.with(|w| w.borrow_mut().remove(&id)) {
                unsafe {
                    KillTimer(hwnd, TIMER_TIP);
                    KillTimer(hwnd, TIMER_OCR);
                    ShowWindow(hwnd, SW_HIDE);
                    DestroyWindow(hwnd);
                }
            }
        }
    }
}

fn create_window(spec: PinCreate, shared: Arc<Shared>, mirror: Arc<Mutex<PinMirror>>) {
    let class = wide(CLASS);
    let title = wide(&format!("DevTools Hub 原生贴图 {}", spec.id));
    let x = spec.frame.x.round() as i32;
    let y = spec.frame.y.round() as i32;
    let w = spec.frame.width.round().max(MIN_SIDE) as i32;
    let h = spec.frame.height.round().max(MIN_SIDE) as i32;
    let source_bgra = rgba_to_opaque_bgra(&spec.image);
    let state = Box::new(WindowState {
        id: spec.id,
        hwnd: null_mut(),
        shared,
        mirror,
        image: Arc::new(spec.image),
        source_bgra,
        base: spec.base_size,
        zoom: spec.zoom,
        opacity: 1.0,
        topmost: true,
        hovered: false,
        dragging: false,
        drag_offset: POINT { x: 0, y: 0 },
        ocr: PinOcr::Idle,
        ocr_gen: 0,
        text_sel: None,
        text_dragging: false,
        tip: None,
        closed: false,
    });
    let raw = Box::into_raw(state);
    // SAFETY: 窗口样式不包含 WS_EX_NOACTIVATE，初始用 SW_SHOWNOACTIVATE 不抢前台。
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            x,
            y,
            w,
            h,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            raw.cast(),
        )
    };
    if hwnd.is_null() {
        unsafe {
            drop(Box::from_raw(raw));
        }
        return;
    }
    unsafe {
        (*raw).hwnd = hwnd;
        render_at(&mut *raw, x, y, w, h);
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
    WINDOWS.with(|m| m.borrow_mut().insert(spec.id, hwnd));
}

fn with_state(id: u64, f: impl FnOnce(&mut WindowState)) {
    let Some(hwnd) = WINDOWS.with(|w| w.borrow().get(&id).copied()) else {
        return;
    };
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState };
    if ptr.is_null() {
        return;
    }
    unsafe { f(&mut *ptr) };
}

fn reset_ocr(st: &mut WindowState) {
    st.ocr_gen = st.ocr_gen.wrapping_add(1);
    st.ocr = PinOcr::Idle;
    st.text_sel = None;
    st.text_dragging = false;
    unsafe {
        KillTimer(st.hwnd, TIMER_OCR);
    }
}

fn start_ocr(st: &mut WindowState) {
    if !matches!(st.ocr, PinOcr::Idle) || st.dragging || st.text_dragging {
        return;
    }
    let id = st.id;
    let gen = st.ocr_gen;
    let image = st.image.clone();
    st.ocr = PinOcr::Running { gen };
    let spawned = thread::Builder::new()
        .name("win32-pin-ocr".into())
        .spawn(move || {
            #[cfg(windows)]
            let result = crate::platform::ocr::recognize(&image);
            #[cfg(not(windows))]
            let result: anyhow::Result<Vec<ocr::Line>> = {
                let _ = image;
                Err(anyhow::anyhow!("非 Windows 平台不支持"))
            };
            let _ = send_cmd(Cmd::OcrReady { id, gen, result });
        });
    if spawned.is_err() {
        st.ocr = PinOcr::Failed;
    }
}

fn window_size(hwnd: HWND) -> Option<(i32, i32)> {
    let mut rc: RECT = unsafe { zeroed() };
    if unsafe { GetWindowRect(hwnd, &mut rc) } == 0 {
        return None;
    }
    Some(((rc.right - rc.left).max(1), (rc.bottom - rc.top).max(1)))
}

fn caret_at_client(st: &WindowState, client_pt: POINT) -> Option<(usize, usize)> {
    let PinOcr::Ready(lines) = &st.ocr else {
        return None;
    };
    let (width, _) = window_size(st.hwnd)?;
    if st.image.width() == 0 {
        return None;
    }
    let scale = width as f32 / st.image.width() as f32;
    ocr::caret_at(
        lines,
        Pos2::ZERO,
        scale,
        Pos2::new(client_pt.x as f32, client_pt.y as f32),
    )
}

fn selected_text(st: &WindowState) -> Option<String> {
    let sel = st.text_sel.filter(|s| !s.is_empty())?;
    let PinOcr::Ready(lines) = &st.ocr else {
        return None;
    };
    let text = ocr::selected_text(lines, sel);
    (!text.is_empty()).then_some(text)
}

fn apply_action(st: &mut WindowState, action: PinAction) {
    match action {
        PinAction::Rotate(clockwise) => {
            let rotated = snip::rotate(&st.image, clockwise);
            st.source_bgra = rgba_to_opaque_bgra(&rotated);
            st.image = Arc::new(rotated);
            st.base = [st.base[1], st.base[0]];
            reset_ocr(st);
            resize_to_zoom(st, None);
        }
        PinAction::Flip(horizontal) => {
            let flipped = snip::flip(&st.image, horizontal);
            st.source_bgra = rgba_to_opaque_bgra(&flipped);
            st.image = Arc::new(flipped);
            reset_ocr(st);
            render(st);
        }
        PinAction::Zoom(percent) => {
            set_zoom(st, f32::from(percent) / 100.0, None);
        }
        PinAction::Opacity(percent) => {
            st.opacity = f32::from(percent) / 100.0;
            set_tip(st, format!("不透明度 {percent}%"));
            render(st);
        }
        PinAction::ToggleTopmost => {
            st.topmost = !st.topmost;
            unsafe {
                SetWindowPos(
                    st.hwnd,
                    if st.topmost {
                        HWND_TOPMOST
                    } else {
                        HWND_NOTOPMOST
                    },
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
            set_tip(
                st,
                if st.topmost { "已置顶" } else { "已取消置顶" }.into(),
            );
            render(st);
        }
        PinAction::Close => {
            st.closed = true;
            sync_mirror(st);
            WINDOWS.with(|w| w.borrow_mut().remove(&st.id));
            let shared = st.shared.clone();
            unsafe {
                KillTimer(st.hwnd, TIMER_TIP);
                KillTimer(st.hwnd, TIMER_OCR);
                ShowWindow(st.hwnd, SW_HIDE);
                DestroyWindow(st.hwnd);
            }
            shared.request_repaint();
            return;
        }
        PinAction::ToggleShadow
        | PinAction::Copy
        | PinAction::Save
        | PinAction::Edit
        | PinAction::Ocr
        | PinAction::CloseAll => {}
    }
    sync_mirror(st);
}

fn set_tip(st: &mut WindowState, text: String) {
    st.tip = Some((text, Instant::now() + TIP_DURATION));
    unsafe {
        SetTimer(st.hwnd, TIMER_TIP, TIP_DURATION.as_millis() as u32 + 20, None);
    }
}

fn zoom_range(base: [f64; 2]) -> (f32, f32) {
    let min_side = base[0].min(base[1]).max(1.0);
    let min = MIN_ZOOM.max((MIN_SIDE / min_side) as f32);
    (min.min(MAX_ZOOM), MAX_ZOOM)
}

fn set_zoom(st: &mut WindowState, zoom: f32, anchor: Option<POINT>) {
    let (min, max) = zoom_range(st.base);
    st.zoom = zoom.clamp(min, max);
    set_tip(st, format!("{}%", (st.zoom * 100.0).round()));
    resize_to_zoom(st, anchor);
}

fn resize_to_zoom(st: &mut WindowState, anchor: Option<POINT>) {
    let mut rc: RECT = unsafe { zeroed() };
    if unsafe { GetWindowRect(st.hwnd, &mut rc) } == 0 {
        return;
    }
    let old_w = (rc.right - rc.left).max(1) as f64;
    let old_h = (rc.bottom - rc.top).max(1) as f64;
    let new_w = (st.base[0] * f64::from(st.zoom)).round().max(MIN_SIDE);
    let new_h = (st.base[1] * f64::from(st.zoom)).round().max(MIN_SIDE);
    let (ax, ay) = anchor.map_or((old_w / 2.0, old_h / 2.0), |p| {
        (f64::from(p.x - rc.left), f64::from(p.y - rc.top))
    });
    let new_x = (f64::from(rc.left) + ax - ax * (new_w / old_w)).round() as i32;
    let new_y = (f64::from(rc.top) + ay - ay * (new_h / old_h)).round() as i32;
    // 分层窗口不要先 SetWindowPos 再 UpdateLayeredWindow：
    // 先 SetWindowPos 会把旧尺寸位图立即挪到新左上角，等重绘完右侧再撑开，肉眼会看到先向左跳再向右拉；
    // 直接通过 UpdateLayeredWindow 在同一帧原子提交新位置、新尺寸与新位图即可彻底消除抖动。
    render_at(st, new_x, new_y, new_w as i32, new_h as i32);
    sync_mirror(st);
}

fn sync_mirror(st: &WindowState) {
    let mut rc: RECT = unsafe { zeroed() };
    let frame = if unsafe { GetWindowRect(st.hwnd, &mut rc) } != 0 {
        ScreenRect::new(
            f64::from(rc.left),
            f64::from(rc.top),
            f64::from(rc.right - rc.left),
            f64::from(rc.bottom - rc.top),
        )
    } else {
        ScreenRect::new(0.0, 0.0, st.base[0], st.base[1])
    };
    if let Ok(mut m) = st.mirror.lock() {
        m.image = st.image.clone();
        m.frame = frame;
        m.zoom = st.zoom;
        m.opacity = st.opacity;
        m.topmost = st.topmost;
        m.closed = st.closed;
    }
}

/// 在 32 位 BGRA 缓冲（alpha 始终为 255）上混合一块半透明纯色矩形。
fn blend_rect_bgra(
    dst: &mut [u8],
    stride_w: usize,
    stride_h: usize,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    rgb: [u8; 3],
    alpha: u8,
) {
    let left = x0.max(0) as usize;
    let top = y0.max(0) as usize;
    let right = (x1.min(stride_w as i32)).max(0) as usize;
    let bottom = (y1.min(stride_h as i32)).max(0) as usize;
    if left >= right || top >= bottom {
        return;
    }
    let a = u16::from(alpha);
    let inv = 255 - a;
    for y in top..bottom {
        let row = y * stride_w;
        for x in left..right {
            let i = (row + x) * 4;
            dst[i] = ((u16::from(dst[i]) * inv + u16::from(rgb[2]) * a + 127) / 255) as u8;
            dst[i + 1] = ((u16::from(dst[i + 1]) * inv + u16::from(rgb[1]) * a + 127) / 255) as u8;
            dst[i + 2] = ((u16::from(dst[i + 2]) * inv + u16::from(rgb[0]) * a + 127) / 255) as u8;
            dst[i + 3] = 255;
        }
    }
}

/// 在 32 位 BGRA 缓冲上混合圆角胶囊底框（保持输出 alpha = 255）。
#[allow(clippy::too_many_arguments)]
fn blend_rounded_rect_bgra(
    dst: &mut [u8],
    stride_w: usize,
    stride_h: usize,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    radius: f32,
    rgb: [u8; 3],
    alpha: u8,
) {
    let left = x0.max(0);
    let top = y0.max(0);
    let right = x1.min(stride_w as i32);
    let bottom = y1.min(stride_h as i32);
    if left >= right || top >= bottom {
        return;
    }
    let w = (x1 - x0) as f32;
    let h = (y1 - y0) as f32;
    let r = radius.min(w / 2.0).min(h / 2.0).max(0.0);
    let cx0 = x0 as f32 + r;
    let cx1 = x1 as f32 - r;
    let cy0 = y0 as f32 + r;
    let cy1 = y1 as f32 - r;
    let base_a = f32::from(alpha);
    for y in top..bottom {
        let py = y as f32 + 0.5;
        let row = y as usize * stride_w;
        for x in left..right {
            let px = x as f32 + 0.5;
            let dx = if px < cx0 {
                cx0 - px
            } else if px > cx1 {
                px - cx1
            } else {
                0.0
            };
            let dy = if py < cy0 {
                cy0 - py
            } else if py > cy1 {
                py - cy1
            } else {
                0.0
            };
            let dist = (dx * dx + dy * dy).sqrt() - r;
            let cov = (0.5 - dist).clamp(0.0, 1.0);
            if cov <= 0.0 {
                continue;
            }
            let a = (base_a * cov).round() as u16;
            let inv = 255 - a;
            let i = (row + x as usize) * 4;
            dst[i] = ((u16::from(dst[i]) * inv + u16::from(rgb[2]) * a + 127) / 255) as u8;
            dst[i + 1] = ((u16::from(dst[i + 1]) * inv + u16::from(rgb[1]) * a + 127) / 255) as u8;
            dst[i + 2] = ((u16::from(dst[i + 2]) * inv + u16::from(rgb[0]) * a + 127) / 255) as u8;
            dst[i + 3] = 255;
        }
    }
}

/// 在独立黑底临时 32 位 DIB 中绘制白色提示文字，再用灰度覆盖率合成到主 DIB 的圆角深色胶囊上，
/// 彻底规避 GDI `DrawTextW` 直接写分层窗口 DIB 时把 alpha 通道清零的问题。
unsafe fn draw_tip_pill(
    screen_dc: windows_sys::Win32::Graphics::Gdi::HDC,
    dst: &mut [u8],
    width: i32,
    height: i32,
    dpi: u32,
    text: &str,
) {
    let scale = dpi.max(96) as f32 / 96.0;
    let font_h = -((12.0 * scale).round() as i32);
    let face = wide("Microsoft YaHei UI");
    let font: HFONT = CreateFontW(
        font_h,
        0,
        0,
        0,
        FW_NORMAL as i32,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        ANTIALIASED_QUALITY as u32,
        (DEFAULT_PITCH | FF_DONTCARE) as u32,
        face.as_ptr(),
    );
    if font.is_null() {
        return;
    }
    let scratch_dc = CreateCompatibleDC(screen_dc);
    let old_font = SelectObject(scratch_dc, font);
    let wtext: Vec<u16> = text.encode_utf16().collect();
    let mut measure = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    DrawTextW(
        scratch_dc,
        wtext.as_ptr(),
        wtext.len() as i32,
        &mut measure,
        DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
    );
    let pad_x = (10.0 * scale).round() as i32;
    let pad_y = (5.0 * scale).round() as i32;
    let text_w = (measure.right - measure.left).max(1);
    let text_h = (measure.bottom - measure.top).max(1);
    let pill_w = (text_w + pad_x * 2).min((width - 8).max(1));
    let pill_h = (text_h + pad_y * 2).min((height - 8).max(1));
    let margin_bottom = (10.0 * scale).round() as i32;
    let pill_x0 = (width - pill_w) / 2;
    let pill_y0 = (height - margin_bottom - pill_h).max(4);
    let pill_x1 = pill_x0 + pill_w;
    let pill_y1 = pill_y0 + pill_h;

    blend_rounded_rect_bgra(
        dst,
        width as usize,
        height as usize,
        pill_x0,
        pill_y0,
        pill_x1,
        pill_y1,
        pill_h as f32 / 2.0,
        [24, 24, 26],
        228,
    );

    // 用临时黑底 DIB 渲染纯白文字，取亮度作为抗锯齿覆盖率混合到主 DIB，保证 alpha=255。
    let mut info: BITMAPINFO = zeroed();
    info.bmiHeader = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: pill_w,
        biHeight: -pill_h,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        ..zeroed()
    };
    let mut bits: *mut c_void = null_mut();
    let dib = CreateDIBSection(screen_dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if !dib.is_null() && !bits.is_null() {
        let old_bmp = SelectObject(scratch_dc, dib);
        let scratch_len = (pill_w as usize) * (pill_h as usize) * 4;
        std::ptr::write_bytes(bits.cast::<u8>(), 0, scratch_len);
        SetBkMode(scratch_dc, TRANSPARENT as i32);
        SetTextColor(scratch_dc, 0x00FF_FFFF as COLORREF);
        let mut draw_rc = RECT {
            left: 0,
            top: 0,
            right: pill_w,
            bottom: pill_h,
        };
        DrawTextW(
            scratch_dc,
            wtext.as_ptr(),
            wtext.len() as i32,
            &mut draw_rc,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        GdiFlush();
        let src_px = std::slice::from_raw_parts(bits.cast::<u8>(), scratch_len);
        let w = width as usize;
        let h = height as usize;
        for sy in 0..pill_h {
            let dy = pill_y0 + sy;
            if dy < 0 || dy as usize >= h {
                continue;
            }
            for sx in 0..pill_w {
                let dx = pill_x0 + sx;
                if dx < 0 || dx as usize >= w {
                    continue;
                }
                let si = (sy as usize * pill_w as usize + sx as usize) * 4;
                let cov = src_px[si].max(src_px[si + 1]).max(src_px[si + 2]);
                if cov == 0 {
                    continue;
                }
                let a = u16::from(cov);
                let inv = 255 - a;
                let di = (dy as usize * w + dx as usize) * 4;
                dst[di] = ((u16::from(dst[di]) * inv + 255 * a + 127) / 255) as u8;
                dst[di + 1] = ((u16::from(dst[di + 1]) * inv + 255 * a + 127) / 255) as u8;
                dst[di + 2] = ((u16::from(dst[di + 2]) * inv + 255 * a + 127) / 255) as u8;
                dst[di + 3] = 255;
            }
        }
        SelectObject(scratch_dc, old_bmp);
        DeleteObject(dib);
    }
    SelectObject(scratch_dc, old_font);
    DeleteDC(scratch_dc);
    DeleteObject(font);
}

/// 在 32 位 BGRA 缓冲四边绘制 1px 边框（支持半透明混合，保持输出 alpha = 255）。
fn draw_border_bgra(dst: &mut [u8], w: usize, h: usize, rgb: [u8; 3], alpha: u8) {
    if w == 0 || h == 0 {
        return;
    }
    let a = u16::from(alpha);
    let inv = 255 - a;
    let mut paint_px = |x: usize, y: usize| {
        let i = (y * w + x) * 4;
        if alpha == 255 {
            dst[i] = rgb[2];
            dst[i + 1] = rgb[1];
            dst[i + 2] = rgb[0];
            dst[i + 3] = 255;
        } else {
            dst[i] = ((u16::from(dst[i]) * inv + u16::from(rgb[2]) * a + 127) / 255) as u8;
            dst[i + 1] = ((u16::from(dst[i + 1]) * inv + u16::from(rgb[1]) * a + 127) / 255) as u8;
            dst[i + 2] = ((u16::from(dst[i + 2]) * inv + u16::from(rgb[0]) * a + 127) / 255) as u8;
            dst[i + 3] = 255;
        }
    };
    for x in 0..w {
        paint_px(x, 0);
        if h > 1 {
            paint_px(x, h - 1);
        }
    }
    for y in 1..h.saturating_sub(1) {
        paint_px(0, y);
        if w > 1 {
            paint_px(w - 1, y);
        }
    }
}

/// 将 RGBA 原图转为不透明 32 位 BGRA（带透明像素时垫白底，与贴图视觉一致）。
fn rgba_to_opaque_bgra(image: &RgbaImage) -> Vec<u8> {
    let has_alpha = snip::has_alpha(image);
    let mut out = Vec::with_capacity(image.as_raw().len());
    for px in image.as_raw().chunks_exact(4) {
        let (mut r, mut g, mut b, a) = (px[0], px[1], px[2], px[3]);
        if has_alpha && a < 255 {
            let ai = u16::from(a);
            let inv = 255 - ai;
            r = ((u16::from(r) * ai + 255 * inv + 127) / 255) as u8;
            g = ((u16::from(g) * ai + 255 * inv + 127) / 255) as u8;
            b = ((u16::from(b) * ai + 255 * inv + 127) / 255) as u8;
        }
        out.extend_from_slice(&[b, g, r, 255]);
    }
    out
}

/// 按当前窗口位置与尺寸重绘贴图。
fn render(st: &mut WindowState) {
    let mut rc: RECT = unsafe { zeroed() };
    if unsafe { GetWindowRect(st.hwnd, &mut rc) } == 0 {
        return;
    }
    let width = (rc.right - rc.left).max(1);
    let height = (rc.bottom - rc.top).max(1);
    render_at(st, rc.left, rc.top, width, height);
}

/// 将当前图片、OCR 选区高亮、边框与提示胶囊渲染为 32 位预乘 DIB，
/// 并通过 `UpdateLayeredWindow` 原子提交位置 `(x, y)`、尺寸 `(width, height)` 与像素。
fn render_at(st: &mut WindowState, x: i32, y: i32, width: i32, height: i32) {
    let width = width.max(1);
    let height = height.max(1);
    let src_w = st.image.width().max(1) as i32;
    let src_h = st.image.height().max(1) as i32;

    unsafe {
        let screen_dc = GetDC(null_mut());
        let mem_dc = CreateCompatibleDC(screen_dc);
        let mut info: BITMAPINFO = zeroed();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..zeroed()
        };
        let mut bits: *mut c_void = null_mut();
        let dib = CreateDIBSection(screen_dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if !dib.is_null() && !bits.is_null() {
            let old = SelectObject(mem_dc, dib);
            let len = (width as usize) * (height as usize) * 4;
            let dst = std::slice::from_raw_parts_mut(bits.cast::<u8>(), len);
            if src_w == width && src_h == height && st.source_bgra.len() == len {
                dst.copy_from_slice(&st.source_bgra);
            } else {
                // 使用 GDI HALFTONE StretchBlt 在本机高效缩放，再统一补齐 alpha = 255，
                // 相比纯 CPU 浮点滤波快一个数量级，连续滚轮缩放顺滑不卡顿。
                let src_dc = CreateCompatibleDC(screen_dc);
                let mut src_info: BITMAPINFO = zeroed();
                src_info.bmiHeader = BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: src_w,
                    biHeight: -src_h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..zeroed()
                };
                let mut src_bits: *mut c_void = null_mut();
                let src_dib = CreateDIBSection(
                    screen_dc,
                    &src_info,
                    DIB_RGB_COLORS,
                    &mut src_bits,
                    null_mut(),
                    0,
                );
                if !src_dib.is_null() && !src_bits.is_null() {
                    let old_src = SelectObject(src_dc, src_dib);
                    let src_len = (src_w as usize) * (src_h as usize) * 4;
                    if st.source_bgra.len() == src_len {
                        std::ptr::copy_nonoverlapping(
                            st.source_bgra.as_ptr(),
                            src_bits.cast::<u8>(),
                            src_len,
                        );
                    }
                    SetStretchBltMode(mem_dc, HALFTONE as i32);
                    let _ = SetBrushOrgEx(mem_dc, 0, 0, null_mut());
                    StretchBlt(
                        mem_dc, 0, 0, width, height, src_dc, 0, 0, src_w, src_h, SRCCOPY,
                    );
                    GdiFlush();
                    for px in dst.chunks_exact_mut(4) {
                        px[3] = 255;
                    }
                    SelectObject(src_dc, old_src);
                    DeleteObject(src_dib);
                }
                DeleteDC(src_dc);
            }
            // OCR 文本选区高亮（半透明强调色）。
            if let (Some(sel), PinOcr::Ready(lines)) = (st.text_sel, &st.ocr) {
                if !sel.is_empty() && st.image.width() > 0 {
                    let scale = width as f32 / st.image.width() as f32;
                    for (li, line) in lines.iter().enumerate() {
                        let Some(range) = sel.chars_of(li, line.chars.len()) else {
                            continue;
                        };
                        let x0 = (line.chars[range.start].left() * scale).floor() as i32 - 1;
                        let x1 = (line.chars[range.end - 1].right() * scale).ceil() as i32 + 1;
                        let y0 = (line.rect.top() * scale).floor() as i32 - 1;
                        let y1 = (line.rect.bottom() * scale).ceil() as i32 + 1;
                        blend_rect_bgra(
                            dst,
                            width as usize,
                            height as usize,
                            x0,
                            y0,
                            x1,
                            y1,
                            ACCENT_RGB,
                            82,
                        );
                    }
                }
            }
            // 边框：悬停或聚焦时为 1px 实色强调边框，常态保留 1px 细微半透明强调边框，
            // 避免刚从截屏原位贴出时与底层屏幕内容完全融在一起看不出是否贴上。
            let focused = GetForegroundWindow() == st.hwnd;
            let border_alpha = if st.hovered || focused {
                255
            } else {
                IDLE_BORDER_ALPHA
            };
            draw_border_bgra(
                dst,
                width as usize,
                height as usize,
                ACCENT_RGB,
                border_alpha,
            );
            // 底部圆角提示胶囊（抗锯齿文字 + 保持 alpha = 255）。
            if let Some((text, until)) = st.tip.clone() {
                if Instant::now() < until {
                    let dpi = GetDpiForWindow(st.hwnd).max(96);
                    draw_tip_pill(screen_dc, dst, width, height, dpi, &text);
                } else {
                    st.tip = None;
                }
            }
            GdiFlush();
            let src_pt = POINT { x: 0, y: 0 };
            let mut dst_pt = POINT { x, y };
            let size = SIZE {
                cx: width,
                cy: height,
            };
            let alpha = (st.opacity.clamp(0.1, 1.0) * 255.0).round() as u8;
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: alpha,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            UpdateLayeredWindow(
                st.hwnd,
                screen_dc,
                &mut dst_pt,
                &size,
                mem_dc,
                &src_pt,
                0,
                &blend,
                ULW_ALPHA,
            );
            SelectObject(mem_dc, old);
            DeleteObject(dib);
        }
        DeleteDC(mem_dc);
        ReleaseDC(null_mut(), screen_dc);
    }
}

fn register_class() {
    REGISTER_ONCE.call_once(|| {
        let name = wide(CLASS);
        let msg_name = wide(MSG_CLASS);
        unsafe {
            let hinst = GetModuleHandleW(null());
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                style: 0x0008, // CS_DBLCLKS
                lpfnWndProc: Some(wnd_proc),
                hInstance: hinst,
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                lpszClassName: name.as_ptr(),
                ..zeroed()
            };
            RegisterClassExW(&wc);
            let msg_wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(msg_wnd_proc),
                hInstance: hinst,
                lpszClassName: msg_name.as_ptr(),
                ..zeroed()
            };
            RegisterClassExW(&msg_wc);
        }
    });
}

fn cursor_in_client(hwnd: HWND) -> Option<POINT> {
    let mut pt = POINT { x: 0, y: 0 };
    if unsafe { GetCursorPos(&mut pt) } == 0 {
        return None;
    }
    if unsafe { ScreenToClient(hwnd, &mut pt) } == 0 {
        return None;
    }
    Some(pt)
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    use windows_sys::Win32::UI::WindowsAndMessaging::CREATESTRUCTW;
    if msg == windows_sys::Win32::UI::WindowsAndMessaging::WM_NCCREATE {
        let cs = &*(lparam as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        return 1;
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *ptr;
    match msg {
        WM_SETCURSOR => {
            if (lparam as u32 & 0xFFFF) == HTCLIENT {
                let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
                let over_text = !ctrl
                    && !st.dragging
                    && cursor_in_client(hwnd)
                        .and_then(|pt| caret_at_client(st, pt))
                        .is_some();
                let cursor = if over_text || st.text_dragging {
                    LoadCursorW(null_mut(), IDC_IBEAM)
                } else {
                    LoadCursorW(null_mut(), IDC_ARROW)
                };
                SetCursor(cursor);
                return 1;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_LBUTTONDOWN => {
            let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
            if !ctrl {
                if let Some(anchor) = cursor_in_client(hwnd).and_then(|pt| caret_at_client(st, pt))
                {
                    st.text_dragging = true;
                    st.text_sel = Some(ocr::Selection {
                        anchor,
                        head: anchor,
                    });
                    st.dragging = false;
                    SetCapture(hwnd);
                    render(st);
                    return 0;
                }
            }
            let had_sel = st.text_sel.take().is_some();
            if had_sel {
                render(st);
            }
            let mut cursor = POINT { x: 0, y: 0 };
            let mut rc: RECT = zeroed();
            if GetCursorPos(&mut cursor) != 0 && GetWindowRect(hwnd, &mut rc) != 0 {
                st.dragging = true;
                st.drag_offset = POINT {
                    x: cursor.x - rc.left,
                    y: cursor.y - rc.top,
                };
                KillTimer(hwnd, TIMER_OCR);
                SetCapture(hwnd);
            }
            0
        }
        WM_LBUTTONDBLCLK => {
            let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
            let on_text = !ctrl
                && cursor_in_client(hwnd)
                    .and_then(|pt| caret_at_client(st, pt))
                    .is_some();
            if !on_text {
                apply_action(st, PinAction::Close);
            }
            0
        }
        WM_MOUSEMOVE => {
            if !st.hovered {
                st.hovered = true;
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut tme);
                if matches!(st.ocr, PinOcr::Idle) && !st.dragging && !st.text_dragging {
                    SetTimer(hwnd, TIMER_OCR, OCR_HOVER_DELAY_MS, None);
                }
                render(st);
            }
            if st.text_dragging {
                if let Some(head) = cursor_in_client(hwnd).and_then(|pt| caret_at_client(st, pt)) {
                    if let Some(sel) = &mut st.text_sel {
                        if sel.head != head {
                            sel.head = head;
                            render(st);
                        }
                    }
                }
                return 0;
            }
            if st.dragging {
                let mut cursor = POINT { x: 0, y: 0 };
                if GetCursorPos(&mut cursor) != 0 {
                    SetWindowPos(
                        hwnd,
                        null_mut(),
                        cursor.x - st.drag_offset.x,
                        cursor.y - st.drag_offset.y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    sync_mirror(st);
                }
            }
            0
        }
        WM_LBUTTONUP => {
            if st.text_dragging {
                st.text_dragging = false;
                ReleaseCapture();
                if st.text_sel.is_some_and(ocr::Selection::is_empty) {
                    st.text_sel = None;
                } else if st.text_sel.is_some() {
                    set_tip(st, "按 Ctrl+C 复制选中文字".into());
                }
                render(st);
                return 0;
            }
            if st.dragging {
                st.dragging = false;
                ReleaseCapture();
                if st.hovered && matches!(st.ocr, PinOcr::Idle) {
                    SetTimer(hwnd, TIMER_OCR, OCR_HOVER_DELAY_MS, None);
                }
            }
            0
        }
        WM_MOUSELEAVE => {
            st.hovered = false;
            KillTimer(hwnd, TIMER_OCR);
            render(st);
            0
        }
        WM_ACTIVATE => {
            render(st);
            0
        }
        WM_RBUTTONUP => {
            if GetForegroundWindow() != hwnd {
                SetForegroundWindow(hwnd);
            }
            st.shared.post(AppEvent::Pin(st.id, PinRequest::Menu));
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) as i16) as f32 / 120.0;
            let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
            if ctrl {
                st.opacity = (st.opacity + delta * OPACITY_STEP).clamp(0.1, 1.0);
                set_tip(st, format!("不透明度 {}%", (st.opacity * 100.0).round()));
                render(st);
                sync_mirror(st);
            } else {
                let mut cursor = POINT { x: 0, y: 0 };
                let anchor = (GetCursorPos(&mut cursor) != 0).then_some(cursor);
                set_zoom(st, st.zoom * ZOOM_STEP.powf(delta), anchor);
            }
            0
        }
        WM_KEYDOWN => {
            let vk = wparam as u16;
            let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
            let shift = GetKeyState(VK_SHIFT as i32) < 0;
            if vk == VK_ESCAPE && !ctrl {
                if st.text_sel.take().is_some() {
                    st.text_dragging = false;
                    render(st);
                    return 0;
                }
                apply_action(st, PinAction::Close);
                return 0;
            }
            if vk == VK_SPACE && !ctrl {
                st.shared.post(AppEvent::Pin(st.id, PinRequest::Edit));
                return 0;
            }
            if ctrl {
                match vk {
                    0x57 => apply_action(st, PinAction::Close), // W
                    0x43 => {
                        // C：优先复制选中的 OCR 文字。
                        if let Some(text) = selected_text(st) {
                            set_tip(st, "已复制文字".into());
                            render(st);
                            st.shared
                                .post(AppEvent::Pin(st.id, PinRequest::CopyText(text)));
                        } else {
                            st.shared.post(AppEvent::Pin(st.id, PinRequest::Copy));
                        }
                    }
                    0x53 => st.shared.post(AppEvent::Pin(st.id, PinRequest::Save)), // S
                    0x45 => st.shared.post(AppEvent::Pin(st.id, PinRequest::Ocr)),  // E
                    _ => {}
                }
                return 0;
            }
            match vk {
                0x52 => apply_action(st, PinAction::Rotate(!shift)), // R / Shift+R
                0x30 | VK_NUMPAD0 => set_zoom(st, 1.0, None),        // 0
                VK_ADD | VK_OEM_PLUS => set_zoom(st, st.zoom * ZOOM_STEP, None),
                VK_SUBTRACT | VK_OEM_MINUS => set_zoom(st, st.zoom / ZOOM_STEP, None),
                _ => {}
            }
            0
        }
        WM_CHAR => {
            // 加减号已在 WM_KEYDOWN 通过 VK_OEM_PLUS/MINUS/ADD/SUBTRACT 处理，避免重复缩放。
            0
        }
        WM_TIMER if wparam == TIMER_TIP => {
            KillTimer(hwnd, TIMER_TIP);
            st.tip = None;
            render(st);
            0
        }
        WM_TIMER if wparam == TIMER_OCR => {
            KillTimer(hwnd, TIMER_OCR);
            if st.hovered && !st.dragging && !st.text_dragging {
                start_ocr(st);
            }
            0
        }
        WM_CLOSE => {
            apply_action(st, PinAction::Close);
            0
        }
        WM_DESTROY => {
            KillTimer(hwnd, TIMER_TIP);
            KillTimer(hwnd, TIMER_OCR);
            WINDOWS.with(|w| w.borrow_mut().remove(&st.id));
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(ptr));
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blend_helpers_preserve_opaque_alpha() {
        let mut buf = vec![0u8; 20 * 20 * 4];
        for px in buf.chunks_exact_mut(4) {
            px[0] = 100;
            px[1] = 120;
            px[2] = 140;
            px[3] = 255;
        }
        blend_rect_bgra(&mut buf, 20, 20, 2, 2, 10, 10, ACCENT_RGB, 82);
        blend_rounded_rect_bgra(&mut buf, 20, 20, 4, 10, 18, 18, 4.0, [24, 24, 26], 228);
        draw_border_bgra(&mut buf, 20, 20, ACCENT_RGB, IDLE_BORDER_ALPHA);
        assert!(buf.chunks_exact(4).all(|px| px[3] == 255));
        // 高亮区域和四边细微边框像素颜色均发生偏移。
        let i = (5 * 20 + 5) * 4;
        assert_ne!(&buf[i..i + 3], &[100, 120, 140]);
        assert_ne!(&buf[0..3], &[100, 120, 140]);
    }
}
