//! 翻译模块使用的进程级能力；Dock 策略同时考虑搜索和翻译窗口。
use crate::{
    platform,
    shared::{AppEvent, Shared},
};
use anyhow::Result;
use devtools_translate::{HostServices, TranslateEvent};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};

pub(super) struct TranslateHost {
    shared: Arc<Shared>,
    ctx: egui::Context,
    search_visible: AtomicBool,
    translate_visible: AtomicBool,
    pasteboard_name: Mutex<Option<String>>,
}
impl TranslateHost {
    pub fn new(shared: Arc<Shared>, ctx: egui::Context) -> Arc<Self> {
        Arc::new(Self {
            shared,
            ctx,
            search_visible: AtomicBool::new(false),
            translate_visible: AtomicBool::new(false),
            pasteboard_name: Mutex::new(None),
        })
    }
    pub fn set_pasteboard_name(&self, name: Option<String>) {
        *self.pasteboard_name.lock().unwrap() = name;
    }
    pub fn set_search_visible(&self, visible: bool) {
        self.search_visible.store(visible, Ordering::Relaxed);
        self.sync_dock();
    }
    fn sync_dock(&self) {
        platform::panel::set_search_dock_visible(
            self.search_visible.load(Ordering::Relaxed)
                || self.translate_visible.load(Ordering::Relaxed),
        );
    }
}
impl HostServices for TranslateHost {
    fn post_event(&self, event: TranslateEvent) {
        self.shared.post(AppEvent::Translate(event));
    }
    fn request_repaint_after(&self, delay: std::time::Duration) {
        self.ctx
            .request_repaint_after_for(delay, egui::ViewportId::ROOT);
    }
    fn write_clipboard_text(&self, text: &str) -> Result<()> {
        let name = self.pasteboard_name.lock().unwrap().clone();
        let pasteboard = match name.as_deref() {
            Some(name) => platform::pasteboard::Pasteboard::named(name),
            None => platform::pasteboard::Pasteboard::general(),
        };
        let snapshot = devtools_clipboard::Snapshot::from_text(text);
        let mut verified = false;
        self.shared.write_pasteboard(|| {
            let count = pasteboard.write(&snapshot);
            verified = pasteboard
                .read_with_limit(text.len().saturating_mul(4).saturating_add(4096))
                .is_ok_and(|snapshot| {
                    snapshot.first(devtools_clipboard::uti::PLAIN_TEXT) == Some(text.as_bytes())
                });
            count
        });
        anyhow::ensure!(verified, "写入剪贴板失败，请重试");
        Ok(())
    }
    fn open_external_url(&self, url: &str) -> Result<()> {
        anyhow::ensure!(
            devtools_translate::engines::is_web_url(url),
            "只允许打开网页链接"
        );
        anyhow::ensure!(platform::workspace::open_url(url), "无法打开默认浏览器");
        Ok(())
    }
    fn on_window_visibility_changed(&self, visible: bool) {
        self.translate_visible.store(visible, Ordering::Relaxed);
        self.sync_dock();
    }
    fn hide_shared_panel(&self) {
        if platform::panel::is_visible() {
            platform::panel::hide(false);
        }
    }
    fn open_translate_settings(&self) {
        self.shared.post(AppEvent::OpenTranslateSettings);
    }
    fn ensure_edit_menu(&self) {
        #[cfg(target_os = "macos")]
        {
            use objc2::{sel, MainThreadMarker, MainThreadOnly};
            use objc2_app_kit::{NSApplication, NSMenu, NSMenuItem};
            use objc2_foundation::NSString;
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let app = NSApplication::sharedApplication(mtm);
            let menu = app.mainMenu().unwrap_or_else(|| NSMenu::new(mtm));
            if menu.numberOfItems() == 0 {
                // AppKit 将第 0 项视为应用菜单，不能直接放编辑菜单。
                let application = NSMenuItem::new(mtm);
                application.setTitle(&NSString::from_str("DevTools Hub"));
                let submenu =
                    NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("DevTools Hub"));
                application.setSubmenu(Some(&submenu));
                menu.addItem(&application);
            }
            // 菜单分别补齐；编辑菜单已存在也必须检查关闭窗口快捷键。
            if menu.itemWithTitle(&NSString::from_str("编辑")).is_none() {
                let edit = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("编辑"));
                for (label, action, key, shift) in [
                    ("撤销", sel!(undo:), "z", false),
                    ("重做", sel!(redo:), "z", true),
                    ("剪切", sel!(cut:), "x", false),
                    ("复制", sel!(copy:), "c", false),
                    ("粘贴", sel!(paste:), "v", false),
                    ("全选", sel!(selectAll:), "a", false),
                ] {
                    let item = unsafe {
                        NSMenuItem::initWithTitle_action_keyEquivalent(
                            NSMenuItem::alloc(mtm),
                            &NSString::from_str(label),
                            Some(action),
                            &NSString::from_str(key),
                        )
                    };
                    if shift {
                        item.setKeyEquivalentModifierMask(
                            objc2_app_kit::NSEventModifierFlags::Command
                                | objc2_app_kit::NSEventModifierFlags::Shift,
                        );
                    }
                    edit.addItem(&item);
                }
                let item = NSMenuItem::new(mtm);
                item.setTitle(&NSString::from_str("编辑"));
                item.setSubmenu(Some(&edit));
                menu.addItem(&item);
            }
            let windows = app
                .windowsMenu()
                .or_else(|| {
                    menu.itemWithTitle(&NSString::from_str("窗口"))
                        .or_else(|| menu.itemWithTitle(&NSString::from_str("Window")))
                        .and_then(|item| item.submenu())
                })
                .unwrap_or_else(|| {
                    let windows =
                        NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("窗口"));
                    let item = NSMenuItem::new(mtm);
                    item.setTitle(&NSString::from_str("窗口"));
                    item.setSubmenu(Some(&windows));
                    menu.addItem(&item);
                    windows
                });
            if !windows.itemArray().iter().any(|item| {
                item.action() == Some(sel!(performClose:))
                    && item.keyEquivalent().to_string() == "w"
                    && item.keyEquivalentModifierMask()
                        == objc2_app_kit::NSEventModifierFlags::Command
            }) {
                let close = unsafe {
                    NSMenuItem::initWithTitle_action_keyEquivalent(
                        NSMenuItem::alloc(mtm),
                        &NSString::from_str("关闭窗口"),
                        Some(sel!(performClose:)),
                        &NSString::from_str("w"),
                    )
                };
                close.setKeyEquivalentModifierMask(objc2_app_kit::NSEventModifierFlags::Command);
                windows.addItem(&close);
            }
            app.setWindowsMenu(Some(&windows));
            app.setMainMenu(Some(&menu));
        }
    }
    fn cursor_monitor(&self) -> Option<[f64; 4]> {
        #[cfg(target_os = "macos")]
        {
            use objc2::MainThreadMarker;
            use objc2_app_kit::{NSEvent, NSScreen};
            let mtm = MainThreadMarker::new()?;
            let mouse = NSEvent::mouseLocation();
            let screens = NSScreen::screens(mtm);
            let screen = screens
                .iter()
                .find(|screen| {
                    let rect = screen.frame();
                    mouse.x >= rect.origin.x
                        && mouse.x < rect.origin.x + rect.size.width
                        && mouse.y >= rect.origin.y
                        && mouse.y < rect.origin.y + rect.size.height
                })
                .or_else(|| screens.firstObject())?;
            let rect = screen.visibleFrame();
            Some([
                rect.origin.x,
                rect.origin.y,
                rect.size.width,
                rect.size.height,
            ])
        }
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::{
                Foundation::POINT,
                Graphics::Gdi::{
                    GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
                },
                UI::WindowsAndMessaging::GetCursorPos,
            };
            let mut point: POINT = std::mem::zeroed();
            GetCursorPos(&mut point);
            let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
            let mut info: MONITORINFO = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(monitor, &mut info) == 0 {
                return None;
            }
            let rect = info.rcWork;
            Some([
                rect.left as f64,
                rect.top as f64,
                (rect.right - rect.left) as f64,
                (rect.bottom - rect.top) as f64,
            ])
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    #[test]
    fn translation_copy_uses_private_pasteboard_and_marks_own_write() {
        let pasteboard = platform::pasteboard::Pasteboard::unique();
        let shared = Shared::new(&crate::settings::Settings::default());
        let host = TranslateHost::new(shared.clone(), egui::Context::default());
        host.set_pasteboard_name(Some(pasteboard.name()));
        host.write_clipboard_text("选区中文 & # +\nnext").unwrap();
        assert_eq!(
            pasteboard.read().first(devtools_clipboard::uti::PLAIN_TEXT),
            Some("选区中文 & # +\nnext".as_bytes())
        );
        assert_eq!(
            shared.ignore_change_count.load(Ordering::SeqCst),
            pasteboard.change_count()
        );
        pasteboard.release();
    }
}
