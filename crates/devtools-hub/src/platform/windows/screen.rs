//! 截屏、显示器与窗口位置（Windows）。
//!
//! - 截屏：用 GDI 从屏幕 DC `BitBlt` 到 32 位 DIB（带 `CAPTUREBLT`，分层窗口也截得到）；
//! - 滚动截图：同样 `BitBlt` 选区，但不带 `CAPTUREBLT`（每秒截几十次，它会让鼠标指针跟着闪烁）；
//!   遮罩挖掉了选区并且不进入截屏（见 `floating::begin_scroll`）。
//! - 窗口：`EnumWindows` 按 Z 序（从上到下）枚举顶层窗口，取 DWM 的 `DWMWA_EXTENDED_FRAME_BOUNDS`
//!   （不含 Windows 10/11 窗口四周不可见的缩放边框），跳过隐藏、最小化、被 DWM 隐藏（cloaked，
//!   例如其他虚拟桌面上的窗口）、鼠标穿透的窗口和本程序自己的窗口。
//!
//! 坐标都是物理像素（winit 已把进程设为按显示器感知 DPI）。截屏不需要额外的权限。

use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::null_mut;

use anyhow::{bail, Result};
use egui::{pos2, vec2, Rect};
use image::RgbaImage;
use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, EnumDisplayMonitors,
    GetDC, GetMonitorInfoW, MonitorFromPoint, ReleaseDC, SelectObject, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS, HDC, HMONITOR, MONITORINFO,
    MONITORINFOEXW, MONITOR_DEFAULTTONEAREST, SRCCOPY,
};
use windows_sys::Win32::System::Diagnostics::Debug::MessageBeep;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId};
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForMonitor, GetProcessDpiAwareness, MDT_EFFECTIVE_DPI, PROCESS_DPI_AWARENESS,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetCursorPos, GetWindowLongW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    GWL_EXSTYLE, MB_OK, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
};

use crate::snip::{Display, ScreenWindow};

/// Windows 截屏不需要授权。
pub fn capture_allowed() -> bool {
    true
}

/// Windows 截屏不需要授权。
pub fn request_capture_access() -> bool {
    true
}

/// Windows 没有对应的设置页。
pub fn open_capture_settings() {}

/// 提示音（例如剪贴板里没有图片可贴）。
pub fn beep() {
    // SAFETY: 只播放系统提示音。
    unsafe { MessageBeep(MB_OK) };
}

/// 鼠标位置（物理像素）与它所在的显示器。
pub fn cursor() -> Option<([f64; 2], Display)> {
    // SAFETY: 输出参数都是本地变量；`cbSize` 按要求设置。
    unsafe {
        let mut point = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut point) == 0 {
            return None;
        }
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return None;
        }
        let (mut dpi_x, mut dpi_y) = (96, 96);
        GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        let scale = dpi_x.max(96) as f32 / 96.0;
        let rc = info.rcMonitor;
        let (width, height) = (rc.right - rc.left, rc.bottom - rc.top);
        let display = Display {
            id: 0,
            frame: [
                f64::from(rc.left),
                f64::from(rc.top),
                f64::from(width),
                f64::from(height),
            ],
            // winit 的逻辑坐标是物理像素除以窗口所在显示器的缩放比例；多个显示器缩放不同时只是近似，
            // 截屏遮罩出现后由 `floating::begin_overlay` 按物理像素摆正。
            logical: Rect::from_min_size(
                pos2(rc.left as f32 / scale, rc.top as f32 / scale),
                vec2(width as f32 / scale, height as f32 / scale),
            ),
            scale,
        };
        Some(([f64::from(point.x), f64::from(point.y)], display))
    }
}

/// 截取桌面上的一块区域（`area` 是全局坐标 `[x, y, 宽, 高]`，物理像素），返回 RGBA 图像（滚动截图用）。
/// 遮罩在进入滚动截图时已经设为不进入截屏（`floating::begin_scroll`），截到的就是它下面的内容，用不到 `_below`。
pub fn capture_area(area: [f64; 4], _below: Option<u32>) -> Result<RgbaImage> {
    let [x, y, width, height] = area.map(|v| v.round() as i32);
    blt([x, y, width, height], SRCCOPY)
}

/// 截取整个显示器，返回物理像素的 RGBA 图像。
pub fn capture(display: &Display) -> Result<RgbaImage> {
    blt(display.frame.map(|v| v as i32), SRCCOPY | CAPTUREBLT)
}

