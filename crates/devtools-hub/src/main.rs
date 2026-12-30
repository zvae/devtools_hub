//! DevTools Hub：类 PasteNow 的剪贴板历史管理器，支持 macOS 与 Windows。
//!
//! 结构：
//! - `monitor`：后台线程轮询剪贴板序号（macOS 的 changeCount / Windows 的
//!   GetClipboardSequenceNumber），按规则记录到 SQLite；
//! - `hotkey` / `tray`：全局快捷键与菜单栏 / 托盘图标，唤起面板；
//! - `middle_click` / `selection` / `tools`：鼠标中键快捷面板（参照 uTools）：读取其他应用中
//!   选中的内容，列出能处理它的功能（目前是 JSON 编辑器）；
//! - `snip`：截屏与贴图（参照 Snipaste）中与平台、界面无关的计算，界面在 `ui::snipper` / `ui::pin`；
//! - `ui`：egui 面板（搜索、分类、预览、键盘操作）与设置页；
//! - `update`：检查 GitHub Releases 上的新版本，提示升级并在应用内安装；
//! - `platform`：各平台的原生能力（剪贴板读写、模拟粘贴 / 复制、鼠标中键监听、窗口控制、
//!   程序图标、开机启动）。

// Windows 发布版不弹出控制台窗口；调试版保留控制台以便查看日志。
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(any(target_os = "macos", windows))]
mod controller;
#[cfg(any(target_os = "macos", windows))]
mod diagnostics;
#[cfg(any(target_os = "macos", windows))]
mod hotkey;
mod keys;
mod licenses;
#[cfg(any(target_os = "macos", windows))]
mod middle_click;
#[cfg(any(target_os = "macos", windows))]
mod monitor;
#[cfg(any(target_os = "macos", windows))]
mod platform;
#[cfg(any(target_os = "macos", windows))]
mod selection;
#[cfg(any(target_os = "macos", windows))]
mod settings;
#[cfg(any(target_os = "macos", windows))]
mod shared;
#[cfg(any(target_os = "macos", windows))]
mod shutdown;
#[cfg(any(target_os = "macos", windows))]
mod snip;
#[cfg(any(target_os = "macos", windows))]
mod tools;
#[cfg(any(target_os = "macos", windows))]
mod tray;
#[cfg(any(target_os = "macos", windows))]
mod ui;
#[cfg(any(target_os = "macos", windows))]
mod update;

use std::path::PathBuf;

/// 命令行参数。
#[derive(Clone, Debug, Default)]
pub struct Args {
    /// 启动后立即显示面板。
    pub show: bool,
    pub data_dir: Option<PathBuf>,
    /// 监听指定名称的私有剪贴板而不是系统剪贴板（调试用）。
    pub pasteboard: Option<String>,
    /// 由旧版本在应用内更新后启动：等旧进程退出，启动后显示设置页底部的版本信息。
    pub after_update: bool,
    /// 启动后立即截屏（对应 Snipaste 的命令行 `snip`）。
    pub snip: bool,
    /// 启动后把这张图片贴到屏幕上（对应 Snipaste 的命令行 `paste --files`）。
    pub pin: Option<PathBuf>,
    /// 导出内嵌许可后退出，不初始化监听、更新或图形界面。
    pub license_file: Option<PathBuf>,
}

/// `--help` 的输出。
const HELP: &str = "DevTools Hub 剪贴板历史

用法: devtools-hub [选项]

选项:
  --show                 启动后立即显示面板
  --data-dir <目录>      数据目录（默认 macOS 为 ~/Library/Application Support/DevToolsHub，
                         Windows 为 %LOCALAPPDATA%\\DevToolsHub；
                         也可用环境变量 DEVTOOLS_HUB_DATA_DIR 指定）
  --pasteboard <名称>    监听指定名称的私有剪贴板（调试用，仅 macOS，不影响系统剪贴板）
  --snip                 启动后立即截屏
  --pin <图片>           启动后把图片贴到屏幕上
  --licenses <新文件>     导出许可 HTML 后退出（不覆盖已有文件）
  -h, --help             显示帮助";

