//! 原生截屏遮罩的独立 owned `WS_POPUP` 文字标注输入框（支持原生中文 IME）。
//!
//! DirectComposition / Direct2D 交换链之上不能稳定叠加标准子控件 `EDIT`；
//! 这里为文字输入创建一个独立的无边框 `WS_POPUP` owned 窗口并在内部承载原生多行 `EDIT`，
//! 既完全隔离绘制冲突，又能让微软拼音 / 搜狗 / 微信输入法候选框精确定位在光标旁。

use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::Once;

use egui::{pos2, vec2, Color32, Pos2, Rect};
use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateFontW, CreateSolidBrush, DeleteObject, SetBkColor, SetTextColor, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, FF_DONTCARE, FW_NORMAL, HBRUSH, HDC,
    HFONT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, SetFocus, VK_CONTROL, VK_ESCAPE, VK_RETURN,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW,
    GetWindowTextLengthW, GetWindowTextW, LoadCursorW, PostMessageW, RegisterClassExW,
    SendMessageW, SetWindowLongPtrW, SetWindowPos, ShowWindow, ES_AUTOVSCROLL, ES_LEFT,
    ES_MULTILINE, GWLP_USERDATA, GWLP_WNDPROC, HWND_TOPMOST, IDC_IBEAM, SWP_NOACTIVATE,
    SWP_NOMOVE, SW_SHOW, WM_APP, WM_CHAR, WM_COMMAND, WM_CTLCOLOREDIT, WM_DESTROY, WM_KEYDOWN,
    WM_KILLFOCUS, WM_SETFONT, WNDCLASSEXW, WNDPROC, WS_CHILD, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_POPUP, WS_VISIBLE,
};

use crate::platform::windows::wide;

const HOST_CLASS: &str = "DevToolsHubNativeSnipTextHost";
const EN_CHANGE: u32 = 0x0300;
const EN_KILLFOCUS: u32 = 0x0200;

/// 宿主窗口通知遮罩提交文字输入的自定义消息。
pub(super) const WM_TEXT_COMMIT: u32 = WM_APP + 41;
/// 宿主窗口通知遮罩文字内容变更（便于重新测量并调整弹窗尺寸）。
pub(super) const WM_TEXT_CHANGED: u32 = WM_APP + 42;

static REGISTER_HOST: Once = Once::new();

struct HostData {
    owner: HWND,
    text_color: COLORREF,
    bg_brush: HBRUSH,
}

struct EditSubclass {
    owner: HWND,
    orig_proc: WNDPROC,
}

/// 正在编辑中的原生文字弹窗。
pub(super) struct TextPopup {
    pub pos: Pos2,
    pub color: Color32,
    pub size_px: f32,
    pub wrap_px: f32,
    pub rect_px: Rect,
    host: HWND,
    edit: HWND,
    font: HFONT,
}

