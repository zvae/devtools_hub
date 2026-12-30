//! Windows 原生遮罩的滚动截图（阶段 3C）：
//!
//! 复用 `snip::scroll::Stitcher` 与 `platform::windows::screen::capture_area`；
//! 借助 DirectComposition 的每像素透明能力，选区内部直接清成 alpha = 0，
//! 配合 `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)` 与 `WM_NCHITTEST -> HTTRANSPARENT`，
//! 单一原生窗口即可同时完成选区穿透、暗幕、边框、状态提示、实时预览与工具栏，不再需要双窗口 `scroll_mask.rs`。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use egui::{pos2, vec2, Rect};
use image::RgbaImage;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    PostMessageW, SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WM_APP,
};

use crate::keys;
use crate::platform::windows::screen;
use crate::snip::scroll::{Step, Stitcher};
use crate::snip::Capture;

/// 后台拼接有新进展时通知原生遮罩线程重绘。
pub(super) const WM_SCROLL_UPDATE: u32 = WM_APP + 43;

/// 进入滚动截图的最小选区（物理像素）。
pub(super) const MIN_SIZE: f32 = 64.0;
const INTERVAL: Duration = Duration::from_millis(30);
const PREVIEW_ROWS: u32 = 2400;
const PREVIEW_WIDTH_PT: f32 = 140.0;
const PREVIEW_GAP_PT: f32 = 8.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ScrollStatus {
    #[default]
    Starting,
    Ready,
    Scrolling,
    Behind,
    Lost,
    Full,
    Failed,
}

#[derive(Default)]
struct Progress {
    status: ScrollStatus,
    size: [u32; 2],
    preview: Option<RgbaImage>,
    version: u64,
}

/// 一次原生滚动截图会话。
pub(super) struct NativeScroll {
    hwnd: HWND,
    pub hole_px: Rect,
    worker: Option<thread::JoinHandle<()>>,
    progress: Arc<Mutex<Progress>>,
    stitcher: Arc<Mutex<Option<Stitcher>>>,
    stop: Arc<AtomicBool>,
}

impl NativeScroll {
    pub(super) fn start(hwnd: HWND, capture: &Capture, selection_px: Rect) -> Self {
        let hole_px = Rect::from_min_max(selection_px.min.floor(), selection_px.max.ceil());
        // 让原生遮罩不进入屏幕抓取，选区内或贴边工具栏/预览都不会被截进长图。
        unsafe {
            if SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) == 0 {
                tracing::warn!("原生滚动截图：SetWindowDisplayAffinity 失败");
            }
        }
        let [fx, fy, _, _] = capture.display.frame;
        let area = [
            fx + f64::from(hole_px.min.x),
            fy + f64::from(hole_px.min.y),
            f64::from(hole_px.width().max(1.0)),
            f64::from(hole_px.height().max(1.0)),
        ];

        let progress = Arc::new(Mutex::new(Progress::default()));
        let stitcher = Arc::new(Mutex::new(None::<Stitcher>));
        let stop = Arc::new(AtomicBool::new(false));
        let (p_in, s_in, stop_in) = (progress.clone(), stitcher.clone(), stop.clone());
        let target_hwnd = hwnd as isize;