impl Args {
    /// 解析命令行参数；`--help` 时打印帮助并返回 `None`。
    fn parse() -> Result<Option<Self>, String> {
        let mut args = Args::default();
        let mut iter = std::env::args().skip(1);
        while let Some(arg) = iter.next() {
            match arg.as_str() {
                "--show" => args.show = true,
                "--data-dir" => {
                    args.data_dir = Some(iter.next().ok_or("--data-dir 需要一个目录")?.into())
                }
                "--pasteboard" => {
                    args.pasteboard = Some(iter.next().ok_or("--pasteboard 需要一个名称")?)
                }
                "--snip" => args.snip = true,
                "--pin" => args.pin = Some(iter.next().ok_or("--pin 需要一张图片")?.into()),
                "--licenses" => {
                    args.license_file =
                        Some(iter.next().ok_or("--licenses 需要一个新文件路径")?.into())
                }
                // 内部参数，不在帮助中列出。
                "--after-update" => args.after_update = true,
                "-h" | "--help" => return Ok(None),
                // Finder/launchd 启动 .app 时可能附带 -psn_ 参数
                other if other.starts_with("-psn_") => {}
                other => return Err(format!("未知参数：{other}")),
            }
        }
        Ok(Some(args))
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
fn main() {
    eprintln!("DevTools Hub 剪贴板历史目前只支持 macOS 和 Windows。");
    std::process::exit(1);
}

#[cfg(any(target_os = "macos", windows))]
fn main() -> anyhow::Result<()> {
    use std::time::{Duration, Instant};

    use anyhow::{anyhow, Context};
    use tracing_subscriber::EnvFilter;

    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("info,wgpu=warn,naga=warn,eframe=warn")),
        )
        .init();

    let args = match Args::parse() {
        Ok(Some(args)) => args,
        Ok(None) => {
            println!("{HELP}");
            return Ok(());
        }
        Err(err) => {
            eprintln!("{err}\n\n{HELP}");
            std::process::exit(2);
        }
    };

    if let Some(path) = &args.license_file {
        licenses::export(path).context("导出许可失败")?;
        return Ok(());
    }

