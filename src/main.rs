#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod config;
mod layout;
mod protocol;
mod renderer;
mod sensors;
mod server;
mod theme;
mod tray;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use config::AppConfig;
use layout::CanvasLayout;
use log::{error, info, warn};
use protocol::LovingCoolDevice;
use renderer::{apply_rotation, encode_jpeg_capped, FrameRenderer};
use sensors::SensorCollector;
use server::{
    open_studio_window, read_running_studio_port, spawn_studio_server, DeviceRuntimeStatus,
    SharedStudioState,
};
use std::path::PathBuf;
use std::sync::{atomic::Ordering, Arc, RwLock};
use std::thread;
use std::time::{Duration, Instant};
use tray::{
    attach_parent_console_if_cli, spawn_tray_thread, SingleInstanceGuard, TrayCommand,
    TraySharedState,
};

#[derive(Parser)]
#[command(
    name = "LovingCoolRS",
    version,
    about = "超轻量级 Rust 雷利酷副屏驱动与可视化主题工作台"
)]
struct Cli {
    /// 指定配置文件路径（默认查找可执行文件所在目录的 config.toml）
    #[arg(short, long)]
    config: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// 列出本机所有枚举到的串口设备
    ListPorts,
    /// 采集并打印一次硬件传感器快照（不占用串口）
    DumpSensors,
    /// 渲染一帧当前画布布局到 PNG 预览图（不占用串口）
    Preview {
        #[arg(short, long, default_value = "preview.png")]
        out: PathBuf,
    },
    /// 连接副屏并查询型号/分辨率/固件版本/亮度
    Probe {
        #[arg(short, long)]
        port: Option<String>,
    },
    /// 设置副屏背光亮度 (0-100)
    Brightness {
        value: u8,
        #[arg(short, long)]
        port: Option<String>,
    },
    /// 重启副屏控制器
    Restart {
        #[arg(short, long)]
        port: Option<String>,
    },
    /// 发送单张图片到副屏
    SendImage {
        path: PathBuf,
        #[arg(long)]
        rotate: Option<u16>,
        #[arg(short, long)]
        port: Option<String>,
    },
    /// 启动后台守护进程（开机自启默认调用此模式，静默入托盘）
    Daemon {
        #[arg(short, long)]
        port: Option<String>,
        #[arg(long)]
        no_tray: bool,
        /// 启动后自动打开可视化主界面
        #[arg(long)]
        open_ui: bool,
    },
    /// 打开可视化主题编辑主界面（若守护进程未启动则一并启动）
    Studio,
}

