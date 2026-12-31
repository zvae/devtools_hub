//! macOS 原生遮罩的滚动截图控制器。
//!
//! 复用 `snip::scroll::Stitcher` 与 `platform::macos::screen::capture_area(area, Some(window_id))`，
//! 通过 `kCGWindowListOptionOnScreenBelowWindow` 将遮罩自身排除在抓取之外；
//! 选区穿透由外层 `NSPanel::setIgnoresMouseEvents` 根据光标位置动态切换。

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use egui::{pos2, vec2, Rect};
use image::RgbaImage;

use crate::keys;
use crate::platform::macos::screen;
use crate::snip::scroll::{Step, Stitcher};
use crate::snip::Capture;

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
    pub hole_px: Rect,
    worker: Option<thread::JoinHandle<()>>,
    progress: Arc<Mutex<Progress>>,
    stitcher: Arc<Mutex<Option<Stitcher>>>,
    stop: Arc<AtomicBool>,
}

unsafe extern "C" {
    static _dispatch_main_q: c_void;
    fn dispatch_async_f(
        queue: *const c_void,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
}

impl NativeScroll {
    pub(super) fn start(
        window_id: u32,
        capture: &Capture,
        selection_px: Rect,
        on_update: Arc<dyn Fn() + Send + Sync + 'static>,
    ) -> Self {
        let hole_px = Rect::from_min_max(selection_px.min.floor(), selection_px.max.ceil());
        let scale = f64::from(capture.display.scale.max(0.25));
        let [fx, fy, _, _] = capture.display.frame;
        // macOS `capture_area` 使用全局逻辑点坐标。
        let area = [
            fx + f64::from(hole_px.min.x) / scale,
            fy + f64::from(hole_px.min.y) / scale,
            f64::from(hole_px.width().max(1.0)) / scale,
            f64::from(hole_px.height().max(1.0)) / scale,
        ];

        let progress = Arc::new(Mutex::new(Progress::default()));
        let stitcher = Arc::new(Mutex::new(None::<Stitcher>));
        let stop = Arc::new(AtomicBool::new(false));
        let (p_in, s_in, stop_in) = (progress.clone(), stitcher.clone(), stop.clone());
        let notify = move || {
            let cb = Box::new(on_update.clone());
            extern "C" fn run(ctx: *mut c_void) {
                let cb = unsafe { Box::from_raw(ctx.cast::<Arc<dyn Fn() + Send + Sync>>()) };
                cb();
            }
            unsafe {
                dispatch_async_f(&raw const _dispatch_main_q, Box::into_raw(cb).cast(), run);
            }
        };

        let worker = thread::Builder::new()
            .name("macos-native-scroll".into())
            .spawn(move || {
                let mut started = Instant::now();
                let mut previous: Option<RgbaImage> = None;
                while !stop_in.load(Ordering::Relaxed) {
                    let frame = match screen::capture_area(area, Some(window_id)) {
                        Ok(img) => img,
                        Err(err) => {
                            tracing::warn!("macOS 原生滚动截图抓取失败：{err:#}");
                            if let Ok(mut p) = p_in.lock() {
                                p.status = ScrollStatus::Failed;
                            }
                            notify();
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
                        if let Some(st) = guard.as_ref() {
                            if let Ok(mut p) = p_in.lock() {
                                if let Some(s) = status {
                                    p.status = s;
                                }
                                if changed {
                                    p.size = [st.width(), st.height()];
                                    p.preview = Some(st.preview(PREVIEW_ROWS));
                                    p.version += 1;
                                }
                            }
                        }
                        drop(guard);
                        notify();
                        if status == Some(ScrollStatus::Full) {
                            return;
                        }
                    }
                    let elapsed = started.elapsed();
                    if elapsed < INTERVAL {
                        thread::sleep(INTERVAL - elapsed);
                    }
                    started = Instant::now();
                }
            })
            .ok();

        Self {
            hole_px,
            worker,
            progress,
            stitcher,
            stop,
        }
    }

    pub(super) fn snapshot(&self) -> (ScrollStatus, [u32; 2], Option<(u64, RgbaImage)>) {
        let p = self.progress.lock().unwrap();
        let preview = p.preview.clone().map(|img| (p.version, img));
        (p.status, p.size, preview)
    }

    pub(super) fn status_text(status: ScrollStatus, size: [u32; 2]) -> String {
        let finish = format!("{} 完成", keys::RETURN);
        match status {
            ScrollStatus::Starting => "正在启动滚动截图…".to_owned(),
            ScrollStatus::Ready => format!("请向下滚动 · {finish}"),
            ScrollStatus::Scrolling => format!("{} × {} · 继续滚动或按 {finish}", size[0], size[1]),
            ScrollStatus::Behind => format!("滚得有点快，请慢一点 · {} × {}", size[0], size[1]),
            ScrollStatus::Lost => "未对齐，请稍稍回滚一点".to_owned(),
            ScrollStatus::Full => format!("已达到最大高度 {} × {} · {finish}", size[0], size[1]),
            ScrollStatus::Failed => "抓取失败，请重试".to_owned(),
        }
    }

    /// 实时预览卡片位置（物理像素），放右侧，放不下时放左侧。
    pub(super) fn preview_rect_px(
        hole_px: Rect,
        screen_px: Rect,
        scale: f32,
        preview_size: [u32; 2],
    ) -> Option<Rect> {
        if preview_size[0] == 0 || preview_size[1] == 0 {
            return None;
        }
        let w = (PREVIEW_WIDTH_PT * scale).min(screen_px.width() * 0.35);
        let gap = PREVIEW_GAP_PT * scale;
        let max_h = (hole_px.height()).min(screen_px.height() - 16.0 * scale);
        let aspect = preview_size[1] as f32 / preview_size[0] as f32;
        let h = (w * aspect).clamp(32.0 * scale, max_h.max(32.0 * scale));
        let x = if hole_px.right() + gap + w <= screen_px.right() - 4.0 * scale {
            hole_px.right() + gap
        } else if hole_px.left() - gap - w >= screen_px.left() + 4.0 * scale {
            hole_px.left() - gap - w
        } else {
            return None;
        };
        let y = hole_px
            .top()
            .clamp(screen_px.top() + 8.0 * scale, (screen_px.bottom() - h - 8.0 * scale).max(0.0));
        Some(Rect::from_min_size(pos2(x, y), vec2(w, h)))
    }

    /// 停止抓取并返回拼接好的长图。
    pub(super) fn finish(&mut self) -> Option<RgbaImage> {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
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
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