    let data_dir = settings::resolve_data_dir(args.data_dir.clone())?;
    // 同一数据目录只允许一个实例，否则会重复记录、重复注册快捷键。
    // 应用内更新后由旧版本启动时，旧进程可能还没退出，稍等它释放锁。
    let lock_file = std::fs::File::create(data_dir.join(".lock")).context("创建锁文件失败")?;
    let wait = if args.after_update {
        Duration::from_secs(15)
    } else {
        Duration::ZERO
    };
    let deadline = Instant::now() + wait;
    while lock_file.try_lock().is_err() {
        if Instant::now() >= deadline {
            eprintln!(
                "DevTools Hub 已经在运行（数据目录 {}）。",
                data_dir.display()
            );
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    update::cleanup();

    controller::init_main_thread();
    let settings = settings::Settings::load(&data_dir)?;
    let shared = shared::Shared::new(&settings);
    let monitor_store =
        devtools_clipboard::Store::open(&data_dir).context("打开剪贴板数据库失败")?;
    shared.shutdown.track(monitor::spawn(
        shared.clone(),
        monitor_store,
        args.pasteboard.clone(),
    ));
    update::spawn(shared.clone());
    #[cfg(windows)]
    let session_listener = {
        let shared = shared.clone();
        platform::session::SessionListener::start(move || {
            shared.request_exit(true);
            if !shared.shutdown.wait_finished(shutdown::SESSION_WAIT) {
                tracing::warn!("系统退出等待清理超时，交还系统处理");
            }
        })
        .inspect_err(|error| tracing::error!("无法监听系统关机和注销：{error}"))
        .ok()
    };

    let viewport = egui::ViewportBuilder::default()
        .with_title("DevTools Hub")
        .with_inner_size(settings.panel_size())
        // 同一个窗口也用作鼠标中键快捷面板，最小尺寸要容得下它。
        .with_min_inner_size(if settings.panel_mode == settings::PanelMode::Split {
            [600.0, 360.0]
        } else {
            [240.0, 120.0]
        })
        .with_decorations(false)
        .with_resizable(true)
        .with_visible(false)
        .with_window_level(egui::WindowLevel::AlwaysOnTop);
    // macOS：透明窗口 + 原生毛玻璃背景。应用图标用 .app 里的 AppIcon.icns，
    // 传空图标是为了阻止 eframe 在运行时把它换成 egui 的默认图标。
    #[cfg(target_os = "macos")]
    let viewport = viewport
        .with_transparent(true)
        .with_has_shadow(true)
        .with_icon(egui::IconData::default());
    // Windows：不在任务栏显示按钮（只在通知区域常驻）；不透明窗口，圆角交给 DWM。
    // 窗口图标在 Alt+Tab 中显示；exe 文件的图标由 build.rs 嵌入。
    #[cfg(windows)]
    let viewport = {
        let icon = image::load_from_memory(include_bytes!("../assets/icon.png"))
            .context("解码窗口图标失败")?
            .into_rgba8();
        viewport.with_taskbar(false).with_icon(egui::IconData {
            width: icon.width(),
            height: icon.height(),
            rgba: icon.into_raw(),
        })
    };

    let options = eframe::NativeOptions {
        viewport,
        centered: true,
        event_loop_builder: event_loop_hook(),
        ..Default::default()
    };
    #[cfg(windows)]
    let (options, auto_selected_gl) = {
        let mut options = options;
        let (backends, auto_selected_gl) = select_windows_backends();
        // Windows 原生截屏遮罩与贴图已默认启用，不再依赖整屏 egui 截图视口，优先走 GL 后端：
        // AMD 核显实测启动待机工作集从 DX12 的约 364 MB（Vulkan 约 326 MB）降到约 125 MB，
        // 着色器编译也明显更快；探测不到可用硬件 OpenGL 时自动回退到 DX12。
        // 保留 WGPU_BACKEND 覆盖（如 dx12 / vulkan），方便排查特定驱动问题。
        if let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup
        {
            setup.instance_descriptor.backends = backends;
        }
        (options, auto_selected_gl)
    };

    #[cfg(windows)]
    let app_entered = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    #[cfg(windows)]
    let app_entered_flag = app_entered.clone();
    let app_shared = shared.clone();
    let result = eframe::run_native(
        "DevTools Hub",
        options,
        Box::new(move |cc| {
            #[cfg(windows)]
            app_entered_flag.store(true, std::sync::atomic::Ordering::Relaxed);
            let app = ui::HubApp::new(cc, app_shared, data_dir, settings, &args)?;
            Ok(Box::new(app))
        }),
    )
    .map_err(|err| anyhow!("{err}"));
    // 启动失败或事件循环直接结束也要停止监听，随后才能释放数据目录锁。
    if !shared.shutdown.wait_finished(Duration::ZERO) {
        shared.shutdown.request(false);
        update::shutdown(&shared);
        let remaining = shared
            .shutdown
            .join_until(Instant::now() + shutdown::CLEANUP_BUDGET);
        if !remaining.is_empty() {
            tracing::warn!("退出时仍有后台任务：{remaining:?}");
        }
        shared.shutdown.finish();
    }
    #[cfg(windows)]
    drop(session_listener);
    // 先释放单实例锁，再（如果需要）拉起新版本，否则新进程会以为已有实例在运行。
    drop(lock_file);
    shared.shutdown.mark_exited();
    #[cfg(windows)]
    if auto_selected_gl
        && !app_entered.load(std::sync::atomic::Ordering::Relaxed)
        && std::env::var_os(GPU_FALLBACK_ENV).is_none()
    {
        if let Err(err) = &result {
            tracing::warn!("GL 后端启动失败（{err}），自动以 DX12 重启");
            if let Ok(()) = relaunch_with_dx12() {
                return Ok(());
            }
        }
    }
    // 托盘退出、更新重启都先正常结束事件循环（搜索模块已在 `on_exit` 里有界停止），
    // 更新重启在这里重新拉起新版本（§4.6）。
    if !shared.shutdown.system_session() {
        update::relaunch_if_pending();
    }
    result?;
    // macOS：输入法 / objc 的线程局部析构在进程退出时会 panic
    // （fatal runtime error: thread local panicked on drop）。此时需要保存的状态、
    // 搜索线程的停止和更新重启的子进程都已经处理完，直接结束进程，跳过这些析构。
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn _exit(status: i32) -> !;
        }
        // SAFETY: 只结束当前进程，不再执行任何析构 / atexit。
        unsafe { _exit(0) }
    }
    #[cfg(not(target_os = "macos"))]
    Ok(())
}

/// 等价于 Info.plist 中的 LSUIElement：不显示 Dock 图标，只在菜单栏常驻。
#[cfg(target_os = "macos")]
fn event_loop_hook() -> Option<eframe::EventLoopBuilderHook> {
    Some(Box::new(|builder| {
        use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
        builder
            .with_activation_policy(ActivationPolicy::Accessory)
            .with_activate_ignoring_other_apps(false);
    }))
}

#[cfg(windows)]
fn event_loop_hook() -> Option<eframe::EventLoopBuilderHook> {
    None
}

/// 内部环境变量：标记已自动回退过一次 DX12，防止异常环境中反复重启。
#[cfg(windows)]
const GPU_FALLBACK_ENV: &str = "DEVTOOLS_HUB_GPU_FALLBACK";

/// Windows 后端选择：显式 `WGPU_BACKEND` 优先；否则只探测 GL，避免把 DX12 驱动加载进内存。
/// 探测不到可用硬件 OpenGL 时直接回退到 DX12；返回第二个值表示是否自动选择了 GL。
#[cfg(windows)]
fn select_windows_backends() -> (wgpu::Backends, bool) {
    if let Some(backends) = wgpu::Backends::from_env() {
        tracing::info!("使用环境变量 WGPU_BACKEND 指定的渲染后端：{backends:?}");
        return (backends, false);
    }
    if probe_gl_backend() {
        (wgpu::Backends::GL, true)
    } else {
        tracing::warn!("未检测到可用的硬件 OpenGL 驱动，自动回退到 DX12");
        (wgpu::Backends::DX12, false)
    }
}