/// 从屏幕 DC 把 `[x, y, 宽, 高]`（物理像素）`BitBlt` 出来，转成 RGBA。
fn blt(area: [i32; 4], rop: u32) -> Result<RgbaImage> {
    let [x, y, width, height] = area;
    if width <= 0 || height <= 0 {
        bail!("截取范围无效：{width}×{height}");
    }
    // SAFETY: 创建的 DC、位图都在返回前释放；DIB 的像素缓冲区由系统分配，大小为 width × height × 4。
    unsafe {
        let screen = GetDC(null_mut());
        let memory = CreateCompatibleDC(screen);
        let mut info: BITMAPINFO = zeroed();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            // 负数表示自上而下存放，第一行就是屏幕最上面一行。
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..zeroed()
        };
        let mut bits: *mut c_void = null_mut();
        let bitmap = CreateDIBSection(screen, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        let mut result = None;
        if !bitmap.is_null() && !bits.is_null() {
            let old = SelectObject(memory, bitmap);
            if BitBlt(memory, 0, 0, width, height, screen, x, y, rop) != 0 {
                let len = width as usize * height as usize * 4;
                let bgra = std::slice::from_raw_parts(bits.cast::<u8>(), len);
                let mut rgba = Vec::with_capacity(len);
                for [b, g, r, _] in bgra.as_chunks::<4>().0 {
                    rgba.extend_from_slice(&[*r, *g, *b, 255]);
                }
                result = RgbaImage::from_raw(width as u32, height as u32, rgba);
            }
            SelectObject(memory, old);
            DeleteObject(bitmap);
        }
        DeleteDC(memory);
        ReleaseDC(null_mut(), screen);
        match result {
            Some(image) => Ok(image),
            None => bail!("截屏失败（BitBlt）"),
        }
    }
}

/// 屏幕上其他程序的窗口，从上到下排列（物理像素）。
pub fn windows() -> Vec<ScreenWindow> {
    let mut out: Vec<ScreenWindow> = Vec::new();
    // SAFETY: 回调只在 EnumWindows 返回前被调用，lparam 指向本函数里的 out。
    unsafe {
        EnumWindows(Some(collect), &mut out as *mut Vec<ScreenWindow> as LPARAM);
    }
    out
}

/// 诊断信息：操作系统版本（从注册表读取，避免 `GetVersionEx` 清单兼容返回 6.2）。
pub fn os_version() -> String {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Registry::{
            RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
        };
        let subkey = super::wide("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion");
        let read_str = |name: &str| -> Option<String> {
            let name = super::wide(name);
            let mut buf = [0u16; 128];
            let mut bytes = std::mem::size_of_val(&buf) as u32;
            let status = unsafe {
                RegGetValueW(
                    HKEY_LOCAL_MACHINE,
                    subkey.as_ptr(),
                    name.as_ptr(),
                    RRF_RT_REG_SZ,
                    null_mut(),
                    buf.as_mut_ptr().cast(),
                    &mut bytes,
                )
            };
            if status != 0 {
                return None;
            }
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            Some(String::from_utf16_lossy(&buf[..len]))
        };
        let read_u32 = |name: &str| -> Option<u32> {
            let name = super::wide(name);
            let mut value = 0u32;
            let mut bytes = size_of::<u32>() as u32;
            let status = unsafe {
                RegGetValueW(
                    HKEY_LOCAL_MACHINE,
                    subkey.as_ptr(),
                    name.as_ptr(),
                    RRF_RT_REG_DWORD,
                    null_mut(),
                    (&mut value as *mut u32).cast(),
                    &mut bytes,
                )
            };
            (status == 0).then_some(value)
        };
        let product = read_str("ProductName").unwrap_or_else(|| "Windows".into());
        let build = read_str("CurrentBuildNumber").unwrap_or_default();
        let ubr = read_u32("UBR");
        let display = read_str("DisplayVersion");
        return format_os_version(&product, display.as_deref(), &build, ubr);
    }
    #[cfg(not(windows))]
    {
        "Windows".to_string()
    }
}

/// 格式化 Windows 系统版本：Windows 11 注册表 `ProductName` 仍为 `Windows 10 ...`，
/// 当 `CurrentBuildNumber >= 22000` 时自动修正为 `Windows 11`。
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn format_os_version(
    product: &str,
    display: Option<&str>,
    build: &str,
    ubr: Option<u32>,
) -> String {
    let build_num = build.trim().parse::<u32>().unwrap_or(0);
    let product = if build_num >= 22000 && product.contains("Windows 10") {
        product.replacen("Windows 10", "Windows 11", 1)
    } else {
        product.to_owned()
    };
    let display = display
        .filter(|s| !s.trim().is_empty())
        .map(|s| format!(" {s}"))
        .unwrap_or_default();
    let ubr = ubr.map(|v| format!(".{v}")).unwrap_or_default();
    if build.trim().is_empty() {
        format!("{product}{display}")
    } else {
        format!("{product}{display} (build {build}{ubr})")
    }
}

