//! 按需本地 Studio HTTP 服务与无地址栏独立桌面窗口启动器。
//!
//! 特点：
//! - 纯标准库 `std::net::TcpListener` 仅绑定 `127.0.0.1`，无外部请求时 0% CPU、<200KB 内存
//! - 用户关闭前端窗口后浏览器进程彻底退出，后台零 UI 内存残留

use crate::config::AppConfig;
use crate::layout::CanvasLayout;
use crate::protocol::DeviceInfo;
use crate::sensors::SensorSnapshot;
use crate::theme::{scan_vendor_themes, vendor_data_dir, LovingCoolTheme};
use crate::tray::{is_autostart_enabled, set_autostart_enabled, TrayCommand, TraySharedState};
use anyhow::{anyhow, Result};
use log::{info, warn};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{
    atomic::Ordering,
    Arc, RwLock,
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const STUDIO_HTML: &str = include_str!("studio.html");

#[derive(Debug, Clone, Default, Serialize)]
pub struct DeviceRuntimeStatus {
    pub connected: bool,
    pub port: String,
    pub model: String,
    pub version: String,
    pub uid: String,
    pub width: u32,
    pub height: u32,
}

impl DeviceRuntimeStatus {
    pub fn from_info(port: &str, info: Option<&DeviceInfo>, fallback_w: u32, fallback_h: u32) -> Self {
        match info {
            Some(i) => Self {
                connected: true,
                port: port.to_string(),
                model: i.model.clone(),
                version: i.version.clone(),
                uid: i.uid.clone(),
                width: if i.width > 0 { i.width } else { fallback_w },
                height: if i.height > 0 { i.height } else { fallback_h },
            },
            None => Self {
                connected: true,
                port: port.to_string(),
                model: "TXW818 LCD".into(),
                version: "-".into(),
                uid: "-".into(),
                width: fallback_w,
                height: fallback_h,
            },
        }
    }
}

pub struct SharedStudioState {
    pub config: AppConfig,
    pub config_path: PathBuf,
    pub layout: CanvasLayout,
    pub layout_path: PathBuf,
    pub sensors: SensorSnapshot,
    pub device_status: DeviceRuntimeStatus,
    pub latest_preview_jpeg: Vec<u8>,
    /// 布局或配置发生变更时递增，通知推流循环立即刷新下一帧
    pub revision: u64,
}

pub type SharedStateArc = Arc<RwLock<SharedStudioState>>;

pub fn port_file_path() -> PathBuf {
    AppConfig::app_dir().join(".studio_port")
}

/// 读取已运行实例记录的本地 Studio 端口
pub fn read_running_studio_port() -> Option<u16> {
    let txt = fs::read_to_string(port_file_path()).ok()?;
    txt.trim().parse::<u16>().ok()
}

/// 使用系统内置 Edge/Chrome `--app` 模式打开无地址栏原生感桌面窗口
pub fn open_studio_window(port: u16) {
    let url = format!("http://127.0.0.1:{}", port);

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;

        let browser_candidates = [
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        ];

        for browser in browser_candidates {
            if Path::new(browser).exists() {
                let res = Command::new(browser)
                    .arg(format!("--app={}", url))
                    .arg("--window-size=1280,860")
                    .arg("--disable-extensions")
                    .creation_flags(CREATE_NO_WINDOW)
                    .spawn();
                if res.is_ok() {
                    info!("已通过独立应用窗口打开 Studio: {}", url);
                    return;
                }
            }
        }

        // 回退到系统默认浏览器
        unsafe {
            use crate::tray::to_wide;
            use std::ptr::null_mut;
            use windows_sys::Win32::UI::Shell::ShellExecuteW;
            use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

            let op = to_wide("open");
            let target = to_wide(&url);
            ShellExecuteW(
                null_mut(),
                op.as_ptr(),
                target.as_ptr(),
                null_mut(),
                null_mut(),
                SW_SHOWNORMAL,
            );
        }
    }

    #[cfg(not(windows))]
    {
        let _ = url;
    }
}