impl TextPopup {
    /// 在选区内的 `pos`（相对遮罩左上角的物理像素）弹出原生多行文字输入窗。
    pub(super) fn open(
        owner: HWND,
        screen_origin: [i32; 2],
        pos: Pos2,
        color: Color32,
        size_px: f32,
        selection_px: Rect,
    ) -> Option<Self> {
        register_host_class();
        let wrap_px = (selection_px.right() - pos.x - 4.0).max(size_px * 2.0);
        let init_w = (size_px * 6.0).min(wrap_px).max(size_px * 2.0);
        let init_h = (size_px * 1.45).ceil().max(24.0);
        let rect_px = Rect::from_min_size(pos, vec2(init_w, init_h));

        let host_class = wide(HOST_CLASS);
        let bg_color = backdrop_for(color);
        let host_data = Box::new(HostData {
            owner,
            text_color: rgb_to_colorref(color),
            bg_brush: unsafe { CreateSolidBrush(bg_color) },
        });
        let raw_host = Box::into_raw(host_data);

        let x = screen_origin[0] + pos.x.round() as i32;
        let y = screen_origin[1] + pos.y.round() as i32;
        let w = init_w.ceil() as i32;
        let h = init_h.ceil() as i32;

        let host = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                host_class.as_ptr(),
                null(),
                WS_POPUP,
                x,
                y,
                w,
                h,
                owner,
                null_mut(),
                GetModuleHandleW(null()),
                raw_host.cast(),
            )
        };
        if host.is_null() {
            unsafe {
                let data = Box::from_raw(raw_host);
                if !data.bg_brush.is_null() {
                    DeleteObject(data.bg_brush);
                }
            }
            return None;
        }

        let edit_class = wide("EDIT");
        let edit = unsafe {
            CreateWindowExW(
                0,
                edit_class.as_ptr(),
                null(),
                WS_CHILD | WS_VISIBLE | ES_MULTILINE as u32 | ES_AUTOVSCROLL as u32 | ES_LEFT as u32,
                0,
                0,
                w,
                h,
                host,
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            )
        };
        if edit.is_null() {
            unsafe {
                DestroyWindow(host);
            }
            return None;
        }

        let font = create_font(size_px);
        unsafe {
            if !font.is_null() {
                SendMessageW(edit, WM_SETFONT, font as WPARAM, 1);
            }
            let prev_raw =
                SetWindowLongPtrW(edit, GWLP_WNDPROC, edit_subclass_proc as *const () as isize);
            let orig_proc: WNDPROC = std::mem::transmute(prev_raw);
            let sub = Box::into_raw(Box::new(EditSubclass { owner, orig_proc }));
            SetWindowLongPtrW(edit, GWLP_USERDATA, sub as isize);

            ShowWindow(host, SW_SHOW);
            SetFocus(edit);
        }

        Some(Self {
            pos,
            color,
            size_px,
            wrap_px,
            rect_px,
            host,
            edit,
            font,
        })
    }

    pub(super) fn text(&self) -> String {
        unsafe {
            let len = GetWindowTextLengthW(self.edit);
            if len <= 0 {
                return String::new();
            }
            let mut buf = vec![0u16; len as usize + 1];
            let got = GetWindowTextW(self.edit, buf.as_mut_ptr(), buf.len() as i32);
            String::from_utf16_lossy(&buf[..got.max(0) as usize]).replace("\r\n", "\n")
        }
    }

    /// 调整字号或颜色（点击属性栏时实时生效）。
    pub(super) fn update_style(&mut self, color: Color32, size_px: f32) {
        self.color = color;
        if (self.size_px - size_px).abs() > 0.5 {
            self.size_px = size_px;
            let new_font = create_font(size_px);
            if !new_font.is_null() {
                unsafe {
                    SendMessageW(self.edit, WM_SETFONT, new_font as WPARAM, 1);
                    if !self.font.is_null() {
                        DeleteObject(self.font);
                    }
                }
                self.font = new_font;
            }
        }
        unsafe {
            let ptr = GetWindowLongPtrW(self.host, GWLP_USERDATA) as *mut HostData;
            if !ptr.is_null() {
                (*ptr).text_color = rgb_to_colorref(color);
                let old = (*ptr).bg_brush;
                (*ptr).bg_brush = CreateSolidBrush(backdrop_for(color));
                if !old.is_null() {
                    DeleteObject(old);
                }
            }
            windows_sys::Win32::Graphics::Gdi::InvalidateRect(self.edit, null(), 1);
        }
    }

    /// 根据排版尺寸调整输入框窗口大小。
    pub(super) fn resize_to_extent(&mut self, extent_px: egui::Vec2) {
        let w = (extent_px.x + self.size_px * 1.4)
            .clamp(self.size_px * 4.0, self.wrap_px)
            .ceil();
        let h = (extent_px.y + self.size_px * 0.45)
            .max(self.size_px * 1.45)
            .ceil();
        self.rect_px = Rect::from_min_size(self.pos, vec2(w, h));
        let wi = w as i32;
        let hi = h as i32;
        unsafe {
            SetWindowPos(
                self.host,
                HWND_TOPMOST,
                0,
                0,
                wi,
                hi,
                SWP_NOMOVE | SWP_NOACTIVATE,
            );
            SetWindowPos(
                self.edit,
                null_mut(),
                0,
                0,
                wi,
                hi,
                SWP_NOMOVE | SWP_NOACTIVATE,
            );
        }
    }

    pub(super) fn close(mut self) -> String {
        let text = self.text();
        self.destroy();
        text
    }

    fn destroy(&mut self) {
        unsafe {
            if !self.host.is_null() {
                DestroyWindow(self.host);
                self.host = null_mut();
                self.edit = null_mut();
            }
            if !self.font.is_null() {
                DeleteObject(self.font);
                self.font = null_mut();
            }
        }
    }
}

