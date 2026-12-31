//! Windows 原生截屏遮罩（阶段 3A + 3B + 3C）：
//!
//! - 独立工作线程 `CreateWindowExW`（`WS_POPUP`，`WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP`），
//!   直接按物理像素 `display.frame` 铺满目标显示器，彻底绕开 `winit` 逻辑坐标与混合 DPI `WM_DPICHANGED` 偏差；
//! - DirectComposition + Direct2D + DirectWrite（见 [`renderer`]），首帧画完并 `Commit()` 后再 `ShowWindow`，
//!   根治白闪、黑闪与拉伸，并支持带标注的 1:1 物理像素离屏导出；
//! - 文字标注使用独立的 owned 无边框 `WS_POPUP` 原生 `EDIT` 窗口（见 [`text_input`]），原生支持中文 IME；
//! - 滚动截图在同一原生窗口内完成（见 [`scroll`]）：选区内清成 alpha = 0，配合 `WDA_EXCLUDEFROMCAPTURE`
//!   与 `WM_NCHITTEST -> HTTRANSPARENT`，不再需要双窗口 `scroll_mask`；
//! - 内置轻量级原生 HWND 紧急撤离看门狗与退出前焦点交接，结束时通过 `AppEvent::SnipFinished` 推回主线程。

mod renderer;
mod scroll;
mod text_input;

use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Once};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use egui::{pos2, vec2, Pos2, Rect, Vec2};
use image::RgbaImage;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_TRANSITIONS_FORCEDISABLED};
use windows_sys::Win32::Graphics::Gdi::{
    CombineRgn, CreateRectRgn, DeleteObject, ScreenToClient, SetWindowRgn, RGN_DIFF, RGN_OR,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_ESCAPE,
    VK_LEFT, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetCursorPos, GetForegroundWindow, GetMessageW, GetWindowLongPtrW, IsWindow, KillTimer,
    LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassExW, SetCursor, SetForegroundWindow,
    SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, ShowWindowAsync, TranslateMessage,
    GWLP_USERDATA, HTCLIENT, HWND_TOPMOST, IDC_ARROW, IDC_CROSS, IDC_HAND, IDC_IBEAM, IDC_SIZEALL,
    IDC_SIZENESW, IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE, MSG, SW_HIDE, SW_SHOW, WM_APP, WM_CLOSE,
    WM_DESTROY, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_RBUTTONUP, WM_SETCURSOR, WM_TIMER, WNDCLASSEXW, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use super::{panel, wide, workspace};
use crate::platform::snip_host::{ScreenRect, SnipMode, SnipOutcome, SnipRequest};
use crate::shared::Shared;
use crate::snip::annotation::{Blur, Mark, Marks, Mosaic, Style, Tool};
use crate::snip::toolbar::{self, BarAction, BarState, Bars, Hit, Mode, Output};
use crate::snip::{self, redact, Capture, Handle};
use renderer::{BrushCursorView, FrameView, MagnifierView, Renderer, ScrollView};
use scroll::{NativeScroll, WM_SCROLL_UPDATE};
use text_input::{TextPopup, WM_TEXT_CHANGED, WM_TEXT_COMMIT};

const CLASS: &str = "DevToolsHubNativeSnip";
const WM_REDACT_DONE: u32 = WM_APP + 44;
const TIMER_TIP: usize = 1;
const TIMER_HEARTBEAT: usize = 2;

const HANDLE_TOLERANCE_PT: f32 = 7.0;
const DRAG_THRESHOLD_PT: f32 = 3.0;
const MOSAIC_BLOCK_PT: f32 = 8.0;
const TIP_DURATION: Duration = Duration::from_millis(1600);
const WATCHDOG_TIMEOUT_MS: u64 = 15_000;

static REGISTER_ONCE: Once = Once::new();
static ACTIVE: AtomicBool = AtomicBool::new(false);
static SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);
static ACTIVE_HWND: AtomicIsize = AtomicIsize::new(0);
static LAST_HEARTBEAT_MS: AtomicU64 = AtomicU64::new(0);

/// 原生截屏会话是否存在（宿主据此防止重复进入截屏）。
pub fn is_active() -> bool {
    ACTIVE.load(Ordering::Acquire)
}

/// 启动 Windows 原生截屏遮罩（独立工作线程）；已有活跃会话或启动失败返回 false。
pub fn start(request: SnipRequest, shared: Arc<Shared>) -> bool {
    if ACTIVE
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return false;
    }
    SHUTTING_DOWN.store(false, Ordering::Release);
    let spawned = thread::Builder::new()
        .name("win32-native-snip".into())
        .spawn(move || {
            run_session(request, shared);
        });
    if spawned.is_err() {
        ACTIVE.store(false, Ordering::Release);
        return false;
    }
    true
}

/// 应用退出时立即关闭原生遮罩（不恢复其他应用焦点，不弹保存框）。
pub fn shutdown() {
    SHUTTING_DOWN.store(true, Ordering::Release);
    let hwnd = ACTIVE_HWND.load(Ordering::Acquire) as HWND;
    if !hwnd.is_null() {
        unsafe {
            ShowWindowAsync(hwnd, SW_HIDE);
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
        }
    }
}