/// 启动本地 `127.0.0.1` Studio HTTP 服务线程，返回实际监听端口
pub fn spawn_studio_server(shared: SharedStateArc, tray: TraySharedState) -> Result<u16> {
    // 优先绑定好记的固定本地端口，若被占用则自动回退随机空闲端口
    let listener = TcpListener::bind("127.0.0.1:37788")
        .or_else(|_| TcpListener::bind("127.0.0.1:0"))?;
    let port = listener.local_addr()?.port();
    let _ = fs::write(port_file_path(), port.to_string());
    info!("Studio 本地控制服务已就绪: http://127.0.0.1:{}", port);

    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let shared_cl = shared.clone();
            let tray_cl = tray.clone();
            std::thread::spawn(move || {
                let _ = handle_http_client(stream, shared_cl, tray_cl);
            });
        }
    });

    Ok(port)
}

#[derive(Serialize)]
struct ApiStateResponse {
    config: AppConfig,
    layout: CanvasLayout,
    sensors: SensorSnapshot,
    device: DeviceRuntimeStatus,
    autostart: bool,
    paused: bool,
}

#[derive(Deserialize)]
struct DeviceUpdateReq {
    brightness: Option<u8>,
    rotate: Option<u16>,
    frame_interval_ms: Option<u64>,
    sensor_interval_ms: Option<u64>,
    max_jpeg_kb: Option<f32>,
    autostart: Option<bool>,
    paused: Option<bool>,
    restart: Option<bool>,
}

#[derive(Deserialize)]
struct PresetReq {
    name: String,
    keep_background: Option<bool>,
}

#[derive(Deserialize)]
struct ImportVendorReq {
    full_path: String,
    convert_video: Option<bool>,
}