impl Drop for TextPopup {
    fn drop(&mut self) {
        self.destroy();
    }
}

fn create_font(size_px: f32) -> HFONT {
    let face = wide("Microsoft YaHei UI");
    unsafe {
        CreateFontW(
            -(size_px.round() as i32).max(10),
            0,
            0,
            0,
            FW_NORMAL as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            0,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            (DEFAULT_PITCH | FF_DONTCARE) as u32,
            face.as_ptr(),
        )
    }
}

fn rgb_to_colorref(c: Color32) -> COLORREF {
    u32::from(c.r()) | (u32::from(c.g()) << 8) | (u32::from(c.b()) << 16)
}

/// 浅色文字用深灰底，深色/彩色文字用柔和白底，确保输入时清晰可读。
fn backdrop_for(c: Color32) -> COLORREF {
    let lum = u32::from(c.r()) * 299 + u32::from(c.g()) * 587 + u32::from(c.b()) * 114;
    if lum > 200_000 {
        rgb_to_colorref(Color32::from_rgb(32, 32, 36))
    } else {
        rgb_to_colorref(Color32::from_rgb(252, 252, 253))
    }
}

fn register_host_class() {
    REGISTER_HOST.call_once(|| {
        let name = wide(HOST_CLASS);
        unsafe {
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(host_wnd_proc),
                hInstance: GetModuleHandleW(null()),
                hCursor: LoadCursorW(null_mut(), IDC_IBEAM),
                lpszClassName: name.as_ptr(),
                ..zeroed()
            };
            RegisterClassExW(&wc);
        }
    });
}

unsafe extern "system" fn host_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    use windows_sys::Win32::UI::WindowsAndMessaging::{CREATESTRUCTW, WM_NCCREATE};
    if msg == WM_NCCREATE {
        let cs = &*(lparam as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        return 1;
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HostData;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let data = &*ptr;
    match msg {
        WM_CTLCOLOREDIT => {
            let hdc = wparam as HDC;
            SetTextColor(hdc, data.text_color);
            SetBkColor(hdc, backdrop_for(Color32::from_rgb(
                (data.text_color & 0xFF) as u8,
                ((data.text_color >> 8) & 0xFF) as u8,
                ((data.text_color >> 16) & 0xFF) as u8,
            )));
            data.bg_brush as LRESULT
        }
        WM_COMMAND => {
            let code = ((wparam >> 16) & 0xFFFF) as u32;
            if code == EN_CHANGE {
                PostMessageW(data.owner, WM_TEXT_CHANGED, 0, 0);
            } else if code == EN_KILLFOCUS {
                PostMessageW(data.owner, WM_TEXT_COMMIT, 0, 0);
            }
            0
        }
        WM_DESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            let boxed = Box::from_raw(ptr);
            if !boxed.bg_brush.is_null() {
                DeleteObject(boxed.bg_brush);
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn edit_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut EditSubclass;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let sub = &*ptr;
    let orig = sub.orig_proc;
    let owner = sub.owner;
    match msg {
        WM_KEYDOWN => {
            let vk = wparam as u16;
            let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
            if vk == VK_ESCAPE || (ctrl && vk == VK_RETURN) {
                PostMessageW(owner, WM_TEXT_COMMIT, 0, 0);
                return 0;
            }
        }
        WM_CHAR => {
            // 吞掉 Esc (0x1B) 和 Ctrl+Enter (0x0A) 的字符消息，避免系统发出提示音。
            if wparam == 0x1B || wparam == 0x0A {
                return 0;
            }
        }
        WM_KILLFOCUS => {
            PostMessageW(owner, WM_TEXT_COMMIT, 0, 0);
        }
        WM_DESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(ptr));
        }
        _ => {}
    }
    CallWindowProcW(orig, hwnd, msg, wparam, lparam)
}

#[allow(dead_code)]
fn _keep_pos2() {
    let _ = pos2(0.0, 0.0);
}