/// 看门狗紧急撤离（异步隐藏，防止极端驱动卡死锁屏）。
#[allow(dead_code)]
pub fn rescue() {
    let hwnd = ACTIVE_HWND.load(Ordering::Acquire) as HWND;
    if !hwnd.is_null() {
        unsafe {
            ShowWindowAsync(hwnd, SW_HIDE);
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn touch_heartbeat() {
    LAST_HEARTBEAT_MS.store(now_ms(), Ordering::Relaxed);
}

#[derive(Clone, Copy, Debug)]
enum Drag {
    Pending { start: Pos2 },
    Create { start: Pos2 },
    Adjust { handle: Handle, start: Pos2, rect: Rect },
    MoveMark { index: usize, last: Pos2, checkpointed: bool },
    Draw { start: Pos2 },
    Erase,
}

struct EditPinState {
    pin_id: u64,
    image: Arc<RgbaImage>,
    has_alpha: bool,
    rect_px: Rect,
}

struct RedactJob {
    token: u64,
    receiver: mpsc::Receiver<anyhow::Result<(Arc<RgbaImage>, Vec2, Vec<Rect>)>>,
}

struct SessionState {
    hwnd: HWND,
    previous_fg: HWND,
    origin: [i32; 2],
    width: u32,
    height: u32,
    scale: f32,
    capture: Capture,
    editing: Option<EditPinState>,
    renderer: Renderer,
    selection: Option<Rect>,
    drag: Option<Drag>,
    pointer: Option<Pos2>,
    tool: Option<Tool>,
    style: Style,
    marks: Marks,
    selected_mark: Option<usize>,
    draft: Option<Mark>,
    text_popup: Option<TextPopup>,
    redact: Option<RedactJob>,
    redact_gen: u64,
    tip: Option<(String, Instant)>,
    rgb: bool,
    shift_down: bool,
    shift_tap: bool,
    scroll: Option<NativeScroll>,
    /// 当前滚动截图已应用到 `SetWindowRgn` 的挖空区域指纹（避免每帧重复重建区域）。
    scroll_region_key: Option<([i32; 4], Option<[i32; 4]>, Option<[i32; 4]>)>,
    bar_hover: Option<Hit>,
    outcome: Option<SnipOutcome>,
}

fn run_session(request: SnipRequest, shared: Arc<Shared>) {
    let prev_fg = unsafe {
        let fg = GetForegroundWindow();
        if workspace::is_other_app(fg) {
            fg
        } else {
            null_mut()
        }
    };

    register_class();
    let [fx, fy, fw, fh] = request.capture.display.frame;
    let x = fx.round() as i32;
    let y = fy.round() as i32;
    let w = (fw.round() as i32).max(1);
    let h = (fh.round() as i32).max(1);
    let scale = request.capture.display.scale.max(1.0);

    let editing = match request.mode {
        SnipMode::Capture => None,
        SnipMode::EditPin {
            pin_id,
            image,
            frame,
        } => {
            let rect_px = Rect::from_min_size(
                pos2((frame.x - fx) as f32, (frame.y - fy) as f32),
                vec2(frame.width as f32, frame.height as f32),
            )
            .intersect(request.capture.bounds());
            let has_alpha = snip::has_alpha(&image);
            Some(EditPinState {
                pin_id,
                image,
                has_alpha,
                rect_px,
            })
        }
    };

    let class = wide(CLASS);
    let title = wide("DevTools Hub 原生截屏");
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP,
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
            null(),
        )
    };
    if hwnd.is_null() {
        tracing::warn!("Windows 原生截屏遮罩：CreateWindowExW 失败");
        ACTIVE.store(false, Ordering::Release);
        shared.post_snip_finished(SnipOutcome::Cancel, None);
        return;
    }

    // 禁用显示/隐藏 DWM 淡入淡出动画。
    unsafe {
        let disabled: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_TRANSITIONS_FORCEDISABLED as u32,
            (&disabled as *const i32).cast(),
            size_of::<i32>() as u32,
        );
    }

    let renderer = match Renderer::new(
        hwnd,
        w as u32,
        h as u32,
        &request.capture.image,
        editing.as_ref().map(|e| e.image.as_ref()),
    ) {
        Ok(r) => r,
        Err(err) => {
            tracing::warn!("Windows 原生截屏遮罩：DirectComposition/Direct2D 初始化失败：{err:#}");
            unsafe {
                DestroyWindow(hwnd);
            }
            ACTIVE.store(false, Ordering::Release);
            shared.post_snip_finished(SnipOutcome::Cancel, None);
            return;
        }
    };

    let initial_pointer = request.capture.global_to_pixels(request.cursor);
    let pointer = request
        .capture
        .bounds()
        .contains(initial_pointer)
        .then_some(initial_pointer);
    let selection = editing.as_ref().map(|e| e.rect_px);

    let mut state = Box::new(SessionState {
        hwnd,
        previous_fg: prev_fg,
        origin: [x, y],
        width: w as u32,
        height: h as u32,
        scale,
        capture: request.capture,
        editing,
        renderer,
        selection,
        drag: None,
        pointer,
        tool: None,
        style: Style::default(),
        marks: Marks::default(),
        selected_mark: None,
        draft: None,
        text_popup: None,
        redact: None,
        redact_gen: 0,
        tip: None,
        rgb: false,
        shift_down: false,
        shift_tap: false,
        scroll: None,
        scroll_region_key: None,
        bar_hover: None,
        outcome: None,
    });

    // 首帧在 ShowWindow 之前画完并 Commit，彻底消除闪白/闪黑。
    state.redraw();
    crate::diagnostics::record_snip_overlay([x, y, w, h], [x, y, w, h], false);
    crate::diagnostics::record_snip_screen_size([w as u32, h as u32]);

    let raw = Box::into_raw(state);
    ACTIVE_HWND.store(hwnd as isize, Ordering::Release);
    touch_heartbeat();
    spawn_watchdog(hwnd as isize);

    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize);
        SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, 0);
        ShowWindow(hwnd, SW_SHOW);
        panel::bring_to_front(hwnd);
        SetTimer(hwnd, TIMER_HEARTBEAT, 1000, None);

        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            touch_heartbeat();
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    ACTIVE_HWND.store(0, Ordering::Release);
    // 窗口已销毁，取回状态并做最终焦点交接与结果推送。
    let state = unsafe { Box::from_raw(raw) };
    let shutting_down = SHUTTING_DOWN.load(Ordering::Acquire);
    let outcome = if shutting_down {
        SnipOutcome::Cancel
    } else {
        state.outcome.unwrap_or(SnipOutcome::Cancel)
    };
    let edit_pin = state
        .editing
        .as_ref()
        .map(|e| (e.pin_id, !state.marks.is_empty()));

    if !shutting_down {
        match &outcome {
            SnipOutcome::Save(_) => unsafe {
                let _ = AllowSetForegroundWindow(GetCurrentProcessId());
            },
            SnipOutcome::Ocr(_) => {}
            SnipOutcome::Cancel
            | SnipOutcome::Copy(_)
            | SnipOutcome::Pin { .. }
            | SnipOutcome::CopyColor(_) => unsafe {
                if !state.previous_fg.is_null() && IsWindow(state.previous_fg) != 0 {
                    SetForegroundWindow(state.previous_fg);
                }
            },
        }
    }

    ACTIVE.store(false, Ordering::Release);
    if !shutting_down {
        shared.post_snip_finished(outcome, edit_pin);
    }
}