fn handle_http_client(
    mut stream: TcpStream,
    shared: SharedStateArc,
    tray: TraySharedState,
) -> Result<()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));

    // 读取 HTTP 请求头
    let mut buf = Vec::with_capacity(8192);
    let mut tmp = [0u8; 4096];
    let header_end;
    loop {
        let n = stream.read(&mut tmp)?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = find_subsequence(&buf, b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
        if buf.len() > 64 * 1024 {
            return send_json(&mut stream, 413, &serde_json::json!({"error": "header too large"}));
        }
    }

    let header_str = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = header_str.lines();
    let req_line = lines.next().unwrap_or("");
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let full_target = parts.next().unwrap_or("/");
    let (path, query_str) = match full_target.split_once('?') {
        Some((p, q)) => (p, q),
        None => (full_target, ""),
    };
    let query = parse_query(query_str);

    let mut content_len = 0usize;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                content_len = v.trim().parse::<usize>().unwrap_or(0);
            }
        }
    }

    if content_len > 50 * 1024 * 1024 {
        return send_json(&mut stream, 413, &serde_json::json!({"error": "payload > 50MB"}));
    }

    let mut body = buf[header_end..].to_vec();
    while body.len() < content_len {
        let n = stream.read(&mut tmp)?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(content_len);

    match (method, path) {
        ("GET", "/") => {
            send_bytes(&mut stream, 200, "text/html; charset=utf-8", STUDIO_HTML.as_bytes())
        }
        ("GET", "/favicon.ico") => {
            let ico = AppConfig::app_dir().join("app.ico");
            if let Ok(bytes) = fs::read(ico) {
                send_bytes(&mut stream, 200, "image/x-icon", &bytes)
            } else {
                send_bytes(&mut stream, 404, "text/plain", b"not found")
            }
        }
        ("GET", "/api/state") => {
            let guard = shared.read().map_err(|_| anyhow!("lock poisoned"))?;
            let resp = ApiStateResponse {
                config: guard.config.clone(),
                layout: guard.layout.clone(),
                sensors: guard.sensors.clone(),
                device: guard.device_status.clone(),
                autostart: is_autostart_enabled(),
                paused: tray.paused.load(Ordering::Relaxed),
            };
            send_json(&mut stream, 200, &resp)
        }
        ("GET", "/api/preview.jpg") => {
            let jpeg = {
                let guard = shared.read().map_err(|_| anyhow!("lock poisoned"))?;
                guard.latest_preview_jpeg.clone()
            };
            if jpeg.is_empty() {
                send_bytes(&mut stream, 204, "image/jpeg", &[])
            } else {
                send_bytes(&mut stream, 200, "image/jpeg", &jpeg)
            }
        }
        ("GET", "/api/image") => {
            let Some(file_path) = query.get("path") else {
                return send_bytes(&mut stream, 400, "text/plain", b"missing path");
            };
            serve_local_image(&mut stream, file_path)
        }
        ("GET", "/api/vendor-themes") => {
            let themes = scan_vendor_themes();
            send_json(&mut stream, 200, &themes)
        }
        ("POST", "/api/layout") => {
            let new_layout: CanvasLayout = serde_json::from_slice(&body)?;
            let should_save = query.get("save").map(|v| v == "1" || v == "true").unwrap_or(true);
            {
                let mut guard = shared.write().map_err(|_| anyhow!("lock poisoned"))?;
                guard.config.theme.background = new_layout.background.clone();
                guard.layout = new_layout;
                guard.revision = guard.revision.wrapping_add(1);
                if should_save {
                    let lp = guard.layout_path.clone();
                    let cp = guard.config_path.clone();
                    let _ = guard.layout.save(&lp);
                    let _ = guard.config.save(&cp);
                }
            }
            send_json(&mut stream, 200, &serde_json::json!({"ok": true, "saved": should_save}))
        }
        ("POST", "/api/preset") => {
            let req: PresetReq = serde_json::from_slice(&body)?;
            let layout = {
                let mut guard = shared.write().map_err(|_| anyhow!("lock poisoned"))?;
                let w = guard.layout.width.max(480);
                let h = guard.layout.height.max(480);
                let bg = if req.keep_background.unwrap_or(false) {
                    guard.layout.background.clone()
                } else {
                    String::new()
                };
                let mut next = match req.name.as_str() {
                    "wallpaper_hud" => CanvasLayout::preset_wallpaper_hud(w, h, bg),
                    "dual_rings" => CanvasLayout::preset_dual_rings(w, h, bg),
                    _ => {
                        let mut d = CanvasLayout::preset_dashboard(w, h);
                        if !bg.is_empty() {
                            d.background = bg;
                            d.show_glow = false;
                        }
                        d
                    }
                };
                if next.width == 0 {
                    next.width = 480;
                    next.height = 480;
                }
                guard.config.theme.background = next.background.clone();
                guard.layout = next.clone();
                guard.revision = guard.revision.wrapping_add(1);
                let lp = guard.layout_path.clone();
                let cp = guard.config_path.clone();
                let _ = guard.layout.save(&lp);
                let _ = guard.config.save(&cp);
                next
            };
            send_json(&mut stream, 200, &serde_json::json!({"ok": true, "layout": layout}))
        }
        ("POST", "/api/vendor-themes/import") => {
            let req: ImportVendorReq = serde_json::from_slice(&body)?;
            let tp = Path::new(&req.full_path);
            let theme = LovingCoolTheme::load(tp)?;
            let (target_w, target_h) = {
                let g = shared.read().map_err(|_| anyhow!("lock poisoned"))?;
                (g.layout.width.max(480), g.layout.height.max(480))
            };

            // 解析背景媒体（将原厂 mp4 转为 24-bit 真彩色 JPEG 帧序列，彻底杜绝 GIF 棋盘格噪点）
            let mut bg_resolved = String::new();
            let mut is_animated = false;
            if let Some(vdir) = vendor_data_dir() {
                if let Some(first_media) = theme.bg_media.first() {
                    let norm = first_media.replace('/', "\\");
                    let candidate = vdir.join(&norm);
                    if candidate.exists() {
                        let ext = candidate
                            .extension()
                            .and_then(|e| e.to_str())
                            .unwrap_or("")
                            .to_lowercase();
                        if matches!(ext.as_str(), "mp4" | "webm" | "mov" | "avi") {
                            if req.convert_video.unwrap_or(true) {
                                if let Ok(seq_dir) =
                                    convert_video_to_frames(&candidate, target_w, target_h)
                                {
                                    bg_resolved = seq_dir.to_string_lossy().to_string();
                                    is_animated = true;
                                }
                            }
                        } else {
                            is_animated = ext == "gif";
                            bg_resolved = candidate.to_string_lossy().to_string();
                        }
                    }
                }
                if bg_resolved.is_empty() && !theme.preview.is_empty() {
                    let p_cand = vdir.join(theme.preview.replace('/', "\\"));
                    if p_cand.exists() {
                        bg_resolved = p_cand.to_string_lossy().to_string();
                    }
                }
            }

            let new_layout = theme.to_canvas_layout(target_w, target_h, bg_resolved);
            {
                let mut guard = shared.write().map_err(|_| anyhow!("lock poisoned"))?;
                guard.config.theme.background = new_layout.background.clone();
                if is_animated {
                    guard.config.runtime.frame_interval_ms = 100;
                }
                guard.layout = new_layout.clone();
                guard.revision = guard.revision.wrapping_add(1);
                let lp = guard.layout_path.clone();
                let cp = guard.config_path.clone();
                let _ = guard.layout.save(&lp);
                let _ = guard.config.save(&cp);
            }
            send_json(&mut stream, 200, &serde_json::json!({"ok": true, "layout": new_layout, "is_animated": is_animated}))
        }
        ("POST", "/api/upload") => {
            let orig_name = query
                .get("name")
                .cloned()
                .unwrap_or_else(|| "wallpaper.png".to_string());
            let ext = Path::new(&orig_name)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("png")
                .to_lowercase();
            if !matches!(
                ext.as_str(),
                "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "mp4" | "webm" | "mov"
            ) {
                return send_json(
                    &mut stream,
                    400,
                    &serde_json::json!({"error": "不支持的文件格式"}),
                );
            }

            let media_dir = AppConfig::app_dir().join("media");
            fs::create_dir_all(&media_dir)?;
            let ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis();
            let raw_path = media_dir.join(format!("bg_{}.{}", ts, ext));
            fs::write(&raw_path, &body)?;

            let (w, h) = {
                let g = shared.read().map_err(|_| anyhow!("lock poisoned"))?;
                (g.layout.width.max(480), g.layout.height.max(480))
            };

            let final_path = if matches!(ext.as_str(), "mp4" | "webm" | "mov") {
                match convert_video_to_frames(&raw_path, w, h) {
                    Ok(seq_dir) => {
                        let _ = fs::remove_file(&raw_path);
                        seq_dir
                    }
                    Err(e) => {
                        let _ = fs::remove_file(&raw_path);
                        return send_json(
                            &mut stream,
                            500,
                            &serde_json::json!({"error": format!("视频转帧序列失败: {}", e)}),
                        );
                    }
                }
            } else {
                raw_path
            };

            let final_str = final_path.to_string_lossy().to_string();
            let is_anim = final_path.is_dir() || final_str.to_lowercase().ends_with(".gif");
            {
                let mut guard = shared.write().map_err(|_| anyhow!("lock poisoned"))?;
                guard.layout.background = final_str.clone();
                guard.layout.show_glow = false;
                guard.config.theme.background = final_str.clone();
                if is_anim && guard.config.runtime.frame_interval_ms > 150 {
                    guard.config.runtime.frame_interval_ms = 100;
                }
                guard.revision = guard.revision.wrapping_add(1);
                let lp = guard.layout_path.clone();
                let cp = guard.config_path.clone();
                let _ = guard.layout.save(&lp);
                let _ = guard.config.save(&cp);
            }

            send_json(
                &mut stream,
                200,
                &serde_json::json!({"ok": true, "path": final_str, "is_gif": is_anim}),
            )
        }
        ("POST", "/api/device") => {
            let req: DeviceUpdateReq = serde_json::from_slice(&body)?;
            if let Some(auto_en) = req.autostart {
                let _ = set_autostart_enabled(auto_en);
            }
            if let Some(p) = req.paused {
                tray.paused.store(p, Ordering::Relaxed);
            }
            if let Some(b) = req.brightness {
                if let Ok(mut g) = tray.pending_cmd.lock() {
                    *g = Some(TrayCommand::SetBrightness(b.min(100)));
                }
            }
            if req.restart == Some(true) {
                if let Ok(mut g) = tray.pending_cmd.lock() {
                    *g = Some(TrayCommand::RestartScreen);
                }
            }

            {
                let mut guard = shared.write().map_err(|_| anyhow!("lock poisoned"))?;
                if let Some(b) = req.brightness {
                    guard.config.device.brightness = b.min(100);
                }
                if let Some(r) = req.rotate {
                    guard.config.device.rotate = r % 360;
                }
                if let Some(fi) = req.frame_interval_ms {
                    guard.config.runtime.frame_interval_ms = fi.clamp(40, 5000);
                }
                if let Some(si) = req.sensor_interval_ms {
                    guard.config.runtime.sensor_interval_ms = si.clamp(200, 10000);
                }
                if let Some(mk) = req.max_jpeg_kb {
                    guard.config.device.max_jpeg_kb = mk.clamp(15.0, 90.0);
                }
                guard.revision = guard.revision.wrapping_add(1);
                let cp = guard.config_path.clone();
                let _ = guard.config.save(&cp);
            }

            send_json(
                &mut stream,
                200,
                &serde_json::json!({
                    "ok": true,
                    "autostart": is_autostart_enabled(),
                    "paused": tray.paused.load(Ordering::Relaxed)
                }),
            )
        }
        _ => send_json(&mut stream, 404, &serde_json::json!({"error": "not found"})),
    }
}

