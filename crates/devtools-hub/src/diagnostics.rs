//! 诊断信息收集：用于用户反馈截图、DPI、多屏、渲染后端或更新版本问题时一键复制排查基线。

use std::fmt::Write as _;
use std::sync::{Mutex, OnceLock};

use crate::platform::screen;
use crate::update;

/// 当前图形后端与显卡适配器信息（启动时从 `eframe::CreationContext::wgpu_render_state` 记录）。
#[derive(Clone, Debug)]
pub struct GpuInfo {
    pub backend: String,
    pub adapter: String,
    pub device_type: String,
    pub driver: String,
}

/// 最近一次截屏的关键尺寸与修正记录。
#[derive(Clone, Debug, Default)]
pub struct SnipRecord {
    pub target_frame: Option<[f64; 4]>,
    pub actual_client: Option<[i32; 4]>,
    pub image_size: Option<[u32; 2]>,
    pub screen_size_px: Option<[u32; 2]>,
    pub scale: Option<f32>,
    pub overlay_corrected: bool,
    pub annotated_export: bool,
}

/// 一块显示器的诊断信息。
#[derive(Clone, Debug)]
pub struct DisplayInfo {
    pub name: String,
    pub frame: [f64; 4],
    pub work_area: Option<[f64; 4]>,
    pub scale: f32,
    pub dpi: Option<u32>,
    pub color_info: Option<String>,
}

static GPU_INFO: OnceLock<GpuInfo> = OnceLock::new();
static LAST_SNIP: Mutex<Option<SnipRecord>> = Mutex::new(None);

/// 记录当前进程使用的 `wgpu` 后端与适配器信息。
pub fn set_gpu(info: GpuInfo) {
    let _ = GPU_INFO.set(info);
}

/// 开始一次新的截屏记录（重置上次的修正与导出标记）。
pub fn record_snip_capture(frame: [f64; 4], image_size: [u32; 2], scale: f32) {
    if let Ok(mut slot) = LAST_SNIP.lock() {
        *slot = Some(SnipRecord {
            target_frame: Some(frame),
            actual_client: None,
            image_size: Some(image_size),
            screen_size_px: None,
            scale: Some(scale),
            overlay_corrected: false,
            annotated_export: false,
        });
    }
}

/// 记录遮罩窗口实际摆位结果（Windows `place_overlay` 使用）。
#[cfg_attr(not(windows), allow(dead_code))]
pub fn record_snip_overlay(target: [i32; 4], actual: [i32; 4], corrected: bool) {
    if let Ok(mut slot) = LAST_SNIP.lock() {
        let record = slot.get_or_insert_with(SnipRecord::default);
        record.target_frame = Some(target.map(f64::from));
        record.actual_client = Some(actual);
        if corrected {
            record.overlay_corrected = true;
        }
    }
}

/// 记录截屏遮罩在 egui 中观测到的物理像素尺寸。
pub fn record_snip_screen_size(size_px: [u32; 2]) {
    if let Ok(mut slot) = LAST_SNIP.lock() {
        let record = slot.get_or_insert_with(SnipRecord::default);
        record.screen_size_px = Some(size_px);
    }
}

/// 记录最近一次截屏是否走了带标注导出路径。
pub fn record_snip_export(annotated: bool) {
    if let Ok(mut slot) = LAST_SNIP.lock() {
        let record = slot.get_or_insert_with(SnipRecord::default);
        record.annotated_export = annotated;
    }
}

/// 生成可复制的纯文本诊断报告。
pub fn format_report() -> String {
    let mut out = String::new();
    let _ = writeln!(out, "DevTools Hub 诊断信息");
    let _ = writeln!(out, "版本: {}", update::CURRENT_VERSION);
    let exe = std::env::current_exe()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|err| format!("获取失败 ({err})"));
    let _ = writeln!(out, "可执行文件: {exe}");
    let _ = writeln!(
        out,
        "架构 / 平台: {} / {}",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    let _ = writeln!(out, "系统版本: {}", screen::os_version());
    let _ = writeln!(out, "DPI 感知: {}", screen::dpi_awareness());
    let _ = writeln!(
        out,
        "后端配置: pin={}, snip={}",
        crate::platform::snip_host::pin_backend().label(),
        crate::platform::snip_host::snip_backend().label()
    );

    if let Some(gpu) = GPU_INFO.get() {
        let _ = writeln!(
            out,
            "渲染后端: {} | 适配器: {} ({}) | 驱动: {}",
            gpu.backend, gpu.adapter, gpu.device_type, gpu.driver
        );
    } else {
        let _ = writeln!(out, "渲染后端: 未记录");
    }

    let displays = screen::displays_info();
    let _ = writeln!(out, "显示器 ({}):", displays.len());
    for (idx, d) in displays.iter().enumerate() {
        let dpi_text = d
            .dpi
            .map_or_else(String::new, |dpi| format!(", DPI {dpi}"));
        let work_text = d.work_area.map_or_else(String::new, |wa| {
            format!(", 工作区 [{:.0}, {:.0}, {:.0}, {:.0}]", wa[0], wa[1], wa[2], wa[3])
        });
        let color_text = d
            .color_info
            .as_deref()
            .map_or_else(String::new, |info| format!(", 色彩 {info}"));
        let _ = writeln!(
            out,
            "  #{idx} {} frame=[{:.0}, {:.0}, {:.0}, {:.0}], 缩放 {:.2}x{dpi_text}{work_text}{color_text}",
            d.name, d.frame[0], d.frame[1], d.frame[2], d.frame[3], d.scale
        );
    }

    let last = LAST_SNIP.lock().ok().and_then(|s| s.clone());
    match last {
        Some(snip) => {
            let _ = writeln!(out, "最近一次截屏:");
            if let Some(t) = snip.target_frame {
                let _ = writeln!(out, "  target: [{:.0}, {:.0}, {:.0}, {:.0}]", t[0], t[1], t[2], t[3]);
            }
            if let Some(a) = snip.actual_client {
                let _ = writeln!(out, "  actual_client: [{}, {}, {}, {}]", a[0], a[1], a[2], a[3]);
            }
            if let Some(img) = snip.image_size {
                let _ = writeln!(out, "  image: {}x{}", img[0], img[1]);
            }
            if let Some(px) = snip.screen_size_px {
                let _ = writeln!(out, "  screen_size_px: {}x{}", px[0], px[1]);
            }
            if let Some(scale) = snip.scale {
                let _ = writeln!(out, "  scale: {scale:.2}");
            }
            let _ = writeln!(out, "  overlay_corrected: {}", snip.overlay_corrected);
            let _ = writeln!(out, "  annotated_export: {}", snip.annotated_export);
        }
        None => {
            let _ = writeln!(out, "最近一次截屏: 无记录");
        }
    }
    out
}
