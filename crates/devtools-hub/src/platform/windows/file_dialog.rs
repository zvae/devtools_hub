//! 现代系统保存对话框：使用 IFileSaveDialog，让地址栏、工具栏与字体由系统按 DPI 绘制。
//! 用 COM 事件取得窗口并设置位置、层级，不使用会退回旧界面的 OPENFILENAME 钩子。

use std::cell::Cell;
use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;

use windows::core::{implement, w, Interface, Ref, Result, HRESULT, PCWSTR};
use windows::Win32::Foundation::{ERROR_CANCELLED, HWND};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Ole::IOleWindow;
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileSaveDialog, IFileDialog, IFileDialogEvents, IFileDialogEvents_Impl, IFileSaveDialog,
    IShellItem, SHCreateItemFromParsingName, FDEOR_DEFAULT, FDESVR_DEFAULT, FDE_OVERWRITE_RESPONSE,
    FDE_SHAREVIOLATION_RESPONSE, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_OVERWRITEPROMPT,
    FOS_PATHMUSTEXIST, SIGDN_FILESYSPATH,
};
use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible, SetWindowPos,
    HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOSIZE,
};

use super::{panel, wide};

/// 本次 COM 初始化与反初始化配对，所有对话框接口先于它释放。
struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: 仅在本线程 CoInitializeEx 成功（包括 S_FALSE）后创建。
        unsafe { CoUninitialize() };
    }
}

/// 弹出 PNG 保存对话框；用户取消与初始化/系统错误分别返回 None 和 Err。
pub(super) fn save(file_name: &str, directory: Option<&Path>) -> Result<Option<PathBuf>> {
    // SAFETY: 在 UI 线程运行；winit 已经使用 STA，重复初始化会返回 S_FALSE，并在离开时配对释放。
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let _apartment = Apartment;
        tracing::debug!("现代截图保存：创建 IFileSaveDialog");
        let dialog: IFileSaveDialog =
            CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(
            dialog.GetOptions()?
                | FOS_FORCEFILESYSTEM
                | FOS_PATHMUSTEXIST
                | FOS_OVERWRITEPROMPT
                | FOS_NOCHANGEDIR,
        )?;
        dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
            pszName: w!("PNG 图片"),
            pszSpec: w!("*.png"),
        }])?;
        dialog.SetFileTypeIndex(1)?;
        dialog.SetDefaultExtension(w!("png"))?;
        let name = wide(file_name);
        dialog.SetFileName(PCWSTR(name.as_ptr()))?;
        if let Some(directory) = directory {
            let path: Vec<u16> = directory.as_os_str().encode_wide().chain(Some(0)).collect();
            let folder: Result<IShellItem> =
                SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None);
            match folder.and_then(|folder| dialog.SetFolder(&folder)) {
                Ok(()) => {}
                Err(error) => tracing::debug!(%error, "无法设置截图保存目录，使用系统默认目录"),
            }
        }
        let events: IFileDialogEvents = DialogEvents {
            positioned: Cell::new(false),
        }
        .into();
        let cookie = dialog.Advise(&events)?;
        tracing::debug!("现代截图保存：已设置文件类型、目录和事件");
        // 后台截屏不把屏幕外的隐藏面板当 owner；从贴图或面板保存时保持其从属关系。
        let foreground = GetForegroundWindow();
        let owner = (!foreground.is_null()
            && GetWindowThreadProcessId(foreground, null_mut()) == GetCurrentThreadId()
            && IsWindowVisible(foreground) != 0
            && (foreground != panel::window() || panel::is_visible()))
            .then_some(HWND(foreground));
        tracing::debug!(?owner, "现代截图保存：显示系统窗口");
        let shown = dialog.Show(owner);
        tracing::debug!(?shown, "现代截图保存：系统窗口已关闭");
        let _ = dialog.Unadvise(cookie);
        if let Err(error) = shown {
            if error.code() == HRESULT::from_win32(ERROR_CANCELLED.0) {
                return Ok(None);
            }
            return Err(error);
        }
        let item = dialog.GetResult()?;
        let path = item.GetDisplayName(SIGDN_FILESYSPATH)?;
        let result = PathBuf::from(OsString::from_wide(path.as_wide()));
        CoTaskMemFree(Some(path.0.cast()));
        Ok(Some(crate::snip::ensure_png(result)))
    }
}

#[implement(IFileDialogEvents)]
struct DialogEvents {
    positioned: Cell<bool>,
}

#[allow(non_snake_case)]
impl IFileDialogEvents_Impl for DialogEvents_Impl {
    fn OnFolderChange(&self, dialog: Ref<'_, IFileDialog>) -> Result<()> {
        tracing::debug!("现代截图保存：目录变化事件");
        if self.positioned.get() {
            return Ok(());
        }
        // OnFolderChange 也在首次打开时调用，此时可以通过 IOleWindow 取得现代对话框 HWND。
        // 设置失败不阻止用户浏览目录；后续目录事件仍可重试。
        let positioned = (|| -> Result<()> {
            let window: IOleWindow = dialog.ok()?.cast()?;
            // SAFETY: HWND 来自当前线程的活动 COM 对话框，RECT 为本地输出缓冲区。
            unsafe {
                let hwnd = window.GetWindow()?.0;
                let mut rect: RECT = std::mem::zeroed();
                if GetWindowRect(hwnd, &mut rect) != 0 {
                    let work = panel::work_area_at(panel::cursor_position());
                    let x = work.left
                        + ((work.right - work.left - (rect.right - rect.left)) / 2).max(0);
                    let y =
                        work.top + ((work.bottom - work.top - (rect.bottom - rect.top)) / 2).max(0);
                    if SetWindowPos(hwnd, HWND_TOPMOST, x, y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE)
                        != 0
                    {
                        self.positioned.set(true);
                    }
                }
            }
            Ok(())
        })();
        if let Err(error) = positioned {
            tracing::debug!(%error, "设置现代保存对话框位置失败");
        }
        Ok(())
    }
    fn OnFileOk(&self, _: Ref<'_, IFileDialog>) -> Result<()> {
        Ok(())
    }
    fn OnFolderChanging(&self, _: Ref<'_, IFileDialog>, _: Ref<'_, IShellItem>) -> Result<()> {
        Ok(())
    }
    fn OnSelectionChange(&self, _: Ref<'_, IFileDialog>) -> Result<()> {
        Ok(())
    }
    fn OnTypeChange(&self, _: Ref<'_, IFileDialog>) -> Result<()> {
        Ok(())
    }
    fn OnShareViolation(
        &self,
        _: Ref<'_, IFileDialog>,
        _: Ref<'_, IShellItem>,
    ) -> Result<FDE_SHAREVIOLATION_RESPONSE> {
        Ok(FDESVR_DEFAULT)
    }
    fn OnOverwrite(
        &self,
        _: Ref<'_, IFileDialog>,
        _: Ref<'_, IShellItem>,
    ) -> Result<FDE_OVERWRITE_RESPONSE> {
        Ok(FDEOR_DEFAULT)
    }
}