/// 判断 GL 适配器是否可用：排除 CPU 软渲染与 Windows 自带的 GDI Generic（OpenGL 1.1）。
/// 注意 AMD 核显在 GL 下上报为 `DeviceType::Other`，因此不能只接受 Integrated/DiscreteGpu。
#[cfg(windows)]
fn is_usable_gl_adapter(info: &wgpu::AdapterInfo) -> bool {
    info.backend == wgpu::Backend::Gl
        && info.device_type != wgpu::DeviceType::Cpu
        && !info.name.to_ascii_lowercase().contains("gdi generic")
}

/// 仅用 `Backends::GL` 探测是否存在可用 OpenGL 适配器（不触碰 DX12 / Vulkan 驱动）。
#[cfg(windows)]
fn probe_gl_backend() -> bool {
    let result = std::panic::catch_unwind(|| {
        use std::future::Future;
        use std::task::{Context, Poll, Waker};

        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::GL,
            flags: wgpu::InstanceFlags::empty(),
            memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
            backend_options: wgpu::BackendOptions::from_env_or_default(),
            display: None,
        });
        let future = std::pin::pin!(instance.enumerate_adapters(wgpu::Backends::GL));
        let mut cx = Context::from_waker(Waker::noop());
        let adapters = match future.poll(&mut cx) {
            Poll::Ready(adapters) => adapters,
            Poll::Pending => Vec::new(),
        };
        if let Some(adapter) = adapters
            .iter()
            .find(|adapter| is_usable_gl_adapter(&adapter.get_info()))
        {
            let info = adapter.get_info();
            tracing::info!(
                "检测到可用 OpenGL 适配器：{}（{}）",
                info.name,
                info.driver_info
            );
            true
        } else {
            let names: Vec<String> = adapters
                .iter()
                .map(|adapter| {
                    let info = adapter.get_info();
                    format!("{} ({:?})", info.name, info.device_type)
                })
                .collect();
            tracing::info!("OpenGL 探测未找到可用硬件适配器：{names:?}");
            false
        }
    });
    match result {
        Ok(ok) => ok,
        Err(_) => {
            tracing::warn!("探测 OpenGL 时发生异常，按不可用处理");
            false
        }
    }
}

/// GL 通过了适配器探测但仍在建窗口/设备阶段失败时，带 `WGPU_BACKEND=dx12` 自动重启一次。
#[cfg(windows)]
fn relaunch_with_dx12() -> anyhow::Result<()> {
    let exe = std::env::current_exe()?;
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    std::process::Command::new(exe)
        .args(args)
        .env("WGPU_BACKEND", "dx12")
        .env(GPU_FALLBACK_ENV, "1")
        .spawn()
        .inspect_err(|err| tracing::error!("自动以 DX12 重启失败：{err}"))?;
    Ok(())
}

#[cfg(all(test, windows))]
mod windows_backend_tests {
    use super::is_usable_gl_adapter;

    fn adapter_info(name: &str, device_type: wgpu::DeviceType, backend: wgpu::Backend) -> wgpu::AdapterInfo {
        wgpu::AdapterInfo {
            name: name.into(),
            vendor: 0,
            device: 0,
            device_type,
            driver: String::new(),
            driver_info: String::new(),
            backend,
            device_pci_bus_id: String::new(),
            subgroup_min_size: 0,
            subgroup_max_size: 0,
            transient_saves_memory: None,
            limit_bucket: None,
        }
    }

    #[test]
    fn accepts_hardware_gl_including_other_device_type() {
        assert!(is_usable_gl_adapter(&adapter_info(
            "AMD Radeon(TM) Graphics",
            wgpu::DeviceType::Other,
            wgpu::Backend::Gl,
        )));
        assert!(is_usable_gl_adapter(&adapter_info(
            "NVIDIA GeForce RTX",
            wgpu::DeviceType::DiscreteGpu,
            wgpu::Backend::Gl,
        )));
    }

    #[test]
    fn rejects_gdi_generic_cpu_and_non_gl() {
        assert!(!is_usable_gl_adapter(&adapter_info(
            "GDI Generic",
            wgpu::DeviceType::Other,
            wgpu::Backend::Gl,
        )));
        assert!(!is_usable_gl_adapter(&adapter_info(
            "llvmpipe",
            wgpu::DeviceType::Cpu,
            wgpu::Backend::Gl,
        )));
        assert!(!is_usable_gl_adapter(&adapter_info(
            "AMD Radeon(TM) Graphics",
            wgpu::DeviceType::IntegratedGpu,
            wgpu::Backend::Dx12,
        )));
    }
}
