//! 隐藏着创建的遮罩什么时候可以露出来（Windows，见 `floating::OVERLAY_STARTS_HIDDEN`）。
//!
//! 遮罩创建时的尺寸不对，由平台层用 `SetWindowPos` 铺满显示器。这一步在界面回调里同步完成，
//! winit 把随之而来的 `Resized` 排进队列，等回调返回后才交给 eframe 去调整 wgpu 交换链的尺寸；
//! 而 egui 每帧直接读窗口当前的尺寸来排版。于是摆好窗口的那一帧按铺满屏幕排版、却画进旧尺寸的交换链：
//! 只画出了截图的左上一块，DWM 再把它拉伸到整个窗口（录屏里截屏开始时整屏放大、闪一下）。
//!
//! 下一帧交换链的尺寸就对了，但“画了”不等于“显示了”：第一次截屏要上传整屏的截图，GPU 要画好一阵，
//! 这期间屏幕上还是拉伸的那一帧。所以在遮罩里放一个什么都不画的绘制回调，记下每帧画进去的交换链尺寸，
//! 等按显示器尺寸画的一帧在 GPU 上画完了才露出来。
//!
//! 必须在 `paint` 里记录尺寸：egui-wgpu 在取得交换链图像之前就调用 `prepare`，
//! 取得图像失败时会跳过绘制，但仍提交空队列、触发完成回调。只检查 `prepare` 会把没画过的黑底露出来。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui_wgpu::{self, wgpu, CallbackResources, CallbackTrait, ScreenDescriptor};
use egui::{vec2, Painter, Rect};

/// 一直没能画好首帧时取消截屏，避免露出黑底或让不可见的遮罩一直挡住鼠标。
const TIMEOUT: Duration = Duration::from_secs(3);

pub(super) enum Status {
    Waiting,
    Ready,
    Failed,
}

/// 等遮罩按显示器的尺寸画好一帧再露出来。
#[derive(Default)]
pub(super) struct Reveal {
    shared: Arc<Shared>,
    /// 开始等待首帧的时间；跳过绘制时重绘可能很快，不能用帧数当超时。
    started: Option<Instant>,
}

#[derive(Default)]
struct Shared {
    /// 上一帧画进去的交换链尺寸（物理像素，宽在高 32 位）；还没画过时为 0。
    painted: AtomicU64,
    /// 按显示器尺寸画的一帧已经在 GPU 上画完。
    done: AtomicBool,
}

impl Reveal {
    /// 每帧调用（窗口摆好之后、露出来之前）：检查是否按 `size`（物理像素）画好一帧。
    pub(super) fn status(&mut self, painter: &Painter, size: [f64; 2]) -> Status {
        if self.shared.done.load(Ordering::Relaxed) {
            return Status::Ready;
        }
        if self.started.get_or_insert_with(Instant::now).elapsed() >= TIMEOUT {
            tracing::warn!("截屏遮罩：首帧绘制超时，取消截屏");
            return Status::Failed;
        }
        let rect = Rect::from_min_size(painter.clip_rect().min, vec2(1.0, 1.0));
        painter.add(egui_wgpu::Callback::new_paint_callback(
            rect,
            Probe {
                shared: self.shared.clone(),
                expected: pack(size[0].round() as u32, size[1].round() as u32),
            },
        ));
        Status::Waiting
    }
}

fn pack(width: u32, height: u32) -> u64 {
    (u64::from(width) << 32) | u64::from(height)
}

/// 什么都不画：在实际绘制时记下交换链尺寸；下一帧准备时，等待上一帧在 GPU 上完成。
struct Probe {
    shared: Arc<Shared>,
    expected: u64,
}

impl CallbackTrait for Probe {
    fn prepare(
        &self,
        _device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen_descriptor: &ScreenDescriptor,
        _egui_encoder: &mut wgpu::CommandEncoder,
        _resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        // 只消费实际进入过渲染通道的帧；本帧若没能取得交换链图像，不能留下“已绘制”的记录。
        let previous = self.shared.painted.swap(0, Ordering::Relaxed);
        if previous == self.expected {
            let shared = self.shared.clone();
            queue.on_submitted_work_done(move || shared.done.store(true, Ordering::Relaxed));
        }
        Vec::new()
    }

    fn paint(
        &self,
        info: egui::PaintCallbackInfo,
        _render_pass: &mut wgpu::RenderPass<'static>,
        _resources: &CallbackResources,
    ) {
        let [width, height] = info.screen_size_px;
        self.shared
            .painted
            .store(pack(width, height), Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::wgpu::{create_render_state, default_wgpu_setup, WgpuTestRenderer};
    use egui_kittest::Harness;

    /// 模拟取得交换链图像失败：prepare 照常运行并提交，但没有 paint，不能因此露出窗口。
    #[test]
    #[ignore = "需要 GPU 离屏渲染，手动运行"]
    fn skipped_surface_frames_do_not_reveal_overlay() {
        let state = create_render_state(
            default_wgpu_setup(),
            egui_wgpu::RendererOptions::PREDICTABLE,
        );
        let shared = Arc::new(Shared::default());
        let probe = Probe {
            shared: shared.clone(),
            expected: pack(64, 48),
        };
        let screen = ScreenDescriptor {
            size_in_pixels: [64, 48],
            pixels_per_point: 1.0,
        };
        for _ in 0..2 {
            let mut encoder = state.device.create_command_encoder(&Default::default());
            probe.prepare(
                &state.device,
                &state.queue,
                &screen,
                &mut encoder,
                &mut CallbackResources::default(),
            );
            state.queue.submit([encoder.finish()]);
            state
                .device
                .poll(wgpu::PollType::wait_indefinitely())
                .unwrap();
            assert!(
                !shared.done.load(Ordering::Relaxed),
                "跳过的帧不能算作已绘制"
            );
            assert_eq!(shared.painted.load(Ordering::Relaxed), 0);
        }

        // 经过真实渲染通道后，下一帧才可以等待上一帧的 GPU 完成通知。
        let callback_shared = shared.clone();
        let mut harness = Harness::builder()
            .with_size(vec2(64.0, 48.0))
            .renderer(WgpuTestRenderer::from_render_state(state))
            .build_ui(move |ui| {
                ui.painter().add(egui_wgpu::Callback::new_paint_callback(
                    ui.max_rect(),
                    Probe {
                        shared: callback_shared.clone(),
                        expected: pack(64, 48),
                    },
                ));
            });
        harness.render().expect("首帧渲染失败");
        assert!(!shared.done.load(Ordering::Relaxed));
        assert_eq!(shared.painted.load(Ordering::Relaxed), pack(64, 48));
        harness.step();
        harness.render().expect("第二帧渲染失败");
        assert!(shared.done.load(Ordering::Relaxed));
    }
}
