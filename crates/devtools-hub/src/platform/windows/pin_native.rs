//! Windows 原生贴图窗口：单常驻 Win32 窗口线程 + 分层窗口（`WS_EX_LAYERED` + `UpdateLayeredWindow`）。
//!
//! 关键设计约束（见 `docs/截图与贴图渐进原生化方案.md`）：
//! - 所有原生贴图共用 **1 个常驻 Win32 消息线程**，通过自定义消息与主线程通信，退出时发送 `WM_QUIT` 回收；
//! - 窗口样式为 `WS_POPUP` + `WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW`，**不加 `WS_EX_NOACTIVATE`**，
//!   以保留键盘快捷键与 `menu::popup_owned` 所需的前台/消息亲和性；创建时使用 `SW_SHOWNOACTIVATE` 避免抢焦点；
//! - 通过 `BLENDFUNCTION.SourceConstantAlpha` 原生支持不透明度调整，且零重绘开销；
//! - 右键菜单在贴图所在 Win32 线程内直接调用 `menu::popup_owned(hwnd, ...)`，业务动作再经 `AppEvent` 发回主线程。

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::{mpsc, Arc, Mutex, Once};
use std::thread;
use std::time::{Duration, Instant};

use image::RgbaImage;
use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW, GdiFlush,
    GetDC, ReleaseDC, SelectObject, SetBkMode, SetTextColor, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, DT_CENTER, DT_NOPREFIX, DT_SINGLELINE,
    DT_VCENTER, FF_DONTCARE, FW_NORMAL, HFONT, OUT_DEFAULT_PRECIS, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    VK_CONTROL, VK_ESCAPE, VK_SHIFT, VK_SPACE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
    GetWindowLongPtrW, GetWindowRect, KillTimer, LoadCursorW, PostThreadMessageW,
    RegisterClassExW, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage,
    UpdateLayeredWindow, GWLP_USERDATA, HWND_NOTOPMOST, HWND_TOPMOST, IDC_ARROW, MSG,
    SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_NOACTIVATE, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA,
    WM_APP, WM_CHAR, WM_CLOSE, WM_DESTROY, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_QUIT, WM_RBUTTONUP, WM_TIMER, WNDCLASSEXW,
    WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use super::menu;
use super::wide;
use crate::platform::drawn_menu::{Colors, Node};
use crate::platform::snip_host::{self, PinAction, PinCreate, ScreenRect};
use crate::shared::{AppEvent, PinRequest, Shared};
use crate::snip;
use crate::ui::native_menu::Entry;

const CLASS: &str = "DevToolsHubNativePin";
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_PIN_CMD: u32 = WM_APP + 10;
const TIMER_TIP: usize = 1;

const MIN_ZOOM: f32 = 0.05;
const MAX_ZOOM: f32 = 8.0;
const MIN_SIDE: f64 = 16.0;
const ZOOM_STEP: f32 = 1.1;
const OPACITY_STEP: f32 = 0.1;
const TIP_DURATION: Duration = Duration::from_millis(1100);
const ACCENT_RGB: [u8; 3] = [0x30, 0x7b, 0xf6];

/// 主线程发给常驻贴图线程的指令。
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
    title: String,
    mirror: Arc<Mutex<PinMirror>>,
}

struct PinThread {
    thread_id: u32,
    sender: mpsc::Sender<Cmd>,
}

static PIN_THREAD: Mutex<Option<PinThread>> = Mutex::new(None);
static REGISTER_ONCE: Once = Once::new();

fn ensure_thread() -> Option<(u32, mpsc::Sender<Cmd>)> {
    let mut guard = PIN_THREAD.lock().ok()?;
    if let Some(t) = guard.as_ref() {
        return Some((t.thread_id, t.sender.clone()));
    }
    let (cmd_tx, cmd_rx) = mpsc::channel::<Cmd>();
    let (ready_tx, ready_rx) = mpsc::channel::<u32>();
    let spawned = thread::Builder::new()
        .name("win32-native-pins".into())
        .spawn(move || {
            let tid = unsafe { GetCurrentThreadId() };
            let _ = ready_tx.send(tid);
            run_thread(cmd_rx);
        });
    if spawned.is_err() {
        return None;
    }
    let thread_id = ready_rx.recv().ok()?;
    *guard = Some(PinThread {
        thread_id,
        sender: cmd_tx.clone(),
    });
    Some((thread_id, cmd_tx))
}

fn send_cmd(cmd: Cmd) -> bool {
    let Some((tid, tx)) = ensure_thread() else {
        return false;
    };
    if tx.send(cmd).is_err() {
        return false;
    }
    // SAFETY: 投递给本进程常驻贴图线程。
    unsafe { PostThreadMessageW(tid, WM_PIN_CMD, 0, 0) != 0 }
}

