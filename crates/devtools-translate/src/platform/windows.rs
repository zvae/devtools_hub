use crate::{HostServices, TranslateEvent, TranslateSettings, WindowEvent};
use anyhow::{Context, Result};
use raw_window_handle::{
    HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle,
};
use std::{
    mem::zeroed,
    num::NonZeroIsize,
    ptr::{null, null_mut},
    rc::Rc,
    sync::{Arc, Once},
};
mod frame;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    System::{
        LibraryLoader::GetModuleHandleW,
        Threading::{AttachThreadInput, GetCurrentThreadId},
    },
    UI::{
        HiDpi::{
            AdjustWindowRectExForDpi, GetDpiForSystem, GetDpiForWindow, GetSystemMetricsForDpi,
        },
        Input::KeyboardAndMouse::{GetAsyncKeyState, ReleaseCapture, SetFocus, VK_LBUTTON},
        WindowsAndMessaging::*,
    },
};

// 窗口按钮和标题栏全部由 toolbar.html 绘制，只保留系统缩放与窗口菜单能力。
const WINDOW_STYLE: u32 = (WS_OVERLAPPEDWINDOW & !WS_CAPTION) | WS_CLIPCHILDREN;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}
struct Callbacks {
    frame: frame::Frame,
    host: Arc<dyn HostServices>,
    module_generation: u64,
    generation: u64,
    resize: super::ResizeCallback,
}
impl Callbacks {
    fn post(&self, event: WindowEvent) {
        self.host.post_event(TranslateEvent::Window {
            module_generation: self.module_generation,
            generation: self.generation,
            event,
        });
    }
}
pub(super) struct NativeWindow {
    hwnd: HWND,
    _callbacks: Box<Callbacks>,
}
impl NativeWindow {
    pub fn new(
        settings: &TranslateSettings,
        module_generation: u64,
        generation: u64,
        host: Arc<dyn HostServices>,
        resize: super::ResizeCallback,
    ) -> Result<Self> {
        static REGISTER: Once = Once::new();
        let class = wide("DevToolsTranslateWindow");
        let title = wide("翻译 · DevTools Hub");
        let mut callbacks = Box::new(Callbacks {
            frame: frame::Frame::default(),
            host,
            module_generation,
            generation,
            resize,
        });
        unsafe {
            let instance = GetModuleHandleW(null());
            REGISTER.call_once(|| {
                let mut class_info: WNDCLASSW = zeroed();
                class_info.lpfnWndProc = Some(window_proc);
                class_info.style = CS_DBLCLKS;
                class_info.hInstance = instance;
                class_info.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
                class_info.hbrBackground = windows_sys::Win32::Graphics::Gdi::GetStockObject(
                    windows_sys::Win32::Graphics::Gdi::BLACK_BRUSH,
                );
                class_info.lpszClassName = class.as_ptr();
                RegisterClassW(&class_info);
            });
            let dpi = GetDpiForSystem().max(96);
            let scale = f64::from(dpi) / 96.0;
            let [width, height] = settings
                .window_size
                .map(|value| (value * scale).round() as i32);
            let mut rect = RECT {
                left: 0,
                top: 0,
                right: width,
                bottom: height,
            };
            AdjustWindowRectExForDpi(&mut rect, WINDOW_STYLE, 0, 0, dpi);
            rect.top = 0; // HTML 顶栏从窗口顶部开始，不保留系统标题栏。
            let area = callbacks
                .host
                .cursor_monitor()
                .unwrap_or([0.0, 0.0, 1920.0, 1080.0]);
            let [x, y] = settings.window_position.unwrap_or([
                area[0] + (area[2] - f64::from(rect.right - rect.left)) / 2.0,
                area[1] + (area[3] - f64::from(rect.bottom - rect.top)) / 2.0,
            ]);
            let hwnd = CreateWindowExW(
                0,
                class.as_ptr(),
                title.as_ptr(),
                WINDOW_STYLE,
                x as i32,
                y as i32,
                rect.right - rect.left,
                rect.bottom - rect.top,
                null_mut(),
                null_mut(),
                instance,
                (&mut *callbacks as *mut Callbacks).cast(),
            );
            anyhow::ensure!(
                !hwnd.is_null(),
                "创建翻译窗口失败：{}",
                std::io::Error::last_os_error()
            );
            // 已移除的显示器上保存的位置退回当前工作区。
            use windows_sys::Win32::Graphics::Gdi::{MonitorFromRect, MONITOR_DEFAULTTONULL};
            let mut frame: RECT = zeroed();
            GetWindowRect(hwnd, &mut frame);
            if MonitorFromRect(&frame, MONITOR_DEFAULTTONULL).is_null() {
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    area[0] as i32 + 40,
                    area[1] as i32 + 40,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            let this = Self {
                hwnd,
                _callbacks: callbacks,
            };
            this._callbacks.frame.update(hwnd);
            SetWindowPos(
                hwnd,
                null_mut(),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
            this.set_pinned(settings.pinned);
            Ok(this)
        }
    }
    fn scale(&self) -> f64 {
        unsafe { f64::from(GetDpiForWindow(self.hwnd).max(96)) / 96.0 }
    }
    #[cfg(windows)]
    pub fn layout_toolbar(&self, view: &wry::WebView) -> Result<()> {
        use wry::WebViewExtWindows;
        self._callbacks.frame.clip_toolbar(self.hwnd, view.hwnd().0)
    }
    pub fn set_theme(&self, background: u32) {
        self._callbacks.frame.set_theme(self.hwnd, background);
    }
    pub fn show(&self) {
        unsafe {
            ShowWindow(
                self.hwnd,
                if IsIconic(self.hwnd) != 0 {
                    SW_RESTORE
                } else {
                    SW_SHOW
                },
            );
            // 与宿主面板保持一致，临时连接前台线程的输入队列。
            let foreground_thread = GetWindowThreadProcessId(GetForegroundWindow(), null_mut());
            let current_thread = GetCurrentThreadId();
            let attached = foreground_thread != 0
                && foreground_thread != current_thread
                && AttachThreadInput(current_thread, foreground_thread, 1) != 0;
            BringWindowToTop(self.hwnd);
            SetForegroundWindow(self.hwnd);
            SetFocus(self.hwnd);
            if attached {
                AttachThreadInput(current_thread, foreground_thread, 0);
            }
        }
    }
    pub fn is_focused(&self) -> bool {
        unsafe { GetForegroundWindow() == self.hwnd && IsIconic(self.hwnd) == 0 }
    }
    pub fn hide(&self) {
        unsafe {
            ShowWindow(self.hwnd, SW_HIDE);
        }
    }
    pub fn start_drag(&self, _grab: [f64; 2]) -> bool {
        unsafe {
            if IsWindowVisible(self.hwnd) != 0 && GetAsyncKeyState(i32::from(VK_LBUTTON)) < 0 {
                let mut point = zeroed();
                GetCursorPos(&mut point);
                let position = ((point.x as u16 as u32) | ((point.y as u16 as u32) << 16)) as isize;
                ReleaseCapture();
                SendMessageW(self.hwnd, WM_NCLBUTTONDOWN, HTCAPTION as usize, position);
            }
        }
        false // 系统移动循环结束后才返回，ROOT 不需要另起拖动计时器。
    }
    pub fn poll_drag(&self) -> bool {
        false
    }
    pub fn toggle_maximize(&self) {
        unsafe {
            ShowWindow(
                self.hwnd,
                if IsZoomed(self.hwnd) != 0 {
                    SW_RESTORE
                } else {
                    SW_MAXIMIZE
                },
            );
        }
    }
    pub fn minimize(&self) {
        unsafe {
            ShowWindow(self.hwnd, SW_MINIMIZE);
        }
    }
    pub fn set_pinned(&self, pinned: bool) {
        unsafe {
            SetWindowPos(
                self.hwnd,
                if pinned { HWND_TOPMOST } else { HWND_NOTOPMOST },
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
    pub fn client_size(&self) -> [f64; 2] {
        unsafe {
            let mut rect: RECT = zeroed();
            GetClientRect(self.hwnd, &mut rect);
            [
                f64::from(rect.right) / self.scale(),
                f64::from(rect.bottom) / self.scale(),
            ]
        }
    }
    pub fn geometry(&self) -> Option<([f64; 2], [f64; 2])> {
        unsafe {
            if IsIconic(self.hwnd) != 0 {
                return None;
            }
            let mut rect: RECT = zeroed();
            GetWindowRect(self.hwnd, &mut rect);
            Some((
                self.client_size(),
                [f64::from(rect.left), f64::from(rect.top)],
            ))
        }
    }
    #[cfg(windows)]
    pub fn menu(&self, menu: &tray_icon::menu::Menu) {
        use tray_icon::menu::ContextMenu;
        unsafe {
            menu.show_context_menu_for_hwnd(self.hwnd as isize, None);
        }
    }
}
impl HasWindowHandle for NativeWindow {
    fn window_handle(&self) -> std::result::Result<WindowHandle<'_>, HandleError> {
        let handle = Win32WindowHandle::new(
            NonZeroIsize::new(self.hwnd as isize).ok_or(HandleError::Unavailable)?,
        );
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(handle)) })
    }
}
impl Drop for NativeWindow {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.hwnd);
        }
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        if message == WM_NCCREATE {
            let create = &*(lparam as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
        }
        let callbacks = (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Callbacks).as_ref();
        match message {
            WM_NCCALCSIZE => {
                let rect = if wparam != 0 {
                    std::ptr::addr_of_mut!((*(lparam as *mut NCCALCSIZE_PARAMS)).rgrc[0])
                } else {
                    lparam as *mut RECT
                };
                let top = (*rect).top;
                DefWindowProcW(hwnd, message, wparam, lparam);
                (*rect).top = top;
                if IsZoomed(hwnd) != 0 {
                    let dpi = GetDpiForWindow(hwnd).max(96);
                    (*rect).top += GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi)
                        + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
                }
                return 0;
            }
            WM_NCHITTEST => {
                if let Some(hit) = frame::top_hit_test(hwnd, lparam) {
                    return hit;
                }
            }
            WM_ACTIVATE | WM_DWMCOMPOSITIONCHANGED => {
                if let Some(callbacks) = callbacks {
                    callbacks.frame.update(hwnd);
                }
            }
            WM_PAINT => {
                if let Some(callbacks) = callbacks {
                    callbacks.frame.paint(hwnd);
                    return 0;
                }
            }
            WM_MOVE => {
                if let Some(callbacks) = callbacks {
                    let mut rect = RECT::default();
                    GetClientRect(hwnd, &mut rect);
                    let scale = f64::from(GetDpiForWindow(hwnd).max(96)) / 96.0;
                    (callbacks.resize)([
                        f64::from(rect.right) / scale,
                        f64::from(rect.bottom) / scale,
                    ]);
                }
            }
            WM_CLOSE => {
                if let Some(callbacks) = callbacks {
                    callbacks.post(WindowEvent::Close);
                }
                return 0;
            }
            WM_SIZE if wparam != SIZE_MINIMIZED as usize => {
                if let Some(callbacks) = callbacks {
                    let mut rect: RECT = zeroed();
                    if GetClientRect(hwnd, &mut rect) != 0 {
                        let scale = f64::from(GetDpiForWindow(hwnd).max(96)) / 96.0;
                        (callbacks.resize)([
                            f64::from(rect.right) / scale,
                            f64::from(rect.bottom) / scale,
                        ]);
                    }
                    callbacks.post(WindowEvent::GeometryChanged);
                }
            }
            WM_EXITSIZEMOVE => {
                if let Some(callbacks) = callbacks {
                    callbacks.post(WindowEvent::GeometryChanged);
                }
            }
            WM_DPICHANGED => {
                if let Some(callbacks) = callbacks {
                    callbacks.frame.update(hwnd);
                }
                let rect = &*(lparam as *const RECT);
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                if let Some(callbacks) = callbacks {
                    callbacks.post(WindowEvent::GeometryChanged);
                }
                return 0;
            }
            WM_GETMINMAXINFO => {
                let info = &mut *(lparam as *mut MINMAXINFO);
                let dpi = GetDpiForWindow(hwnd).max(96);
                let scale = f64::from(dpi) / 96.0;
                let mut rect = RECT {
                    left: 0,
                    top: 0,
                    right: (640.0 * scale) as i32,
                    bottom: (460.0 * scale) as i32,
                };
                AdjustWindowRectExForDpi(&mut rect, WINDOW_STYLE, 0, 0, dpi);
                rect.top = 0;
                info.ptMinTrackSize.x = rect.right - rect.left;
                info.ptMinTrackSize.y = rect.bottom - rect.top;
                return 0;
            }
            WM_NCDESTROY => {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            }
            _ => {}
        }
        DefWindowProcW(hwnd, message, wparam, lparam)
    }
}