fn spawn_watchdog(target_hwnd: isize) {
    let _ = thread::Builder::new()
        .name("win32-snip-watchdog".into())
        .spawn(move || loop {
            thread::sleep(Duration::from_secs(2));
            let current = ACTIVE_HWND.load(Ordering::Acquire);
            if current != target_hwnd || current == 0 {
                break;
            }
            let last = LAST_HEARTBEAT_MS.load(Ordering::Relaxed);
            if now_ms().saturating_sub(last) >= WATCHDOG_TIMEOUT_MS {
                tracing::error!("Windows 原生截屏遮罩长时间无响应，看门狗强制撤离");
                unsafe {
                    ShowWindowAsync(target_hwnd as HWND, SW_HIDE);
                    PostMessageW(target_hwnd as HWND, WM_CLOSE, 0, 0);
                }
                break;
            }
        });
}

impl SessionState {
    fn screen_px(&self) -> Rect {
        Rect::from_min_size(Pos2::ZERO, vec2(self.width as f32, self.height as f32))
    }

    fn screen_pt(&self) -> Rect {
        Rect::from_min_size(
            Pos2::ZERO,
            vec2(self.width as f32 / self.scale, self.height as f32 / self.scale),
        )
    }

    fn px_to_pt(&self, p: Pos2) -> Pos2 {
        pos2(p.x / self.scale, p.y / self.scale)
    }

    fn rect_px_to_pt(&self, r: Rect) -> Rect {
        Rect::from_min_max(self.px_to_pt(r.min), self.px_to_pt(r.max))
    }

    fn target(&self, pointer: Option<Pos2>) -> Rect {
        pointer
            .and_then(|p| self.capture.window_at(p))
            .unwrap_or_else(|| self.capture.bounds())
    }

    fn can_scroll(&self) -> bool {
        self.editing.is_none()
            && self.marks.is_empty()
            && self
                .selection
                .is_some_and(|r| r.width() >= scroll::MIN_SIZE && r.height() >= scroll::MIN_SIZE)
    }

    fn mode(&self) -> Mode {
        if self.scroll.is_some() {
            Mode::Scroll
        } else if self.editing.is_some() {
            Mode::Edit
        } else {
            Mode::Snip
        }
    }

    fn bar_state(&self) -> BarState {
        BarState {
            tool: if self.scroll.is_some() {
                None
            } else {
                self.tool
            },
            style: self.style,
            can_undo: self.marks.can_undo(),
            can_redo: self.marks.can_redo(),
            mode: self.mode(),
            can_scroll: self.can_scroll(),
            redacting: self.redact.is_some(),
        }
    }

    fn current_bars(&self) -> Option<Bars> {
        if let Some(scroll) = &self.scroll {
            let hole_pt = self.rect_px_to_pt(scroll.hole_px.expand(2.0 * self.scale));
            return Some(toolbar::layout(hole_pt, self.screen_pt(), None, Mode::Scroll));
        }
        match (self.selection, self.drag) {
            (
                Some(selection),
                None | Some(Drag::Draw { .. }) | Some(Drag::Erase) | Some(Drag::MoveMark { .. }),
            ) => Some(toolbar::layout(
                self.rect_px_to_pt(selection),
                self.screen_pt(),
                self.tool,
                self.mode(),
            )),
            _ => None,
        }
    }

    fn over_bar(&self, point_px: Pos2) -> bool {
        self.current_bars()
            .is_some_and(|bars| bars.contains(self.px_to_pt(point_px)))
    }

    fn brush_cursor_view(&self) -> Option<BrushCursorView> {
        if self.scroll.is_some() || self.text_popup.is_some() || self.bar_hover.is_some() {
            return None;
        }
        let pointer = self.pointer?;
        if self.over_bar(pointer) {
            return None;
        }
        if !self.selection?.contains(pointer) {
            return None;
        }
        if matches!(
            self.drag,
            Some(Drag::Create { .. } | Drag::Adjust { .. } | Drag::MoveMark { .. })
        ) {
            return None;
        }
        let (diameter_pt, tint) = match self.tool? {
            Tool::Pen => (self.style.size.points(Tool::Pen), None),
            Tool::Marker => (
                self.style.size.points(Tool::Marker),
                Some(self.style.marker_color()),
            ),
            Tool::Mosaic if !self.style.blur => (self.style.size.points(Tool::Mosaic), None),
            Tool::Eraser => (self.style.size.points(Tool::Eraser), None),
            _ => return None,
        };
        Some(BrushCursorView {
            center_px: pointer,
            radius_px: (diameter_pt / 2.0) * self.scale,
            tint,
        })
    }

    fn shows_magnifier(&self) -> bool {
        if self.scroll.is_some() || self.text_popup.is_some() {
            return false;
        }
        let Some(pointer) = self.pointer.filter(|p| self.capture.bounds().contains(*p)) else {
            return false;
        };
        if self.over_bar(pointer) {
            return false;
        }
        match self.drag {
            Some(Drag::Create { .. }) => true,
            Some(Drag::Adjust { handle, .. }) => handle != Handle::Move,
            Some(Drag::Draw { .. } | Drag::Erase | Drag::MoveMark { .. }) => false,
            _ => match self.selection {
                None => true,
                Some(sel) => {
                    self.tool.is_none() && self.selected_mark.is_none() && sel.contains(pointer)
                }
            },
        }
    }

    fn color_text(&self, rgba: [u8; 4]) -> String {
        if self.rgb {
            snip::rgb_color(rgba)
        } else {
            snip::hex_color(rgba)
        }
    }

    fn mark_source(&self) -> (&RgbaImage, Vec2) {
        if let Some(editing) = &self.editing {
            (editing.image.as_ref(), editing.rect_px.min.to_vec2())
        } else {
            (&self.capture.image, Vec2::ZERO)
        }
    }

    fn eraser_reach(&self) -> f32 {
        self.style.size.points(Tool::Eraser) * self.scale / 2.0
    }

    fn show_tip(&mut self, text: impl Into<String>) {
        self.tip = Some((text.into(), Instant::now() + TIP_DURATION));
        unsafe {
            SetTimer(
                self.hwnd,
                TIMER_TIP,
                TIP_DURATION.as_millis() as u32 + 20,
                None,
            );
        }
    }