/// 应用退出时终止常驻贴图线程。
#[allow(dead_code)]
pub fn shutdown_thread() {
    if let Ok(mut guard) = PIN_THREAD.lock() {
        if let Some(t) = guard.take() {
            unsafe {
                let _ = PostThreadMessageW(t.thread_id, WM_QUIT, 0, 0);
            }
        }
    }
}

impl NativePin {
    pub fn new(spec: PinCreate, shared: Arc<Shared>) -> Option<Self> {
        let id = spec.id;
        let title = format!("DevTools Hub 原生贴图 {id}");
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
        Some(Self { id, title, mirror })
    }

    pub fn tick(&self, _ctx: &egui::Context) {}

    pub fn is_closed(&self) -> bool {
        self.mirror.lock().is_ok_and(|m| m.closed)
    }

    pub fn title(&self) -> String {
        self.title.clone()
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
    has_alpha: bool,
    base: [f64; 2],
    zoom: f32,
    opacity: f32,
    topmost: bool,
    hovered: bool,
    dragging: bool,
    drag_offset: POINT,
    tip: Option<(String, Instant)>,
    closed: bool,
}

thread_local! {
    static WINDOWS: RefCell<HashMap<u64, HWND>> = RefCell::new(HashMap::new());
}

fn run_thread(rx: mpsc::Receiver<Cmd>) {
    register_class();
    let mut msg: MSG = unsafe { zeroed() };
    loop {
        let ret = unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) };
        if ret <= 0 {
            break;
        }
        if msg.message == WM_PIN_CMD && msg.hwnd.is_null() {
            while let Ok(cmd) = rx.try_recv() {
                handle_cmd(cmd);
            }
            continue;
        }
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    // 退出时销毁仍存活的贴图窗口。
    let hwnds: Vec<HWND> = WINDOWS.with(|w| w.borrow_mut().drain().map(|(_, h)| h).collect());
    for hwnd in hwnds {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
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
            st.has_alpha = snip::has_alpha(&image);
            st.image = Arc::new(image);
            st.base = size;
            st.zoom = 1.0;
            render(st);
            sync_mirror(st);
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
        Cmd::Close { id } => {
            if let Some(hwnd) = WINDOWS.with(|w| w.borrow_mut().remove(&id)) {
                unsafe {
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
    let has_alpha = snip::has_alpha(&spec.image);
    let state = Box::new(WindowState {
        id: spec.id,
        hwnd: null_mut(),
        shared,
        mirror,
        image: Arc::new(spec.image),
        has_alpha,
        base: spec.base_size,
        zoom: spec.zoom,
        opacity: 1.0,
        topmost: true,
        hovered: false,
        dragging: false,
        drag_offset: POINT { x: 0, y: 0 },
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
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            x,
            y,
            w,
            h,
            SWP_NOACTIVATE,
        );
        render(&mut *raw);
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

fn apply_action(st: &mut WindowState, action: PinAction) {
    match action {
        PinAction::Rotate(clockwise) => {
            st.image = Arc::new(snip::rotate(&st.image, clockwise));
            st.base = [st.base[1], st.base[0]];
            resize_to_zoom(st, None);
        }
        PinAction::Flip(horizontal) => {
            st.image = Arc::new(snip::flip(&st.image, horizontal));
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
            set_tip(st, if st.topmost { "已置顶" } else { "已取消置顶" }.into());
            render(st);
        }
        PinAction::Close => {
            st.closed = true;
            sync_mirror(st);
            WINDOWS.with(|w| w.borrow_mut().remove(&st.id));
            let shared = st.shared.clone();
            unsafe {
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
    unsafe {
        SetWindowPos(
            st.hwnd,
            null_mut(),
            new_x,
            new_y,
            new_w as i32,
            new_h as i32,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    render(st);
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

/// 将当前图片、边框与提示文字渲染为 32 位预乘 DIB，并通过 `UpdateLayeredWindow` 提交。
fn render(st: &mut WindowState) {
    let mut rc: RECT = unsafe { zeroed() };
    if unsafe { GetWindowRect(st.hwnd, &mut rc) } == 0 {
        return;
    }
    let width = (rc.right - rc.left).max(1);
    let height = (rc.bottom - rc.top).max(1);
    let resized = if st.image.width() as i32 == width && st.image.height() as i32 == height {
        None
    } else {
        Some(image::imageops::resize(
            &*st.image,
            width as u32,
            height as u32,
            image::imageops::FilterType::Triangle,
        ))
    };
    let src = resized.as_ref().unwrap_or(&*st.image);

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
            for (px, out) in src.as_raw().chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
                let (mut r, mut g, mut b, mut a) = (px[0], px[1], px[2], px[3]);
                if st.has_alpha && a < 255 {
                    let ai = u16::from(a);
                    let inv = 255 - ai;
                    r = ((u16::from(r) * ai + 255 * inv + 127) / 255) as u8;
                    g = ((u16::from(g) * ai + 255 * inv + 127) / 255) as u8;
                    b = ((u16::from(b) * ai + 255 * inv + 127) / 255) as u8;
                    a = 255;
                }
                out[0] = b;
                out[1] = g;
                out[2] = r;
                out[3] = a;
            }
            // 悬停边框（1px 强调色）。
            if st.hovered {
                let w = width as usize;
                let h = height as usize;
                for x in 0..w {
                    for y in [0, h - 1] {
                        let i = (y * w + x) * 4;
                        dst[i] = ACCENT_RGB[2];
                        dst[i + 1] = ACCENT_RGB[1];
                        dst[i + 2] = ACCENT_RGB[0];
                        dst[i + 3] = 255;
                    }
                }
                for y in 0..h {
                    for x in [0, w - 1] {
                        let i = (y * w + x) * 4;
                        dst[i] = ACCENT_RGB[2];
                        dst[i + 1] = ACCENT_RGB[1];
                        dst[i + 2] = ACCENT_RGB[0];
                        dst[i + 3] = 255;
                    }
                }
            }
            // 提示文字（GDI）。
            if let Some((text, until)) = &st.tip {
                if Instant::now() < *until {
                    let dpi = GetDpiForWindow(st.hwnd).max(96);
                    let font_h = -((12.0 * dpi as f32 / 96.0).round() as i32);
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
                        CLEARTYPE_QUALITY as u32,
                        (DEFAULT_PITCH | FF_DONTCARE) as u32,
                        face.as_ptr(),
                    );
                    if !font.is_null() {
                        let old_font = SelectObject(mem_dc, font);
                        SetBkMode(mem_dc, TRANSPARENT as i32);
                        SetTextColor(mem_dc, 0x00FFFFFF as COLORREF);
                        let mut text_rc = RECT {
                            left: 0,
                            top: (height - 32).max(0),
                            right: width,
                            bottom: height - 4,
                        };
                        let wtext: Vec<u16> = text.encode_utf16().collect();
                        DrawTextW(
                            mem_dc,
                            wtext.as_ptr(),
                            wtext.len() as i32,
                            &mut text_rc,
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                        SelectObject(mem_dc, old_font);
                        DeleteObject(font);
                    }
                } else {
                    st.tip = None;
                }
            }
            GdiFlush();
            let src_pt = POINT { x: 0, y: 0 };
            let mut dst_pt = POINT {
                x: rc.left,
                y: rc.top,
            };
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
        unsafe {
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                style: 0x0008, // CS_DBLCLKS
                lpfnWndProc: Some(wnd_proc),
                hInstance: GetModuleHandleW(null()),
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                lpszClassName: name.as_ptr(),
                ..zeroed()
            };
            RegisterClassExW(&wc);
        }
    });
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
        WM_LBUTTONDOWN => {
            let mut cursor = POINT { x: 0, y: 0 };
            let mut rc: RECT = zeroed();
            if GetCursorPos(&mut cursor) != 0 && GetWindowRect(hwnd, &mut rc) != 0 {
                st.dragging = true;
                st.drag_offset = POINT {
                    x: cursor.x - rc.left,
                    y: cursor.y - rc.top,
                };
                SetCapture(hwnd);
            }
            0
        }
        WM_LBUTTONDBLCLK => {
            apply_action(st, PinAction::Close);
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
                render(st);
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
            if st.dragging {
                st.dragging = false;
                ReleaseCapture();
            }
            0
        }
        WM_MOUSELEAVE => {
            st.hovered = false;
            render(st);
            0
        }
        WM_RBUTTONUP => {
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
                    0x43 => st.shared.post(AppEvent::Pin(st.id, PinRequest::Copy)), // C
                    0x53 => st.shared.post(AppEvent::Pin(st.id, PinRequest::Save)), // S
                    0x45 => st.shared.post(AppEvent::Pin(st.id, PinRequest::Ocr)), // E
                    _ => {}
                }
                return 0;
            }
            if vk == 0x52 {
                // R / Shift+R
                apply_action(st, PinAction::Rotate(!shift));
                return 0;
            }
            if vk == 0x30 {
                // 0
                set_zoom(st, 1.0, None);
                return 0;
            }
            0
        }
        WM_CHAR => {
            let ch = char::from_u32(wparam as u32);
            match ch {
                Some('=') | Some('+') => set_zoom(st, st.zoom * ZOOM_STEP, None),
                Some('-') => set_zoom(st, st.zoom / ZOOM_STEP, None),
                _ => {}
            }
            0
        }
        WM_TIMER if wparam == TIMER_TIP => {
            KillTimer(hwnd, TIMER_TIP);
            st.tip = None;
            render(st);
            0
        }
        WM_CLOSE => {
            apply_action(st, PinAction::Close);
            0
        }
        WM_DESTROY => {
            WINDOWS.with(|w| w.borrow_mut().remove(&st.id));
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(ptr));
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