fn main() -> Result<()> {
    attach_parent_console_if_cli();

    if std::env::var("RUST_LOG").is_err() {
        std::env::set_var("RUST_LOG", "info");
    }
    env_logger::init();

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let _ = std::env::set_current_dir(dir);
        }
    }

    let cli = Cli::parse();
    let cfg_path = cli.config.unwrap_or_else(AppConfig::default_path);
    let mut cfg = AppConfig::load(&cfg_path)?;

    // 无参数直接双击 .exe 时：启动后台（若未运行）并直接弹出 Studio 主界面
    let cmd = cli.command.unwrap_or(Commands::Daemon {
        port: None,
        no_tray: false,
        open_ui: true,
    });

    match cmd {
        Commands::ListPorts => {
            let ports = protocol::list_ports()?;
            if ports.is_empty() {
                println!("未发现任何串口设备");
                return Ok(());
            }
            for p in ports {
                let vidpid = match (p.vid, p.pid) {
                    (Some(v), Some(pid)) => format!("{:04X}:{:04X}", v, pid),
                    _ => "-".to_string(),
                };
                println!(
                    "{:<8} VID:PID={:<10} mfr={:?} product={:?} serial={:?}",
                    p.port_name, vidpid, p.manufacturer, p.product, p.serial_number
                );
            }
        }
        Commands::DumpSensors => {
            let mut collector = SensorCollector::new();
            let _ = collector.sample();
            thread::sleep(Duration::from_millis(400));
            let snap = collector.sample();
            println!("{}", serde_json::to_string_pretty(&snap)?);
        }
        Commands::Preview { out } => {
            let mut collector = SensorCollector::new();
            let _ = collector.sample();
            thread::sleep(Duration::from_millis(300));
            let snap = collector.sample();
            let layout_path = AppConfig::layout_path(&cfg_path);
            let layout =
                CanvasLayout::load_or_default(&layout_path, cfg.device.width, cfg.device.height);
            let mut renderer = FrameRenderer::new(
                cfg.device.width,
                cfg.device.height,
                &cfg.theme.font_path,
                &layout.background,
            )?;
            let img = renderer.render_layout_rgba(&layout, &snap, false);
            img.save(&out)
                .with_context(|| format!("保存预览图失败: {}", out.display()))?;
            println!(
                "已保存预览图: {} ({}x{})",
                out.display(),
                cfg.device.width,
                cfg.device.height
            );
        }
        Commands::Probe { port } => {
            let port_arg = port.unwrap_or(cfg.device.port);
            let mut dev = LovingCoolDevice::open(
                &port_arg,
                cfg.device.vid,
                cfg.device.pid,
                cfg.device.baudrate,
            )?;
            let info = dev.get_info()?;
            println!("串口: {}", dev.port_name());
            println!("型号: {}", info.model);
            println!("分辨率: {}x{}", info.width, info.height);
            println!(
                "固件版本: {} (JPEG 封包模式: {})",
                info.version,
                if info.uses_frame_wrapper() {
                    "len+sum"
                } else {
                    "raw"
                }
            );
            println!("亮度: {}%", info.brightness);
            println!("UID: {} (region={})", info.uid, info.region);
        }
        Commands::Brightness { value, port } => {
            let port_arg = port.unwrap_or(cfg.device.port);
            let mut dev = LovingCoolDevice::open(
                &port_arg,
                cfg.device.vid,
                cfg.device.pid,
                cfg.device.baudrate,
            )?;
            dev.set_brightness(value)?;
            println!("已设置亮度为 {}%", value.min(100));
        }
        Commands::Restart { port } => {
            let port_arg = port.unwrap_or(cfg.device.port);
            let mut dev = LovingCoolDevice::open(
                &port_arg,
                cfg.device.vid,
                cfg.device.pid,
                cfg.device.baudrate,
            )?;
            dev.restart()?;
            println!("已发送重启指令");
        }
        Commands::SendImage { path, rotate, port } => {
            let port_arg = port.unwrap_or(cfg.device.port);
            let mut dev = LovingCoolDevice::open(
                &port_arg,
                cfg.device.vid,
                cfg.device.pid,
                cfg.device.baudrate,
            )?;
            let info = dev.get_info().ok();
            let w = info
                .as_ref()
                .map(|i| i.width)
                .filter(|&v| v > 0)
                .unwrap_or(cfg.device.width);
            let h = info
                .as_ref()
                .map(|i| i.height)
                .filter(|&v| v > 0)
                .unwrap_or(cfg.device.height);
            let rot = rotate.unwrap_or(cfg.device.rotate);

            let img =
                image::open(&path).with_context(|| format!("打开图片失败: {}", path.display()))?;
            let resized = img.resize_to_fill(w, h, image::imageops::FilterType::Lanczos3);
            let rotated = apply_rotation(resized, rot).to_rgb8();
            let jpeg =
                encode_jpeg_capped(&rotated, cfg.device.max_jpeg_kb, cfg.device.jpeg_quality)?;
            dev.send_jpeg_frame(&jpeg)?;
            println!(
                "已发送图片 {} ({}x{}, {} bytes)",
                path.display(),
                w,
                h,
                jpeg.len()
            );
        }
        Commands::Studio => {
            run_daemon(cfg, cfg_path, true)?;
        }
        Commands::Daemon {
            port,
            no_tray,
            open_ui,
        } => {
            if let Some(p) = port {
                cfg.device.port = p;
            }
            if no_tray {
                cfg.runtime.tray = false;
            }
            run_daemon(cfg, cfg_path, open_ui)?;
        }
    }

    Ok(())
}