    fn redraw(&mut self) {
        let now = Instant::now();
        if self.tip.as_ref().is_some_and(|(_, until)| now >= *until) {
            self.tip = None;
        }
        let bars = self.current_bars();
        let bar_state = bars.map(|_| self.bar_state());
        let highlight = self.selection.or_else(|| match self.drag {
            None | Some(Drag::Pending { .. }) => Some(self.target(self.pointer)),
            _ => None,
        });
        let magnifier = self.shows_magnifier().then(|| {
            let p = self.pointer.unwrap();
            let pixel = self.capture.pixel(p);
            let color_text = pixel.map(|c| self.color_text(c)).unwrap_or_default();
            MagnifierView {
                pointer_px: p,
                pixel_rgba: pixel,
                color_text,
            }
        });
        let scroll_snap = self.scroll.as_ref().map(|sc| {
            let (status, preview) = sc.snapshot();
            let preview_rect =
                sc.preview_rect(self.screen_px(), self.scale, preview.as_ref().map(|(_, i)| i));
            (sc.hole_px, status, preview_rect, preview)
        });
        let scroll_view = scroll_snap
            .as_ref()
            .map(|(hole_px, status, preview_rect, preview)| ScrollView {
                hole_px: *hole_px,
                status_text: status.as_str(),
                preview_rect_px: *preview_rect,
                preview_image: preview.as_ref().map(|(v, img)| (*v, img)),
            });
        // 滚动截图时用 SetWindowRgn 挖掉选区内部，使鼠标滚轮与点击跨进程穿透到下方窗口
        // （仅靠 WM_NCHITTEST -> HTTRANSPARENT 在 Win32 中只对同线程窗口生效，跨进程会被忽略）。
        if let Some((hole_px, _, preview_rect, _)) = &scroll_snap {
            let hole_inner = hole_px.expand((2.0 * self.scale).round());
            let bar_px = bars.map(|b| {
                Rect::from_min_max(
                    pos2(b.main.min.x * self.scale, b.main.min.y * self.scale),
                    pos2(b.main.max.x * self.scale, b.main.max.y * self.scale),
                )
                .expand(2.0 * self.scale)
            });
            let preview_card = preview_rect.map(|r| r.expand(4.0 * self.scale));
            self.sync_scroll_region(hole_inner, bar_px, preview_card);
        }

        let view = FrameView {
            width: self.width,
            height: self.height,
            scale: self.scale,
            editing: self.editing.is_some(),
            edit_rect: self.editing.as_ref().map(|e| e.rect_px),
            edit_has_alpha: self.editing.as_ref().is_some_and(|e| e.has_alpha),
            selection: self.selection,
            highlight,
            marks: self.marks.items(),
            draft: self.draft.as_ref(),
            selected_mark: self.selected_mark,
            text_edit_rect: self.text_popup.as_ref().map(|t| t.rect_px),
            bars,
            bar_state,
            bar_hover: self.bar_hover.as_ref(),
            tip: self.tip.as_ref().map(|(t, _)| t.as_str()),
            magnifier,
            brush_cursor: self.brush_cursor_view(),
            scroll: scroll_view,
        };

        match self.renderer.render(&view) {
            Ok(true) => {}
            Ok(false) => {
                tracing::warn!("Windows 原生截屏遮罩检测到设备丢失，正在重建 Direct2D 目标");
                let edit_img = self.editing.as_ref().map(|e| e.image.as_ref());
                if let Err(err) = self.renderer.recreate(&self.capture.image, edit_img) {
                    tracing::error!("重建 Direct2D 渲染目标失败：{err:#}");
                    self.finish_with(SnipOutcome::Cancel);
                    return;
                }
                let _ = self.renderer.render(&view);
            }
            Err(err) => {
                tracing::warn!("Windows 原生截屏遮罩渲染失败：{err:#}");
            }
        }
    }

    fn finish_with(&mut self, outcome: SnipOutcome) {
        if self.outcome.is_some() {
            return;
        }
        self.text_popup.take();
        self.scroll.take();
        self.outcome = Some(outcome);
        unsafe {
            KillTimer(self.hwnd, TIMER_TIP);
            KillTimer(self.hwnd, TIMER_HEARTBEAT);
            // Copy/Cancel/Pin/CopyColor 先归还焦点再隐藏销毁，避免前台闪烁。
            if !matches!(
                self.outcome,
                Some(SnipOutcome::Save(_) | SnipOutcome::Ocr(_))
            ) && !self.previous_fg.is_null()
                && IsWindow(self.previous_fg) != 0
            {
                SetForegroundWindow(self.previous_fg);
            }
            ShowWindow(self.hwnd, SW_HIDE);
            DestroyWindow(self.hwnd);
        }
    }

    fn commit_text(&mut self) {
        let Some(popup) = self.text_popup.take() else {
            return;
        };
        let pos = popup.pos;
        let color = popup.color;
        let size = popup.size_px;
        let wrap = popup.wrap_px;
        let text = popup.close();
        if !text.trim().is_empty() {
            let extent = self.renderer.measure_text(&text, size, wrap);
            self.marks.push(Mark::Text {
                pos,
                text,
                color,
                size,
                wrap,
                extent,
            });
        }
    }

    fn sync_text_popup_size(&mut self) {
        let Some(popup) = &mut self.text_popup else {
            return;
        };
        let text = popup.text();
        let sample = if text.is_empty() { " " } else { &text };
        let extent = self
            .renderer
            .measure_text(sample, popup.size_px, popup.wrap_px);
        popup.resize_to_extent(extent);
    }

    fn begin_mark(&mut self, tool: Tool, point: Pos2) -> Option<Drag> {
        let width = self.style.size.points(tool) * self.scale;
        let color = self.style.color;
        self.draft = Some(match tool {
            Tool::Shape => Mark::Shape {
                rect: Rect::from_two_pos(point, point),
                ellipse: self.style.ellipse,
                color,
                width,
            },
            Tool::Arrow => Mark::Arrow {
                from: point,
                to: point,
                color,
                width,
            },
            Tool::Pen => Mark::Stroke {
                points: vec![point],
                color,
                width,
            },
            Tool::Marker => Mark::Stroke {
                points: vec![point],
                color: self.style.marker_color(),
                width,
            },
            Tool::Mosaic if self.style.blur => Mark::Shape {
                rect: Rect::from_two_pos(point, point),
                ellipse: false,
                color: toolbar::ACCENT,
                width: 1.5 * self.scale,
            },
            Tool::Mosaic => {
                let block = (MOSAIC_BLOCK_PT * self.scale).round();
                let (source, offset) = self.mark_source();
                Mark::Mosaic(Mosaic::new(source, point - offset, width, block)).shifted(offset)
            }
            Tool::Number => {
                let number = self.marks.next_number();
                self.marks.push(Mark::Number {
                    center: point,
                    number,
                    color,
                    radius: width,
                });
                return None;
            }
            Tool::Text => {
                if let Some(sel) = self.selection {
                    self.text_popup = TextPopup::open(
                        self.hwnd,
                        self.origin,
                        point,
                        color,
                        width,
                        sel,
                    );
                }
                return None;
            }
            Tool::Eraser => {
                self.marks.erase_at(point, self.eraser_reach());
                return Some(Drag::Erase);
            }
        });
        Some(Drag::Draw { start: point })
    }