#[cfg(windows)]
pub(super) fn clear_cache(
    view: Rc<wry::WebView>,
    native: Rc<NativeWindow>,
    generation: u64,
    storage: Arc<crate::StorageCoordinator>,
    host: Arc<dyn HostServices>,
) -> Result<u64> {
    use webview2_com::{
        ClearBrowsingDataCompletedHandler,
        Microsoft::Web::WebView2::Win32::{
            ICoreWebView2Profile2, ICoreWebView2_13, COREWEBVIEW2_BROWSING_DATA_KINDS_DISK_CACHE,
        },
    };
    use windows::core::Interface;
    use wry::WebViewExtWindows;
    let environment = view.environment();
    let webview: ICoreWebView2_13 = view
        .webview()
        .cast()
        .context("请更新 WebView2 Runtime 后清理缓存")?;
    let profile: ICoreWebView2Profile2 = unsafe { webview.Profile()?.cast()? };
    let (id, _) = storage.begin()?;
    let coordinator = storage.clone();
    let profile_lease = profile.clone();
    let callback = ClearBrowsingDataCompletedHandler::create(Box::new(move |result| {
        // 同时保活 profile、控制器和父 HWND；禁用模块不能中断正在清理的回调。
        let _lease = (view, profile_lease, environment, native);
        coordinator.finish(
            id,
            generation,
            crate::StorageClearKind::Cache,
            &host,
            result.err().map(|error| error.to_string()),
        );
        Ok(())
    }));
    if let Err(error) =
        unsafe { profile.ClearBrowsingData(COREWEBVIEW2_BROWSING_DATA_KINDS_DISK_CACHE, &callback) }
    {
        storage.complete(id);
        return Err(error.into());
    }
    Ok(id)
}