fn run_daemon(cfg: AppConfig, cfg_path: PathBuf, open_ui_on_start: bool) -> Result<()> {
    // 若已有后台实例运行：直接唤醒并打开它的 Studio 主界面窗口，然后退出当前进程
    let Some(_instance_guard) = SingleInstanceGuard::try_acquire() else {
        if let Some(port) = read_running_studio_port() {
            info!("检测到后台实例正在运行，直接打开 Studio 窗口 (port={})", port);
            open_studio_window(port);
        }
        return Ok(());
    };

    let layout_path = AppConfig::layout_path(&cfg_path);
    let mut initial_layout =
        CanvasLayout::load_or_default(&layout_path, cfg.device.width, cfg.device.height);
    if initial_layout.background.is_empty() && !cfg.theme.background.is_empty() {
        initial_layout.background = cfg.theme.background.clone();
    }
    if !layout_path.exists() {
        let _ = initial_layout.save(&layout_path);
    }

    let mut collector = SensorCollector::new();
    let initial_snap = collector.sample();

    let tray_state = TraySharedState::new(cfg_path.clone());
    let shared = Arc::new(RwLock::new(SharedStudioState {
        config: cfg.clone(),
        config_path: cfg_path,
        layout: initial_layout.clone(),
        layout_path,
        sensors: initial_snap.clone(),
        device_status: DeviceRuntimeStatus::default(),
        latest_preview_jpeg: Vec::new(),
        revision: 1,
    }));

    let studio_port = spawn_studio_server(shared.clone(), tray_state.clone())?;
    tray_state
        .studio_port
        .store(studio_port, Ordering::Relaxed);

    if cfg.runtime.tray {
        spawn_tray_thread(tray_state.clone());
    }

    if open_ui_on_start {
        open_studio_window(studio_port);
    }

    let mut renderer = FrameRenderer::new(
        cfg.device.width,
        cfg.device.height,
        &cfg.theme.font_path,
        &initial_layout.background,
    )?;

    // 预先生成第一帧预览图，使 UI 打开瞬间即有真机画面
    if let Ok((prev_jpg, _)) = renderer.render_pair_jpegs(
        &initial_layout,
        &initial_snap,
        cfg.device.rotate,
        cfg.device.max_jpeg_kb,
        cfg.device.jpeg_quality,
    ) {
        if let Ok(mut g) = shared.write() {
            g.latest_preview_jpeg = prev_jpg;
        }
    }

    let mut cached_snap = initial_snap;
    let mut last_sensor_at = Instant::now();
    let mut device: Option<LovingCoolDevice> = None;
    let mut last_seen_rev = 0u64;
    let mut last_bg_path = initial_layout.background.clone();

    info!("LovingCoolRS 守护进程已启动 (studio_port={})", studio_port);

    while !tray_state.quit.load(Ordering::Relaxed) {
        let tick_start = Instant::now();

        let (cur_cfg, cur_layout, cur_rev) = {
            let g = shared.read().expect("shared lock");
            (g.config.clone(), g.layout.clone(), g.revision)
        };

        let sensor_interval = Duration::from_millis(cur_cfg.runtime.sensor_interval_ms.max(200));
        let frame_interval = Duration::from_millis(cur_cfg.runtime.frame_interval_ms.max(40));
        let reconnect_interval =
            Duration::from_millis(cur_cfg.runtime.reconnect_interval_ms.max(500));

        if let Some(cmd) = tray_state.take_command() {
            match cmd {
                TrayCommand::TogglePause => {
                    info!(
                        "推流状态已切换为: {}",
                        if tray_state.paused.load(Ordering::Relaxed) {
                            "暂停"
                        } else {
                            "运行中"
                        }
                    );
                }
                TrayCommand::SetBrightness(v) => {
                    if let Some(dev) = device.as_mut() {
                        if let Err(e) = dev.set_brightness(v) {
                            warn!("设置亮度失败: {}", e);
                        } else {
                            info!("已切换亮度: {}%", v);
                        }
                    }
                }
                TrayCommand::RestartScreen => {
                    if let Some(dev) = device.as_mut() {
                        let _ = dev.restart();
                        info!("已发送重启屏幕指令");
                    }
                    device = None;
                    if let Ok(mut g) = shared.write() {
                        g.device_status.connected = false;
                    }
                }
                TrayCommand::Quit => break,
            }
        }

        if last_sensor_at.elapsed() >= sensor_interval {
            cached_snap = collector.sample();
            last_sensor_at = Instant::now();
            if let Ok(mut g) = shared.write() {
                g.sensors = cached_snap.clone();
            }
        }

        if device.is_none() {
            match LovingCoolDevice::open(
                &cur_cfg.device.port,
                cur_cfg.device.vid,
                cur_cfg.device.pid,
                cur_cfg.device.baudrate,
            ) {
                Ok(mut dev) => {
                    let info_opt = dev.get_info().ok();
                    let status = DeviceRuntimeStatus::from_info(
                        dev.port_name(),
                        info_opt.as_ref(),
                        cur_cfg.device.width,
                        cur_cfg.device.height,
                    );
                    info!(
                        "副屏已识别: {} ({}x{}, fw={})",
                        status.model, status.width, status.height, status.version
                    );
                    let _ = dev.set_brightness(cur_cfg.device.brightness);
                    if renderer.dimensions() != (status.width, status.height) {
                        renderer = FrameRenderer::new(
                            status.width,
                            status.height,
                            &cur_cfg.theme.font_path,
                            &cur_layout.background,
                        )?;
                    }
                    if let Ok(mut g) = shared.write() {
                        g.device_status = status;
                    }
                    device = Some(dev);
                }
                Err(e) => {
                    // 即使串口未连接，当布局发生变化时也刷新 UI 预览帧
                    if cur_rev != last_seen_rev {
                        if let Ok((prev_jpg, _)) = renderer.render_pair_jpegs(
                            &cur_layout,
                            &cached_snap,
                            cur_cfg.device.rotate,
                            cur_cfg.device.max_jpeg_kb,
                            cur_cfg.device.jpeg_quality,
                        ) {
                            if let Ok(mut g) = shared.write() {
                                g.latest_preview_jpeg = prev_jpg;
                            }
                        }
                        last_seen_rev = cur_rev;
                    }
                    warn!("连接副屏失败，稍后重试: {}", e);
                    thread::sleep(reconnect_interval);
                    continue;
                }
            }
        }

        // 切换壁纸/主题时强制重发 0x11 唤醒，防止副屏停留在内置默认画面
        if cur_layout.background != last_bg_path {
            last_bg_path = cur_layout.background.clone();
            if let Some(dev) = device.as_mut() {
                dev.force_relive();
            }
        }

        // 渲染帧并推送到副屏 + 更新 Studio 实时预览缓存
        match renderer.render_pair_jpegs(
            &cur_layout,
            &cached_snap,
            cur_cfg.device.rotate,
            cur_cfg.device.max_jpeg_kb,
            cur_cfg.device.jpeg_quality,
        ) {
            Ok((prev_jpg, dev_jpg)) => {
                if let Ok(mut g) = shared.write() {
                    g.latest_preview_jpeg = prev_jpg;
                }
                last_seen_rev = cur_rev;

                if !tray_state.paused.load(Ordering::Relaxed) {
                    if let Some(dev) = device.as_mut() {
                        if let Err(e) = dev.send_jpeg_frame(&dev_jpg) {
                            error!("推流失败，准备重连: {}", e);
                            device = None;
                            if let Ok(mut g) = shared.write() {
                                g.device_status.connected = false;
                            }
                            thread::sleep(reconnect_interval);
                            continue;
                        }
                    }
                }
            }
            Err(e) => error!("渲染帧失败: {}", e),
        }

        // 如果用户在 UI 里刚拖拽修改了布局，立刻短间隔跟手刷新，不傻等 1 秒
        let mut slept = Duration::ZERO;
        let step = Duration::from_millis(40);
        while tick_start.elapsed() < frame_interval && !tray_state.quit.load(Ordering::Relaxed) {
            if let Ok(g) = shared.read() {
                if g.revision != last_seen_rev {
                    break;
                }
            }
            let remain = frame_interval.saturating_sub(tick_start.elapsed());
            let s = remain.min(step);
            thread::sleep(s);
            slept += s;
            if slept >= frame_interval {
                break;
            }
        }
    }

    if let Some(dev) = device.as_mut() {
        let _ = dev.stop_live();
    }
    let _ = std::fs::remove_file(server::port_file_path());
    info!("LovingCoolRS 已退出");
    Ok(())
}