    fn update_mark(&mut self, start: Pos2, point: Pos2) {
        let Some(selection) = self.selection else {
            return;
        };
        let point = point.clamp(selection.min, selection.max);
        match &mut self.draft {
            Some(Mark::Shape { rect, .. }) => *rect = Rect::from_two_pos(start, point),
            Some(Mark::Arrow { to, .. }) => *to = point,
            Some(Mark::Stroke { points, .. })
                if points
                    .last()
                    .is_none_or(|last| (point - *last).length() >= 1.0) =>
            {
                points.push(point);
            }
            Some(Mark::Mosaic(mosaic))
                if mosaic
                    .points
                    .last()
                    .is_none_or(|last| (point - *last).length() >= 1.0) =>
            {
                let (source, offset) = match &self.editing {
                    Some(editing) => (editing.image.as_ref(), editing.rect_px.min.to_vec2()),
                    None => (&self.capture.image, Vec2::ZERO),
                };
                let prev_len = mosaic.cells.len();
                let local = point - offset;
                mosaic.points.iter_mut().for_each(|p| *p -= offset);
                mosaic.extend(source, local);
                mosaic.points.iter_mut().for_each(|p| *p += offset);
                for (cell, _) in &mut mosaic.cells[prev_len..] {
                    *cell = cell.translate(offset);
                }
            }
            _ => {}
        }
    }

    fn commit_mark(&mut self) {
        let Some(mark) = self.draft.take() else {
            return;
        };
        if self.tool == Some(Tool::Mosaic) && self.style.blur {
            if let Mark::Shape { rect, .. } = mark {
                if rect.width() >= 4.0 && rect.height() >= 4.0 {
                    let (source, offset) = self.mark_source();
                    let sigma = self.style.size.blur_sigma() * self.scale;
                    self.marks
                        .push(Mark::Blur(Blur::new(source, rect, sigma, offset)));
                }
            }
            return;
        }
        let keep = match &mark {
            Mark::Shape { rect, .. } => rect.width() >= 2.0 && rect.height() >= 2.0,
            Mark::Arrow { from, to, .. } => (*to - *from).length() >= 4.0,
            _ => true,
        };
        if keep {
            self.marks.push(mark);
        }
    }

    fn start_redact(&mut self) {
        if self.redact.is_some() {
            return;
        }
        let Some(selection) = self.selection else {
            return;
        };
        let (image, offset) = if let Some(editing) = &self.editing {
            (editing.image.clone(), editing.rect_px.min.to_vec2())
        } else {
            (Arc::new(self.capture.crop(selection)), selection.min.to_vec2())
        };
        let bounds = Rect::from_min_size(
            Pos2::ZERO,
            vec2(image.width() as f32, image.height() as f32),
        );
        self.redact_gen = self.redact_gen.wrapping_add(1);
        let token = self.redact_gen;
        let (tx, rx) = mpsc::channel();
        let target_hwnd = self.hwnd as isize;
        let spawned = thread::Builder::new()
            .name("win32-snip-redact".into())
            .spawn(move || {
                let result = crate::platform::ocr::recognize(&image).map(|lines| {
                    let rects = redact::find_sensitive_rects(&lines, bounds);
                    (image, offset, rects)
                });
                let _ = tx.send(result);
                unsafe {
                    PostMessageW(target_hwnd as HWND, WM_REDACT_DONE, 0, 0);
                }
            });
        if spawned.is_ok() {
            self.redact = Some(RedactJob {
                token,
                receiver: rx,
            });
            self.show_tip("正在检测敏感信息…");
        } else {
            self.show_tip("无法启动敏感信息检测");
        }
    }

    fn poll_redact_done(&mut self) {
        let Some(job) = self.redact.take() else {
            return;
        };
        if job.token != self.redact_gen || self.selection.is_none() {
            return;
        }
        match job.receiver.try_recv() {
            Ok(Ok((image, offset, rects))) if !rects.is_empty() => {
                let count = rects.len();
                let block = (MOSAIC_BLOCK_PT * self.scale).round();
                let mosaic = Mosaic::from_rects_offset(&image, &rects, block, offset);
                self.marks.push(Mark::Mosaic(mosaic));
                self.show_tip(format!("已自动打码 {count} 处"));
            }
            Ok(Ok(_)) => self.show_tip("未检测到敏感信息"),
            Ok(Err(err)) => {
                tracing::warn!("原生遮罩自动打码失败：{err:#}");
                self.show_tip("检测失败，请重试");
            }
            Err(_) => self.show_tip("检测中断"),
        }
    }

    fn cancel_redact(&mut self) {
        self.redact_gen = self.redact_gen.wrapping_add(1);
        self.redact = None;
    }

    fn start_scroll(&mut self) {
        if !self.can_scroll() {
            return;
        }
        let Some(sel) = self.selection else {
            return;
        };
        self.commit_text();
        self.tool = None;
        self.draft = None;
        self.drag = None;
        self.bar_hover = None;
        self.scroll_region_key = None;
        self.scroll = Some(NativeScroll::start(self.hwnd, &self.capture, sel));
    }

    fn finish_scroll(&mut self, output: Output) {
        let Some(sel) = self.selection else {
            self.finish_with(SnipOutcome::Cancel);
            return;
        };
        let stitched = self.scroll.as_mut().and_then(NativeScroll::finish);
        self.scroll = None;
        self.clear_scroll_region();
        if output == Output::Cancel {
            self.finish_with(SnipOutcome::Cancel);
            return;
        }
        let image = stitched.unwrap_or_else(|| self.capture.crop(sel));
        let rect = Rect::from_min_size(sel.min, vec2(image.width() as f32, image.height() as f32));
        self.emit_output(output, image, rect);
    }