fn serve_local_image(stream: &mut TcpStream, raw_path: &str) -> Result<()> {
    let p = Path::new(raw_path);
    // 如果是 24-bit 视频帧序列目录，返回首帧高清 JPEG 作为 Studio 画布背景底图
    if p.is_dir() {
        let first_frame = p.join("f_0001.jpg");
        if let Ok(bytes) = fs::read(&first_frame) {
            return send_bytes(stream, 200, "image/jpeg", &bytes);
        }
        return send_bytes(stream, 404, "text/plain", b"empty frame sequence");
    }
    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    let mime = match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        _ => return send_bytes(stream, 403, "text/plain", b"forbidden file type"),
    };
    match fs::read(p) {
        Ok(bytes) => send_bytes(stream, 200, mime, &bytes),
        Err(_) => send_bytes(stream, 404, "text/plain", b"file not found"),
    }
}

/// 查找系统或原厂目录中的 `ffmpeg.exe`，将视频离线抽取为 24-bit 真彩色 480x480 高清 JPEG 帧序列
fn convert_video_to_frames(video_path: &Path, width: u32, height: u32) -> Result<PathBuf> {
    let ffmpeg_candidates = [
        r"C:\Program Files\LOVINGCOOL MONITOR\resources\app.asar.unpacked\node_modules\@ffmpeg-installer\win32-x64\ffmpeg.exe",
        "ffmpeg",
    ];
    let ffmpeg = ffmpeg_candidates
        .iter()
        .find(|c| **c == "ffmpeg" || Path::new(c).exists())
        .copied()
        .ok_or_else(|| anyhow!("未找到 ffmpeg.exe"))?;

    let stem = video_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("video");
    let seq_dir = AppConfig::app_dir()
        .join("media")
        .join(format!("vseq_{}_{}x{}", stem, width, height));
    if seq_dir.join("f_0001.jpg").exists() {
        return Ok(seq_dir);
    }
    fs::create_dir_all(&seq_dir)?;

    let vf = format!(
        "fps=10,scale={}:{}:force_original_aspect_ratio=increase,crop={}:{}",
        width, height, width, height
    );
    let out_pattern = seq_dir.join("f_%04d.jpg");

    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-y", "-t", "6", "-i"])
        .arg(video_path)
        .args(["-vf", &vf, "-q:v", "2"])
        .arg(&out_pattern);

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }

    let status = cmd.status()?;
    if !status.success() || !seq_dir.join("f_0001.jpg").exists() {
        warn!("ffmpeg 抽取真彩视频帧失败: {}", video_path.display());
        let _ = fs::remove_dir_all(&seq_dir);
        return Err(anyhow!("ffmpeg 退出码异常"));
    }
    info!("已将动态视频转为 24-bit 真彩帧序列: {}", seq_dir.display());
    Ok(seq_dir)
}

fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn parse_query(q: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in q.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        map.insert(url_decode(k), url_decode(v));
    }
    map
}

fn url_decode(s: &str) -> String {
    let mut bytes = Vec::with_capacity(s.len());
    let raw = s.as_bytes();
    let mut i = 0;
    while i < raw.len() {
        match raw[i] {
            b'+' => {
                bytes.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < raw.len() => {
                let hi = (raw[i + 1] as char).to_digit(16);
                let lo = (raw[i + 2] as char).to_digit(16);
                if let (Some(h), Some(l)) = (hi, lo) {
                    bytes.push(((h << 4) | l) as u8);
                    i += 3;
                } else {
                    bytes.push(raw[i]);
                    i += 1;
                }
            }
            b => {
                bytes.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&bytes).to_string()
}

fn send_json<T: Serialize>(stream: &mut TcpStream, status: u16, val: &T) -> Result<()> {
    let body = serde_json::to_vec(val)?;
    send_bytes(stream, status, "application/json; charset=utf-8", &body)
}

fn send_bytes(stream: &mut TcpStream, status: u16, content_type: &str, body: &[u8]) -> Result<()> {
    let reason = match status {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        413 => "Payload Too Large",
        _ => "Internal Server Error",
    };
    let header = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        status,
        reason,
        content_type,
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    if !body.is_empty() {
        stream.write_all(body)?;
    }
    stream.flush()?;
    Ok(())
}
