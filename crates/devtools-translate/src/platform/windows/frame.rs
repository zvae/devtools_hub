//! Windows 的 HTML 顶栏覆盖至窗口上缘；最外侧保留同色的顶部缩放区域。
use anyhow::{ensure, Result};
use std::{cell::Cell, mem::size_of};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT},
    Graphics::{
        Dwm::{DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE},
        Gdi::{
            BeginPaint, CreateRectRgn, CreateSolidBrush, DeleteObject, EndPaint, FillRect,
            InvalidateRect, SetWindowRgn, PAINTSTRUCT,
        },
    },
    UI::{
        HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi},
        WindowsAndMessaging::{
            GetClientRect, GetWindowRect, IsZoomed, HTTOP, HTTOPLEFT, HTTOPRIGHT,
            SM_CXPADDEDBORDER, SM_CYSIZEFRAME,
        },
    },
};

pub(super) struct Frame {
    background: Cell<u32>,
}
impl Default for Frame {
    fn default() -> Self {
        Self {
            background: Cell::new(0x00f8f4f3),
        }
    }
}

fn top_border(hwnd: HWND) -> i32 {
    unsafe {
        if IsZoomed(hwnd) != 0 {
            return 0;
        }
        let dpi = GetDpiForWindow(hwnd).max(96);
        let border = GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi)
            + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
        // 标签上缘从第 5 个逻辑像素开始，不能侵入标签的圆角和点击区域。
        border.min((4.0 * f64::from(dpi) / 96.0).round() as i32)
    }
}

impl Frame {
    pub fn set_theme(&self, hwnd: HWND, background: u32) {
        // 颜色来自 toolbar.html 的实际计算样式，避免原生边缘与 CSS 两套配色。
        if self.background.replace(background) != background {
            self.update(hwnd);
        }
    }
    pub fn update(&self, hwnd: HWND) {
        let border = DWMWA_COLOR_NONE;
        unsafe {
            // Windows 11 不再另外绘制 1px 的系统颜色边线；缩放命中和圆角保留。
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR as u32,
                (&border as *const u32).cast(),
                size_of::<u32>() as u32,
            );
            InvalidateRect(hwnd, std::ptr::null(), 0);
        }
    }
    pub fn paint(&self, hwnd: HWND) {
        unsafe {
            let mut paint = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut paint);
            let mut rect = RECT::default();
            GetClientRect(hwnd, &mut rect);
            rect.bottom = top_border(hwnd);
            let brush = CreateSolidBrush(self.background.get());
            FillRect(dc, &rect, brush);
            DeleteObject(brush);
            EndPaint(hwnd, &paint);
        }
    }
    pub fn clip_toolbar(&self, hwnd: HWND, toolbar: HWND) -> Result<()> {
        unsafe {
            let mut rect = RECT::default();
            ensure!(
                GetClientRect(toolbar, &mut rect) != 0,
                "读取翻译顶栏尺寸失败"
            );
            let region = CreateRectRgn(0, top_border(hwnd), rect.right, rect.bottom);
            ensure!(!region.is_null(), "创建翻译顶栏区域失败");
            if SetWindowRgn(toolbar, region, 1) == 0 {
                DeleteObject(region);
                anyhow::bail!("更新翻译顶栏区域失败");
            }
            // 成功后 region 归系统所有。右侧窗口按钮也由 HTML 绘制，不留 DWM 空洞。
        }
        Ok(())
    }
}

pub(super) fn top_hit_test(hwnd: HWND, lparam: LPARAM) -> Option<LRESULT> {
    unsafe {
        let x = i32::from(lparam as u16 as i16);
        let y = i32::from((lparam >> 16) as u16 as i16);
        let mut rect = RECT::default();
        GetWindowRect(hwnd, &mut rect);
        let border = top_border(hwnd);
        if x < rect.left || x >= rect.right || y < rect.top || y >= rect.top + border {
            return None;
        }
        Some(if x < rect.left + border {
            HTTOPLEFT
        } else if x >= rect.right - border {
            HTTOPRIGHT
        } else {
            HTTOP
        } as LRESULT)
    }
}