    /// 用 `SetWindowRgn` 从全屏遮罩中挖掉选区内部（保留选区外暗幕、边框、工具栏与预览卡），
    /// 让跨进程窗口（浏览器 / IDE / 资源管理器）直接收到鼠标点击、滚轮和滚动条拖动。
    fn sync_scroll_region(
        &mut self,
        hole: Rect,
        bar_px: Option<Rect>,
        preview_card: Option<Rect>,
    ) {
        let to_i32 = |r: Rect| {
            [
                r.min.x.floor() as i32,
                r.min.y.floor() as i32,
                r.max.x.ceil() as i32,
                r.max.y.ceil() as i32,
            ]
        };
        let key = (to_i32(hole), bar_px.map(to_i32), preview_card.map(to_i32));
        if self.scroll_region_key == Some(key) {
            return;
        }
        self.scroll_region_key = Some(key);
        let (hole_rc, bar_rc, preview_rc) = key;
        unsafe {
            let region = CreateRectRgn(0, 0, self.width as i32, self.height as i32);
            let hole_rgn = CreateRectRgn(hole_rc[0], hole_rc[1], hole_rc[2], hole_rc[3]);
            CombineRgn(region, region, hole_rgn, RGN_DIFF);
            DeleteObject(hole_rgn);
            for keep in [bar_rc, preview_rc].into_iter().flatten() {
                let keep_rgn = CreateRectRgn(keep[0], keep[1], keep[2], keep[3]);
                CombineRgn(region, region, keep_rgn, RGN_OR);
                DeleteObject(keep_rgn);
            }
            if SetWindowRgn(self.hwnd, region, 1) == 0 {
                DeleteObject(region);
                tracing::warn!("原生滚动截图：SetWindowRgn 失败");
            }
        }
    }

    fn clear_scroll_region(&mut self) {
        if self.scroll_region_key.take().is_some() {
            unsafe {
                let _ = SetWindowRgn(self.hwnd, null_mut(), 1);
            }
        }
    }

    fn apply_bar_action(&mut self, action: BarAction) {
        match action {
            BarAction::Tool(tool) => {
                self.commit_text();
                self.tool = (self.tool != Some(tool)).then_some(tool);
                self.selected_mark = None;
            }
            BarAction::Undo => {
                self.commit_text();
                self.marks.undo();
                self.selected_mark = None;
            }
            BarAction::Redo => {
                self.commit_text();
                self.marks.redo();
                self.selected_mark = None;
            }
            BarAction::AutoRedact => {
                self.commit_text();
                self.start_redact();
            }
            BarAction::Scroll => self.start_scroll(),
            BarAction::Output(output) => {
                if self.scroll.is_some() {
                    self.finish_scroll(output);
                } else {
                    self.execute_output(output);
                }
            }
            BarAction::Size(size) => {
                self.style.size = size;
                if let Some(popup) = &mut self.text_popup {
                    popup.update_style(self.style.color, size.points(Tool::Text) * self.scale);
                    self.sync_text_popup_size();
                }
            }
            BarAction::Ellipse(e) => self.style.ellipse = e,
            BarAction::Blur(b) => self.style.blur = b,
            BarAction::Color(color) => {
                self.style.color = color;
                if let Some(popup) = &mut self.text_popup {
                    popup.update_style(color, popup.size_px);
                }
            }
        }
    }

    fn execute_output(&mut self, output: Output) {
        if output == Output::Cancel {
            self.finish_with(SnipOutcome::Cancel);
            return;
        }
        self.commit_text();
        self.commit_mark();
        self.selected_mark = None;
        let rect = self.selection.unwrap_or_else(|| self.target(self.pointer));

        if let Some(editing) = self.editing.as_ref().filter(|_| self.marks.is_empty()) {
            crate::diagnostics::record_snip_export(false);
            let image = (*editing.image).clone();
            self.emit_output(output, image, rect);
            return;
        }
        if self.selection.is_some() && !self.marks.is_empty() {
            crate::diagnostics::record_snip_export(true);
            match self.renderer.export_annotated(
                rect,
                self.editing.as_ref().map(|e| e.rect_px),
                self.editing.as_ref().is_some_and(|e| e.has_alpha),
                self.marks.items(),
            ) {
                Ok(image) => self.emit_output(output, image, rect),
                Err(err) => {
                    tracing::warn!("Direct2D 离屏标注导出失败，回退无标注裁剪：{err:#}");
                    let image = self.capture.crop(rect);
                    self.emit_output(output, image, rect);
                }
            }
            return;
        }
        crate::diagnostics::record_snip_export(false);
        let image = self.capture.crop(rect);
        self.emit_output(output, image, rect);
    }

    fn emit_output(&mut self, output: Output, image: RgbaImage, rect_px: Rect) {
        let outcome = match output {
            Output::Cancel => SnipOutcome::Cancel,
            Output::Copy => SnipOutcome::Copy(image),
            Output::Save => SnipOutcome::Save(image),
            Output::Ocr => SnipOutcome::Ocr(image),
            Output::Pin => {
                let frame = ScreenRect::new(
                    f64::from(self.origin[0]) + f64::from(rect_px.min.x.floor()),
                    f64::from(self.origin[1]) + f64::from(rect_px.min.y.floor()),
                    f64::from(rect_px.width().round().max(1.0)),
                    f64::from(rect_px.height().round().max(1.0)),
                );
                SnipOutcome::Pin {
                    image,
                    frame,
                    scale: self.scale,
                }
            }
        };
        self.finish_with(outcome);
    }

    fn update_hover(&mut self, point_px: Pos2) {
        self.bar_hover = self
            .current_bars()
            .and_then(|bars| toolbar::hit_test(&bars, &self.bar_state(), self.px_to_pt(point_px)));
    }