        let worker = thread::Builder::new()
            .name("win32-native-scroll".into())
            .spawn(move || {
                let mut started = Instant::now();
                let mut previous: Option<RgbaImage> = None;
                while !stop_in.load(Ordering::Relaxed) {
                    let frame = match screen::capture_area(area, None) {
                        Ok(img) => img,
                        Err(err) => {
                            tracing::warn!("原生滚动截图截取失败：{err:#}");
                            if let Ok(mut p) = p_in.lock() {
                                p.status = ScrollStatus::Failed;
                            }
                            unsafe {
                                PostMessageW(target_hwnd as HWND, WM_SCROLL_UPDATE, 0, 0);
                            }
                            return;
                        }
                    };
                    if previous.as_ref() != Some(&frame) {
                        previous = Some(frame.clone());
                        let mut guard = s_in.lock().unwrap();
                        if stop_in.load(Ordering::Relaxed) {
                            return;
                        }
                        let (status, changed) = match guard.as_mut() {
                            Some(st) => match st.push(frame) {
                                Step::Unchanged => (None, false),
                                Step::Appended { .. } => (Some(ScrollStatus::Scrolling), true),
                                Step::Behind => (Some(ScrollStatus::Behind), false),
                                Step::Lost => (Some(ScrollStatus::Lost), false),
                                Step::Full => (Some(ScrollStatus::Full), true),
                            },
                            None => {
                                *guard = Some(Stitcher::new(frame));
                                (Some(ScrollStatus::Ready), true)
                            }
                        };
                        let update = guard.as_ref().filter(|_| changed).map(|st| {
                            ([st.width(), st.height()], st.preview(PREVIEW_ROWS))
                        });
                        drop(guard);
                        if let Ok(mut p) = p_in.lock() {
                            if let Some(status) = status {
                                if p.status != ScrollStatus::Full {
                                    p.status = status;
                                }
                            }
                            if let Some((size, preview)) = update {
                                p.size = size;
                                p.preview = Some(preview);
                                p.version += 1;
                            }
                        }
                        unsafe {
                            PostMessageW(target_hwnd as HWND, WM_SCROLL_UPDATE, 0, 0);
                        }
                    }
                    thread::sleep(INTERVAL.saturating_sub(started.elapsed()));
                    started = Instant::now();
                }
            })
            .ok();

        Self {
            hwnd,
            hole_px,
            worker,
            progress,
            stitcher,
            stop,
        }
    }

    pub(super) fn snapshot(&self) -> (String, Option<(u64, RgbaImage)>) {
        let p = self.progress.lock().unwrap();
        let text = status_text(p.status, p.size);
        let preview = p.preview.as_ref().map(|img| (p.version, img.clone()));
        (text, preview)
    }

    /// 计算实时预览框的物理像素位置。
    pub(super) fn preview_rect(
        &self,
        screen_px: Rect,
        scale: f32,
        preview: Option<&RgbaImage>,
    ) -> Option<Rect> {
        let img = preview?;
        let preview_w = PREVIEW_WIDTH_PT * scale;
        let gap = PREVIEW_GAP_PT * scale;
        let frame = self.hole_px.expand(2.0 * scale);
        let height = frame.height().clamp(
            (120.0 * scale).min(screen_px.height()),
            (screen_px.height() - 2.0 * gap).max(32.0),
        );
        let x = if frame.right() + gap + preview_w <= screen_px.right() {
            frame.right() + gap
        } else if frame.left() - gap - preview_w >= screen_px.left() {
            frame.left() - gap - preview_w
        } else {
            frame.left() + gap
        };
        let y = frame.top().clamp(
            screen_px.top() + gap,
            (screen_px.bottom() - gap - height).max(screen_px.top() + gap),
        );
        let scale_w = preview_w / (img.width().max(1) as f32);
        let shown = (img.height() as f32 * scale_w).min(height);
        Some(Rect::from_min_size(pos2(x, y), vec2(preview_w, shown)))
    }

    pub(super) fn finish(&mut self) -> Option<RgbaImage> {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        unsafe {
            let _ = SetWindowDisplayAffinity(self.hwnd, WDA_NONE);
        }
        self.stitcher
            .lock()
            .unwrap()
            .take()
            .map(Stitcher::into_image)
    }
}

impl Drop for NativeScroll {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        unsafe {
            let _ = SetWindowDisplayAffinity(self.hwnd, WDA_NONE);
        }
    }
}

fn status_text(status: ScrollStatus, size: [u32; 2]) -> String {
    let [width, height] = size;
    match status {
        ScrollStatus::Starting | ScrollStatus::Ready => "长截图：向下滚动选区里的内容".to_owned(),
        ScrollStatus::Scrolling => format!(
            "长截图 {width} × {height} · 继续向下滚动，完成后按 {} 复制",
            keys::RETURN
        ),
        ScrollStatus::Behind => format!("长截图 {width} × {height} · 已拼过这里，继续向下滚动"),
        ScrollStatus::Lost => format!(
            "长截图 {width} × {height} · 跟丢了：滚得太快或滚到了开始位置之上，请滚回上次的位置"
        ),
        ScrollStatus::Full => format!("长截图 {width} × {height} · 已达到最大长度"),
        ScrollStatus::Failed => "长截图失败：截取屏幕出错".to_owned(),
    }
}