/// 诊断信息：进程 DPI 感知模式。
pub fn dpi_awareness() -> String {
    let mut awareness: PROCESS_DPI_AWARENESS = 0;
    // SAFETY: 输出参数为局部变量。
    let hr = unsafe { GetProcessDpiAwareness(GetCurrentProcess(), &mut awareness) };
    if hr != 0 {
        return format!("未知 (HRESULT 0x{hr:08X})");
    }
    match awareness {
        0 => "Unaware".into(),
        1 => "SystemAware".into(),
        2 => "PerMonitorAware".into(),
        other => format!("Awareness({other})"),
    }
}

/// 诊断信息：枚举所有显示器及其工作区、DPI / 缩放。
pub fn displays_info() -> Vec<crate::diagnostics::DisplayInfo> {
    unsafe extern "system" fn collect_monitor(
        monitor: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        let out = &mut *(lparam as *mut Vec<crate::diagnostics::DisplayInfo>);
        let mut info: MONITORINFOEXW = zeroed();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(monitor, (&mut info.monitorInfo as *mut MONITORINFO).cast()) == 0 {
            return 1;
        }
        let mut dpi_x = 96u32;
        let mut dpi_y = 96u32;
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        let scale = dpi_x.max(96) as f32 / 96.0;
        let rc = info.monitorInfo.rcMonitor;
        let wa = info.monitorInfo.rcWork;
        let len = info
            .szDevice
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(info.szDevice.len());
        let name = String::from_utf16_lossy(&info.szDevice[..len]);
        let primary = if info.monitorInfo.dwFlags & 1 != 0 {
            " (主屏)"
        } else {
            ""
        };
        out.push(crate::diagnostics::DisplayInfo {
            name: format!("{name}{primary}"),
            frame: [
                f64::from(rc.left),
                f64::from(rc.top),
                f64::from(rc.right - rc.left),
                f64::from(rc.bottom - rc.top),
            ],
            work_area: Some([
                f64::from(wa.left),
                f64::from(wa.top),
                f64::from(wa.right - wa.left),
                f64::from(wa.bottom - wa.top),
            ]),
            scale,
            dpi: Some(dpi_x),
            color_info: None,
        });
        1
    }
    let mut out = Vec::new();
    // SAFETY: 回调只在 EnumDisplayMonitors 返回前执行。
    unsafe {
        EnumDisplayMonitors(
            null_mut(),
            null_mut(),
            Some(collect_monitor),
            &mut out as *mut Vec<crate::diagnostics::DisplayInfo> as LPARAM,
        );
    }
    out
}

/// `EnumWindows` 的回调：符合条件的窗口加入列表，继续枚举。
unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let out = &mut *(lparam as *mut Vec<ScreenWindow>);
    if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
        return 1;
    }
    let mut pid = 0;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pid == GetCurrentProcessId() {
        return 1;
    }
    let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
    if ex_style & WS_EX_TRANSPARENT != 0 {
        return 1;
    }
    let mut cloaked: u32 = 0;
    let cloaked_ok = DwmGetWindowAttribute(
        hwnd,
        DWMWA_CLOAKED as u32,
        (&mut cloaked as *mut u32).cast(),
        size_of::<u32>() as u32,
    ) == 0;
    if cloaked_ok && cloaked != 0 {
        return 1;
    }
    let mut rect: RECT = zeroed();
    let got = DwmGetWindowAttribute(
        hwnd,
        DWMWA_EXTENDED_FRAME_BOUNDS as u32,
        (&mut rect as *mut RECT).cast(),
        size_of::<RECT>() as u32,
    ) == 0;
    if !got {
        return 1;
    }
    out.push(ScreenWindow {
        frame: [
            f64::from(rect.left),
            f64::from(rect.top),
            f64::from(rect.right - rect.left),
            f64::from(rect.bottom - rect.top),
        ],
        floating: ex_style & WS_EX_TOPMOST != 0,
    });
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_windows_11_build_from_win10_product_name() {
        assert_eq!(
            format_os_version("Windows 10 Pro", Some("24H2"), "26100", Some(2605)),
            "Windows 11 Pro 24H2 (build 26100.2605)"
        );
        assert_eq!(
            format_os_version("Windows 10 Home", Some("22H2"), "19045", Some(5000)),
            "Windows 10 Home 22H2 (build 19045.5000)"
        );
    }

    #[cfg(windows)]
    #[test]
    fn diagnostics_queries_return_valid_windows_info() {
        let ver = os_version();
        assert!(ver.contains("Windows"), "os_version={ver}");
        let dpi = dpi_awareness();
        assert!(!dpi.is_empty(), "dpi_awareness={dpi}");
        let report = crate::diagnostics::format_report();
        assert!(report.contains("DevTools Hub 诊断信息"));
        assert!(report.contains("系统版本:"));
        assert!(report.contains("DPI 感知:"));
    }
}