    fn cursor_resource(&self) -> *const u16 {
        if self.bar_hover.is_some()
            || self
                .pointer
                .is_some_and(|p| self.over_bar(p))
        {
            return IDC_HAND;
        }
        if self.scroll.is_some() {
            return IDC_ARROW;
        }
        let handle = self
            .selection
            .zip(self.pointer)
            .filter(|_| self.editing.is_none())
            .and_then(|(sel, p)| snip::hit(sel, p, HANDLE_TOLERANCE_PT * self.scale));
        let inside = self
            .selection
            .zip(self.pointer)
            .is_some_and(|(sel, p)| sel.contains(p));
        let resize_cursor = |h: Handle| match h {
            Handle::Move => IDC_SIZEALL,
            Handle::Left | Handle::Right => IDC_SIZEWE,
            Handle::Top | Handle::Bottom => IDC_SIZENS,
            Handle::TopLeft | Handle::BottomRight => IDC_SIZENWSE,
            Handle::TopRight | Handle::BottomLeft => IDC_SIZENESW,
        };
        if let Some(Drag::Adjust { handle, .. }) = self.drag {
            return resize_cursor(handle);
        }
        if let Some(h) = handle.filter(|h| *h != Handle::Move) {
            return resize_cursor(h);
        }
        if let Some(tool) = self.tool {
            return match tool {
                _ if !inside => IDC_ARROW,
                Tool::Text => IDC_IBEAM,
                _ => IDC_CROSS,
            };
        }
        if self.selection.is_some() {
            if inside && self.editing.is_none() {
                IDC_SIZEALL
            } else {
                IDC_ARROW
            }
        } else {
            IDC_CROSS
        }
    }

    fn on_lbutton_down(&mut self, point: Pos2) {
        self.shift_tap = false;
        self.pointer = Some(point);
        self.update_hover(point);
        if let Some(hit) = self.bar_hover.clone() {
            if hit.enabled {
                self.apply_bar_action(hit.action);
            }
            if self.outcome.is_none() {
                self.redraw();
            }
            return;
        }
        if self.scroll.is_some() {
            return;
        }
        if self.text_popup.is_some() {
            self.commit_text();
        }
        self.drag = match self.selection {
            Some(sel) => {
                let hit = snip::hit(sel, point, HANDLE_TOLERANCE_PT * self.scale)
                    .filter(|_| self.editing.is_none());
                match (self.tool, hit) {
                    (_, Some(handle)) if handle != Handle::Move => Some(Drag::Adjust {
                        handle,
                        start: point,
                        rect: sel,
                    }),
                    (Some(tool), _) if sel.contains(point) => {
                        self.selected_mark = None;
                        self.begin_mark(tool, point)
                    }
                    (None, _) if sel.contains(point) => {
                        if let Some(idx) = self.marks.hit_index(point, 4.0 * self.scale) {
                            self.selected_mark = Some(idx);
                            Some(Drag::MoveMark {
                                index: idx,
                                last: point,
                                checkpointed: false,
                            })
                        } else {
                            self.selected_mark = None;
                            (hit == Some(Handle::Move)).then_some(Drag::Adjust {
                                handle: Handle::Move,
                                start: point,
                                rect: sel,
                            })
                        }
                    }
                    _ => {
                        self.selected_mark = None;
                        None
                    }
                }
            }
            None => Some(Drag::Pending { start: point }),
        };
        if self.drag.is_some() {
            unsafe {
                SetCapture(self.hwnd);
            }
        }
        self.redraw();
    }

    fn on_mouse_move(&mut self, point: Pos2) {
        self.pointer = Some(point);
        if self.drag.is_none() {
            self.update_hover(point);
        } else {
            self.bar_hover = None;
        }
        let bounds = self.capture.bounds();
        match self.drag {
            Some(Drag::Pending { start })
                if (point - start).length() > DRAG_THRESHOLD_PT * self.scale =>
            {
                self.drag = Some(Drag::Create { start });
                self.selection = Some(snip::rect_between(start, point, bounds));
            }
            Some(Drag::Create { start }) => {
                self.selection = Some(snip::rect_between(start, point, bounds));
            }
            Some(Drag::Adjust {
                handle,
                start,
                rect,
            }) => {
                self.selection = Some(snip::drag_handle(rect, handle, point - start, bounds));
            }
            Some(Drag::MoveMark {
                index,
                last,
                checkpointed,
            }) => {
                let delta = point - last;
                if delta.length_sq() > 0.0 {
                    if !checkpointed {
                        self.marks.checkpoint();
                    }
                    if let Some(mark) = self.marks.items_mut().get_mut(index) {
                        mark.translate(delta);
                    }
                    self.drag = Some(Drag::MoveMark {
                        index,
                        last: point,
                        checkpointed: true,
                    });
                }
            }
            Some(Drag::Draw { start }) => self.update_mark(start, point),
            Some(Drag::Erase) => {
                let reach = self.eraser_reach();
                self.marks.erase_at(point, reach);
            }
            _ => {}
        }
        self.redraw();
    }

    fn on_lbutton_up(&mut self, point: Pos2) {
        self.pointer = Some(point);
        if self.drag.is_some() {
            unsafe {
                ReleaseCapture();
            }
        }
        match self.drag.take() {
            Some(Drag::Pending { .. }) => self.selection = Some(self.target(Some(point))),
            Some(Drag::Draw { .. }) => self.commit_mark(),
            _ => {}
        }
        self.update_hover(point);
        self.redraw();
    }

    fn on_lbutton_dblclk(&mut self, point: Pos2) {
        if self.scroll.is_some() || self.over_bar(point) {
            return;
        }
        if self.tool.is_none() && self.selection.is_some_and(|s| s.contains(point)) {
            self.drag = None;
            self.execute_output(Output::Copy);
        }
    }

    fn on_rbutton_up(&mut self) {
        self.shift_tap = false;
        if self.scroll.is_some() {
            self.finish_scroll(Output::Cancel);
            return;
        }
        if self.text_popup.is_some() {
            self.commit_text();
        } else if self.tool.is_some() {
            self.tool = None;
            self.draft = None;
            self.drag = None;
        } else if self.selected_mark.take().is_some() {
            self.drag = None;
        } else if self.selection.is_some() && self.editing.is_none() {
            self.selection = None;
            self.drag = None;
            self.draft = None;
            self.marks = Marks::default();
            self.bar_hover = None;
            self.cancel_redact();
        } else {
            self.finish_with(SnipOutcome::Cancel);
            return;
        }
        self.redraw();
    }

    fn on_key_down(&mut self, vk: u16) {
        if vk == VK_SHIFT {
            if !self.shift_down {
                self.shift_down = true;
                self.shift_tap = true;
            }
            return;
        }
        self.shift_tap = false;
        let ctrl = unsafe { GetKeyState(VK_CONTROL as i32) < 0 };
        let shift = unsafe { GetKeyState(VK_SHIFT as i32) < 0 };

        if self.scroll.is_some() {
            match vk {
                VK_ESCAPE => self.finish_scroll(Output::Cancel),
                VK_RETURN => self.finish_scroll(Output::Copy),
                0x43 if ctrl => self.finish_scroll(Output::Copy), // C
                0x54 if ctrl => self.finish_scroll(Output::Pin),  // T
                0x53 if ctrl => self.finish_scroll(Output::Save), // S
                0x45 if ctrl => self.finish_scroll(Output::Ocr),  // E
                _ => {}
            }
            return;
        }

        if self.text_popup.is_some() {
            if vk == VK_ESCAPE || (ctrl && vk == VK_RETURN) {
                self.commit_text();
                self.redraw();
            }
            return;
        }

        if vk == VK_DELETE || vk == VK_BACK {
            if let Some(idx) = self.selected_mark.take() {
                self.marks.remove(idx);
                self.redraw();
                return;
            }
        }
        if vk == VK_ESCAPE {
            if self.selected_mark.take().is_some() {
                self.redraw();
                return;
            }
            self.finish_with(SnipOutcome::Cancel);
            return;
        }
        if ctrl && vk == 0x5A {
            // Ctrl+Z / Ctrl+Shift+Z
            if shift {
                self.marks.redo();
            } else {
                self.marks.undo();
            }
            self.selected_mark = None;
            self.redraw();
            return;
        }
        if ctrl && vk == 0x59 {
            // Ctrl+Y
            self.marks.redo();
            self.selected_mark = None;
            self.redraw();
            return;
        }
        if let Some(sel) = self.selection.filter(|_| self.editing.is_none()) {
            let delta = match vk {
                VK_LEFT => Some(vec2(-1.0, 0.0)),
                VK_RIGHT => Some(vec2(1.0, 0.0)),
                VK_UP => Some(vec2(0.0, -1.0)),
                VK_DOWN => Some(vec2(0.0, 1.0)),
                _ => None,
            };
            if let Some(delta) = delta {
                self.selection = Some(snip::nudge(sel, delta, shift, self.capture.bounds()));
                self.redraw();
                return;
            }
        }
        if vk == VK_RETURN || (ctrl && vk == 0x43) {
            self.execute_output(Output::Copy);
            return;
        }
        if ctrl && vk == 0x54 {
            self.execute_output(Output::Pin);
            return;
        }
        if ctrl && vk == 0x53 {
            self.execute_output(Output::Save);
            return;
        }
        if ctrl && vk == 0x45 && self.editing.is_none() {
            self.execute_output(Output::Ocr);
            return;
        }
        if !ctrl && vk == 0x43 && self.shows_magnifier() {
            if let Some(rgba) = self.pointer.and_then(|p| self.capture.pixel(p)) {
                let text = self.color_text(rgba);
                self.finish_with(SnipOutcome::CopyColor(text));
            }
        }
    }

    fn on_key_up(&mut self, vk: u16) {
        if vk == VK_SHIFT {
            let tapped = self.shift_down && self.shift_tap;
            self.shift_down = false;
            self.shift_tap = false;
            if tapped && self.shows_magnifier() {
                self.rgb = !self.rgb;
                self.redraw();
            }
        }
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
                hCursor: LoadCursorW(null_mut(), IDC_CROSS),
                lpszClassName: name.as_ptr(),
                ..zeroed()
            };
            RegisterClassExW(&wc);
        }
    });
}

fn client_cursor(hwnd: HWND) -> Option<Pos2> {
    let mut pt = POINT { x: 0, y: 0 };
    if unsafe { GetCursorPos(&mut pt) } == 0 {
        return None;
    }
    if unsafe { ScreenToClient(hwnd, &mut pt) } == 0 {
        return None;
    }
    Some(pos2(pt.x as f32, pt.y as f32))
}

fn lparam_point(lparam: LPARAM) -> Pos2 {
    let x = (lparam & 0xFFFF) as i16 as f32;
    let y = ((lparam >> 16) & 0xFFFF) as i16 as f32;
    pos2(x, y)
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SessionState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *ptr;
    match msg {
        WM_SETCURSOR => {
            if (lparam as u32 & 0xFFFF) == HTCLIENT {
                if let Some(p) = client_cursor(hwnd) {
                    st.pointer = Some(p);
                    if st.drag.is_none() {
                        st.update_hover(p);
                    }
                }
                if st.brush_cursor_view().is_some() {
                    SetCursor(null_mut());
                    return 1;
                }
                let res = st.cursor_resource();
                SetCursor(LoadCursorW(null_mut(), res));
                return 1;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_LBUTTONDOWN => {
            st.on_lbutton_down(lparam_point(lparam));
            0
        }
        WM_LBUTTONDBLCLK => {
            st.on_lbutton_dblclk(lparam_point(lparam));
            0
        }
        WM_MOUSEMOVE => {
            st.on_mouse_move(lparam_point(lparam));
            0
        }
        WM_LBUTTONUP => {
            st.on_lbutton_up(lparam_point(lparam));
            0
        }
        WM_RBUTTONUP => {
            st.on_rbutton_up();
            0
        }
        WM_KEYDOWN => {
            st.on_key_down(wparam as u16);
            0
        }
        WM_KEYUP => {
            st.on_key_up(wparam as u16);
            0
        }
        WM_TEXT_CHANGED => {
            st.sync_text_popup_size();
            st.redraw();
            0
        }
        WM_TEXT_COMMIT => {
            st.commit_text();
            st.redraw();
            0
        }
        WM_SCROLL_UPDATE => {
            st.redraw();
            0
        }
        WM_REDACT_DONE => {
            st.poll_redact_done();
            st.redraw();
            0
        }
        WM_TIMER if wparam == TIMER_TIP => {
            KillTimer(hwnd, TIMER_TIP);
            st.tip = None;
            st.redraw();
            0
        }
        WM_TIMER if wparam == TIMER_HEARTBEAT => {
            touch_heartbeat();
            0
        }
        WM_CLOSE => {
            st.finish_with(SnipOutcome::Cancel);
            0
        }
        WM_DESTROY => {
            KillTimer(hwnd, TIMER_TIP);
            KillTimer(hwnd, TIMER_HEARTBEAT);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
