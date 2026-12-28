//! 轻量级原生 2D 画布渲染与自适应 JPEG 压缩引擎。
//!
//! 统一按 `CanvasLayout` 图层列表顺序渲染，确保 Web 工作台所见与水冷屏幕 100% 像素级一致。

use crate::layout::CanvasLayout;
use crate::sensors::SensorSnapshot;
use ab_glyph::{Font, FontArc, PxScale, ScaleFont};
use anyhow::{anyhow, Context, Result};
use image::codecs::gif::GifDecoder;
use image::{AnimationDecoder, DynamicImage, ImageDecoder, RgbImage, Rgba, RgbaImage};
use jpeg_encoder::{ColorType, Encoder as JpegEnc, SamplingFactor};
use log::{info, warn};
use std::fs::{self, File};
use std::io::BufReader;
use std::path::Path;
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Stroke, Transform};

pub struct FrameRenderer {
    width: u32,
    height: u32,
    font: FontArc,
    loaded_bg_path: String,
    static_bg: Option<RgbaImage>,
    /// 24-bit 真彩色压缩 JPEG 帧序列缓存（画质无损且比未压缩 RGBA 省 30 倍内存）
    jpeg_seq_frames: Vec<Vec<u8>>,
    gif_frames: Vec<(RgbaImage, u32)>,
    anim_index: usize,
}

impl FrameRenderer {
    pub fn new(width: u32, height: u32, font_path: &str, initial_bg: &str) -> Result<Self> {
        let font = load_font(font_path)?;
        let mut r = Self {
            width,
            height,
            font,
            loaded_bg_path: String::new(),
            static_bg: None,
            jpeg_seq_frames: Vec::new(),
            gif_frames: Vec::new(),
            anim_index: 0,
        };
        r.sync_background(initial_bg);
        Ok(r)
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// 当背景路径变化时才按需加载背景（支持 24-bit 真彩色帧目录 / 静态图 / GIF）
    pub fn sync_background(&mut self, bg_path_str: &str) {
        let trimmed = bg_path_str.trim();
        if trimmed == self.loaded_bg_path {
            return;
        }
        self.loaded_bg_path = trimmed.to_string();
        self.static_bg = None;
        self.jpeg_seq_frames.clear();
        self.gif_frames.clear();
        self.anim_index = 0;

        if trimmed.is_empty() {
            return;
        }

        let bg_path = Path::new(trimmed);
        if !bg_path.exists() {
            warn!("背景文件不存在: {}", bg_path.display());
            return;
        }

        // 1. 优先支持 24-bit 真彩色 JPEG 帧序列目录（用于 MP4/视频主题，彻底消除 GIF 256 色棋盘格噪点）
        if bg_path.is_dir() {
            match load_jpeg_sequence_dir(bg_path) {
                Ok(seq) if !seq.is_empty() => {
                    info!(
                        "已热加载 24-bit 真彩视频帧序列: {} ({} 帧)",
                        bg_path.display(),
                        seq.len()
                    );
                    self.jpeg_seq_frames = seq;
                }
                Ok(_) => warn!("视频帧序列目录为空: {}", bg_path.display()),
                Err(e) => warn!("读取视频帧序列失败: {}", e),
            }
            return;
        }

        let ext = bg_path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_lowercase();
        if ext == "gif" {
            match load_gif_frames(bg_path, self.width, self.height) {
                Ok(frames) if !frames.is_empty() => {
                    info!(
                        "已热加载 GIF 背景: {} ({} 帧)",
                        bg_path.display(),
                        frames.len()
                    );
                    self.gif_frames = frames;
                }
                Ok(_) => warn!("GIF 文件为空: {}", bg_path.display()),
                Err(e) => warn!("加载 GIF 背景失败: {}", e),
            }
        } else {
            match image::open(bg_path) {
                Ok(img) => {
                    let resized = img
                        .resize_to_fill(
                            self.width,
                            self.height,
                            image::imageops::FilterType::Lanczos3,
                        )
                        .to_rgba8();
                    info!("已热加载静态背景: {}", bg_path.display());
                    self.static_bg = Some(resized);
                }
                Err(e) => warn!("加载背景图片失败: {}", e),
            }
        }
    }

    /// 渲染当前画布布局为 `RgbaImage`（未旋转，供 UI 预览与设备旋转前使用）
    pub fn render_layout_rgba(
        &mut self,
        layout: &CanvasLayout,
        snap: &SensorSnapshot,
        advance_anim: bool,
    ) -> RgbaImage {
        self.sync_background(&layout.background);

        let mut pixmap = Pixmap::new(self.width, self.height).expect("分配画布失败");

        // 1. 绘制背景层
        if !self.jpeg_seq_frames.is_empty() {
            let idx = self.anim_index % self.jpeg_seq_frames.len();
            if advance_anim {
                self.anim_index = (self.anim_index + 1) % self.jpeg_seq_frames.len();
            }
            if let Ok(decoded) = image::load_from_memory(&self.jpeg_seq_frames[idx]) {
                let rgba = if decoded.width() == self.width && decoded.height() == self.height {
                    decoded.to_rgba8()
                } else {
                    decoded
                        .resize_to_fill(
                            self.width,
                            self.height,
                            image::imageops::FilterType::Triangle,
                        )
                        .to_rgba8()
                };
                copy_rgba_to_pixmap(&rgba, &mut pixmap);
            }
        } else if !self.gif_frames.is_empty() {
            let idx = self.anim_index % self.gif_frames.len();
            let (bg, _) = &self.gif_frames[idx];
            if advance_anim {
                self.anim_index = (self.anim_index + 1) % self.gif_frames.len();
            }
            copy_rgba_to_pixmap(bg, &mut pixmap);
        } else if let Some(bg) = &self.static_bg {
            copy_rgba_to_pixmap(bg, &mut pixmap);
        } else {
            let [br, bg, bb] = layout.bg_color;
            pixmap.fill(Color::from_rgba8(br, bg, bb, 255));
            if layout.show_glow {
                draw_subtle_glow(
                    &mut pixmap,
                    self.width as f32,
                    self.height as f32,
                    layout.accent_color,
                );
            }
        }

        // 2. 按图层顺序依次渲染（保证卡片、进度条、文字可任意叠放）
        for w in &layout.widgets {
            if !w.visible {
                continue;
            }
            match w.kind.as_str() {
                "card" => {
                    draw_rounded_rect(
                        &mut pixmap,
                        w.x,
                        w.y,
                        w.w.max(1.0),
                        w.h.max(1.0),
                        w.radius,
                        w.color,
                    );
                }
                "bar" => {
                    draw_rounded_rect(
                        &mut pixmap,
                        w.x,
                        w.y,
                        w.w.max(2.0),
                        w.h.max(2.0),
                        w.radius,
                        w.bg_color,
                    );
                    let (_, val) = snap.evaluate_source(&w.source, w.decimals);
                    let max_v = if w.max_value > 0.01 { w.max_value } else { 100.0 };
                    let pct = (val / max_v).clamp(0.0, 1.0);
                    if w.h > w.w {
                        // 竖向进度条：从底部向上填充
                        let fill_h = w.h * pct;
                        if fill_h > 1.5 {
                            draw_rounded_rect(
                                &mut pixmap,
                                w.x,
                                w.y + (w.h - fill_h),
                                w.w.max(2.0),
                                fill_h,
                                w.radius,
                                w.color,
                            );
                        }
                    } else {
                        let fill_w = w.w * pct;
                        if fill_w > 1.5 {
                            draw_rounded_rect(
                                &mut pixmap,
                                w.x,
                                w.y,
                                fill_w,
                                w.h.max(2.0),
                                w.radius,
                                w.color,
                            );
                        }
                    }
                }
                "ring" => {
                    let r = w.radius.max(6.0);
                    let sw = w.stroke.max(1.5);
                    if w.bg_color[3] > 0 {
                        draw_arc_ring(&mut pixmap, w.x, w.y, r, sw, 1.0, w.bg_color);
                    }
                    let (_, val) = snap.evaluate_source(&w.source, w.decimals);
                    let max_v = if w.max_value > 0.01 { w.max_value } else { 100.0 };
                    let pct = (val / max_v).clamp(0.0, 1.0);
                    draw_arc_ring(&mut pixmap, w.x, w.y, r, sw, pct, w.color);
                }
                "text" => {
                    draw_text_on_pixmap(
                        &mut pixmap,
                        &self.font,
                        w.x,
                        w.y,
                        w.font_size.clamp(8.0, 160.0),
                        &w.align,
                        w.color,
                        &w.text,
                    );
                }
                "metric" => {
                    let (val_str, _) = snap.evaluate_source(&w.source, w.decimals);
                    let full = format!("{}{}{}", w.prefix, val_str, w.suffix);
                    draw_text_on_pixmap(
                        &mut pixmap,
                        &self.font,
                        w.x,
                        w.y,
                        w.font_size.clamp(8.0, 160.0),
                        &w.align,
                        w.color,
                        &full,
                    );
                }
                _ => {}
            }
        }

        pixmap_to_rgba(&pixmap)
    }

    /// 渲染画布并输出为正方向预览 JPEG + 设备旋转后的推送 JPEG（统一 YUV 4:2:0 Baseline）
    pub fn render_pair_jpegs(
        &mut self,
        layout: &CanvasLayout,
        snap: &SensorSnapshot,
        rotate: u16,
        max_kb: f32,
        initial_quality: u8,
    ) -> Result<(Vec<u8>, Vec<u8>)> {
        let rgba = self.render_layout_rgba(layout, snap, true);
        let upright_dyn = DynamicImage::ImageRgba8(rgba);
        let upright_rgb = upright_dyn.to_rgb8();
        let preview_jpeg = encode_jpeg_capped(&upright_rgb, max_kb.max(50.0), initial_quality)?;

        let device_jpeg = if rotate % 360 == 0 {
            preview_jpeg.clone()
        } else {
            let rotated = apply_rotation(upright_dyn, rotate).to_rgb8();
            encode_jpeg_capped(&rotated, max_kb, initial_quality)?
        };
        Ok((preview_jpeg, device_jpeg))
    }
}

fn load_font(custom_path: &str) -> Result<FontArc> {
    let mut candidates = Vec::new();
    if !custom_path.trim().is_empty() {
        candidates.push(custom_path.trim().to_string());
    }
    // 优先使用带完整中日文与符号字形的雅黑或 Segoe UI
    candidates.extend([
        r"C:\Windows\Fonts\msyh.ttc".to_string(),
        r"C:\Windows\Fonts\segoeui.ttf".to_string(),
        r"C:\Windows\Fonts\segoeuib.ttf".to_string(),
        r"C:\Windows\Fonts\arial.ttf".to_string(),
    ]);

    for p in candidates {
        if Path::new(&p).exists() {
            if let Ok(bytes) = fs::read(&p) {
                if let Ok(font) = FontArc::try_from_vec(bytes) {
                    return Ok(font);
                }
            }
        }
    }
    Err(anyhow!(
        "未找到可用的系统字体（请在 config.toml 中指定 theme.font_path）"
    ))
}

fn load_jpeg_sequence_dir(dir: &Path) -> Result<Vec<Vec<u8>>> {
    let mut paths: Vec<_> = fs::read_dir(dir)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .map(|s| s.eq_ignore_ascii_case("jpg") || s.eq_ignore_ascii_case("jpeg"))
                .unwrap_or(false)
        })
        .collect();
    paths.sort();
    let mut frames = Vec::with_capacity(paths.len().min(180));
    for p in paths.into_iter().take(180) {
        if let Ok(bytes) = fs::read(&p) {
            if !bytes.is_empty() {
                frames.push(bytes);
            }
        }
    }
    Ok(frames)
}

fn load_gif_frames(path: &Path, width: u32, height: u32) -> Result<Vec<(RgbaImage, u32)>> {
    let file = File::open(path).with_context(|| format!("打开 GIF 失败: {}", path.display()))?;
    let decoder = GifDecoder::new(BufReader::new(file))?;
    let (_w, _h) = decoder.dimensions();
    let frames = decoder.into_frames();
    let mut out = Vec::new();
    for frame_res in frames {
        let frame = frame_res?;
        let delay = frame.delay().numer_denom_ms();
        let ms = if delay.1 > 0 { delay.0 / delay.1 } else { 100 }.max(20);
        let dyn_img = DynamicImage::ImageRgba8(frame.into_buffer());
        let resized = dyn_img
            .resize_to_fill(width, height, image::imageops::FilterType::Triangle)
            .to_rgba8();
        out.push((resized, ms));
        if out.len() >= 180 {
            break;
        }
    }
    Ok(out)
}

pub fn apply_rotation(img: DynamicImage, rotate: u16) -> DynamicImage {
    match rotate % 360 {
        90 => img.rotate90(),
        180 => img.rotate180(),
        270 => img.rotate270(),
        _ => img,
    }
}

/// 输出硬件解码器兼容的 **Baseline DCT YUV 4:2:0** JPEG，并自适应压至 `max_kb` 以内。
///
/// 注：`image` crate 默认输出 YUV 4:4:4（1x1, 1x1, 1x1），在 TXW818 硬件 JPEG
/// 解码器上会产生满屏规整棋盘格/斜纹噪点；此处强制使用 `SamplingFactor::F_2_2` (4:2:0)。
pub fn encode_jpeg_capped(rgb: &RgbImage, max_kb: f32, initial_quality: u8) -> Result<Vec<u8>> {
    let limit_bytes = (max_kb.max(5.0) * 1024.0) as usize;
    let mut quality = initial_quality.clamp(10, 100);
    let w = rgb.width() as u16;
    let h = rgb.height() as u16;
    let raw = rgb.as_raw();
    loop {
        let mut buf = Vec::with_capacity(limit_bytes.min(64 * 1024));
        let mut encoder = JpegEnc::new(&mut buf, quality);
        encoder.set_sampling_factor(SamplingFactor::F_2_2);
        encoder.encode(raw, w, h, ColorType::Rgb)?;
        if buf.len() <= limit_bytes || quality <= 12 {
            return Ok(normalize_jfif_for_txw818(buf));
        }
        quality = quality.saturating_sub(4).max(12);
    }
}

/// 将 `jpeg-encoder` 输出的 JPEG 头部严格规范化为与原厂抓包逐字节一致的 JFIF 布局：
/// - 段顺序：`SOI` → `APP0` → `DQT#0` → `DQT#1` → **`SOF0` (@158)** → `DHT×4` → `SOS`
/// - 分量 ID：由 `jpeg-encoder` 默认的 `0, 1, 2` 修正为标准 JFIF **`1, 2, 3`**
fn normalize_jfif_for_txw818(jpeg: Vec<u8>) -> Vec<u8> {
    if jpeg.len() < 4 || jpeg[0] != 0xFF || jpeg[1] != 0xD8 {
        return jpeg;
    }

    let mut i = 2usize;
    let mut app0: Vec<u8> = Vec::new();
    let mut dqts: Vec<Vec<u8>> = Vec::new();
    let mut sof0: Vec<u8> = Vec::new();
    let mut dhts: Vec<Vec<u8>> = Vec::new();
    let mut others: Vec<Vec<u8>> = Vec::new();
    let mut rest_start: Option<usize> = None;

    while i + 4 <= jpeg.len() {
        if jpeg[i] != 0xFF {
            return jpeg;
        }
        let marker = jpeg[i + 1];
        if marker == 0xDA {
            rest_start = Some(i);
            break;
        }
        if marker == 0xD9 {
            return jpeg;
        }
        let seg_len = u16::from_be_bytes([jpeg[i + 2], jpeg[i + 3]]) as usize;
        let seg_end = i + 2 + seg_len;
        if seg_end > jpeg.len() {
            return jpeg;
        }
        let mut seg = jpeg[i..seg_end].to_vec();
        match marker {
            0xE0 => {
                // 对齐原厂 JFIF 版本字节 1.1 (01 01)，与抓包 100% 逐字节一致
                if seg.len() >= 11 && seg[9] == 1 && seg[10] != 1 {
                    seg[10] = 1;
                }
                app0 = seg;
            }
            0xDB => dqts.push(seg),
            0xC0 => {
                // 修正 SOF0 分量 ID: 0,1,2 -> 1,2,3
                if seg.len() >= 19 && seg[9] == 3 {
                    for c in 0..3 {
                        let id_off = 10 + c * 3;
                        if seg[id_off] == c as u8 {
                            seg[id_off] = (c + 1) as u8;
                        }
                    }
                }
                sof0 = seg;
            }
            0xC4 => dhts.push(seg),
            _ => others.push(seg),
        }
        i = seg_end;
    }

    let Some(sos_pos) = rest_start else {
        return jpeg;
    };
    if sof0.is_empty() || dqts.is_empty() {
        return jpeg;
    }

    let mut out = Vec::with_capacity(jpeg.len());
    out.extend_from_slice(&[0xFF, 0xD8]);
    out.extend_from_slice(&app0);
    for d in &dqts {
        out.extend_from_slice(d);
    }
    out.extend_from_slice(&sof0);
    for h in &dhts {
        out.extend_from_slice(h);
    }
    for o in &others {
        out.extend_from_slice(o);
    }

    // 修正 SOS 中的分量 ID: 0,1,2 -> 1,2,3
    let mut sos_and_data = jpeg[sos_pos..].to_vec();
    if sos_and_data.len() >= 14 && sos_and_data[4] == 3 {
        for c in 0..3 {
            let id_off = 5 + c * 2;
            if sos_and_data[id_off] == c as u8 {
                sos_and_data[id_off] = (c + 1) as u8;
            }
        }
    }
    out.extend_from_slice(&sos_and_data);
    out
}

fn draw_subtle_glow(pixmap: &mut Pixmap, w: f32, h: f32, accent: [u8; 3]) {
    let mut paint = Paint::default();
    paint.set_color_rgba8(accent[0], accent[1], accent[2], 18);
    paint.anti_alias = true;
    let mut pb = PathBuilder::new();
    pb.push_circle(w * 0.22, h * 0.25, w * 0.38);
    if let Some(path) = pb.finish() {
        pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
    }
    paint.set_color_rgba8(119, 92, 230, 16);
    let mut pb2 = PathBuilder::new();
    pb2.push_circle(w * 0.82, h * 0.78, w * 0.35);
    if let Some(path) = pb2.finish() {
        pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
    }
}

fn draw_rounded_rect(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    rgba: [u8; 4],
) {
    if rgba[3] == 0 {
        return;
    }
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.quad_to(x + w, y, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.quad_to(x + w, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.quad_to(x, y + h, x, y + h - r);
    pb.line_to(x, y + r);
    pb.quad_to(x, y, x + r, y);
    pb.close();

    if let Some(path) = pb.finish() {
        let mut paint = Paint::default();
        paint.set_color_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]);
        paint.anti_alias = true;
        pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
    }
}

fn draw_arc_ring(
    pixmap: &mut Pixmap,
    cx: f32,
    cy: f32,
    radius: f32,
    stroke_w: f32,
    progress: f32,
    rgba: [u8; 4],
) {
    let pct = progress.clamp(0.0, 1.0);
    if pct <= 0.008 || rgba[3] == 0 {
        return;
    }
    let steps = (56.0 * pct).ceil().max(2.0) as usize;
    let start_angle = -std::f32::consts::FRAC_PI_2;
    let sweep = std::f32::consts::TAU * pct;

    let mut pb = PathBuilder::new();
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let a = start_angle + sweep * t;
        let px = cx + a.cos() * radius;
        let py = cy + a.sin() * radius;
        if i == 0 {
            pb.move_to(px, py);
        } else {
            pb.line_to(px, py);
        }
    }
    if let Some(path) = pb.finish() {
        let mut paint = Paint::default();
        paint.set_color_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]);
        paint.anti_alias = true;
        let mut stroke = Stroke::default();
        stroke.width = stroke_w;
        stroke.line_cap = tiny_skia::LineCap::Round;
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

fn measure_text_width(font: &FontArc, size: f32, text: &str) -> f32 {
    let scaled = font.as_scaled(PxScale::from(size));
    let mut w = 0.0f32;
    let mut prev = None;
    for ch in text.chars() {
        let gid = scaled.glyph_id(ch);
        if let Some(p) = prev {
            w += scaled.kern(p, gid);
        }
        w += scaled.h_advance(gid);
        prev = Some(gid);
    }
    w
}

/// 直接将抗锯齿文字混合到预乘 RGBA Pixmap 上（支持左/中/右对齐，无需来回整帧拷贝）
fn draw_text_on_pixmap(
    pixmap: &mut Pixmap,
    font: &FontArc,
    x: f32,
    y: f32,
    size: f32,
    align: &str,
    rgba: [u8; 4],
    text: &str,
) {
    if text.is_empty() || rgba[3] == 0 {
        return;
    }
    let total_w = measure_text_width(font, size, text);
    let start_x = match align {
        "center" => x - total_w * 0.5,
        "right" => x - total_w,
        _ => x,
    };

    let scale = PxScale::from(size);
    let scaled = font.as_scaled(scale);
    let ascent = scaled.ascent();
    let mut caret_x = start_x;
    let baseline_y = y + ascent;
    let cw = pixmap.width() as i32;
    let ch = pixmap.height() as i32;
    let data = pixmap.data_mut();
    let base_alpha = rgba[3] as f32 / 255.0;

    let mut prev = None;
    for ch_val in text.chars() {
        let gid = scaled.glyph_id(ch_val);
        if let Some(p) = prev {
            caret_x += scaled.kern(p, gid);
        }
        let glyph = scaled.scaled_glyph(ch_val);
        let h_advance = scaled.h_advance(gid);
        if let Some(outlined) = font.outline_glyph(glyph) {
            let bounds = outlined.px_bounds();
            outlined.draw(|gx, gy, cov| {
                let px = (caret_x + bounds.min.x + gx as f32).round() as i32;
                let py = (baseline_y + bounds.min.y + gy as f32).round() as i32;
                if px >= 0 && py >= 0 && px < cw && py < ch {
                    let idx = ((py * cw + px) as usize) * 4;
                    let src_a = (base_alpha * cov).clamp(0.0, 1.0);
                    let inv = 1.0 - src_a;
                    // Source-over 预乘混合
                    let sr = rgba[0] as f32 * src_a;
                    let sg = rgba[1] as f32 * src_a;
                    let sb = rgba[2] as f32 * src_a;
                    data[idx] = (sr + data[idx] as f32 * inv).min(255.0) as u8;
                    data[idx + 1] = (sg + data[idx + 1] as f32 * inv).min(255.0) as u8;
                    data[idx + 2] = (sb + data[idx + 2] as f32 * inv).min(255.0) as u8;
                    data[idx + 3] =
                        ((src_a * 255.0) + data[idx + 3] as f32 * inv).min(255.0) as u8;
                }
            });
        }
        caret_x += h_advance;
        prev = Some(gid);
    }
}

fn copy_rgba_to_pixmap(src: &RgbaImage, dst: &mut Pixmap) {
    let data = dst.data_mut();
    for (i, p) in src.pixels().enumerate() {
        let Rgba([r, g, b, a]) = *p;
        let af = a as f32 / 255.0;
        let idx = i * 4;
        if idx + 3 < data.len() {
            data[idx] = (r as f32 * af) as u8;
            data[idx + 1] = (g as f32 * af) as u8;
            data[idx + 2] = (b as f32 * af) as u8;
            data[idx + 3] = a;
        }
    }
}

fn pixmap_to_rgba(pixmap: &Pixmap) -> RgbaImage {
    let mut img = RgbaImage::new(pixmap.width(), pixmap.height());
    let data = pixmap.data();
    for (i, p) in img.pixels_mut().enumerate() {
        let idx = i * 4;
        let a = data[idx + 3];
        if a == 0 {
            *p = Rgba([0, 0, 0, 0]);
        } else if a == 255 {
            *p = Rgba([data[idx], data[idx + 1], data[idx + 2], 255]);
        } else {
            let inv = 255.0 / a as f32;
            *p = Rgba([
                ((data[idx] as f32 * inv).min(255.0)) as u8,
                ((data[idx + 1] as f32 * inv).min(255.0)) as u8,
                ((data[idx + 2] as f32 * inv).min(255.0)) as u8,
                a,
            ]);
        }
    }
    img
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_jpeg_is_yuv420_baseline() {
        let img = RgbImage::from_fn(64, 64, |x, y| image::Rgb([(x * 3) as u8, (y * 3) as u8, 128]));
        let jpeg = encode_jpeg_capped(&img, 54.0, 90).expect("encode jpeg");
        assert!(jpeg.starts_with(&[0xFF, 0xD8]));
        assert!(jpeg.ends_with(&[0xFF, 0xD9]));
        assert_eq!(&jpeg[11..13], &[0x01, 0x01], "APP0 必须为 JFIF 1.1 (01 01)");

        // 解析 SOF0 段确认 Baseline DCT + YUV 4:2:0 + 与原厂完全一致的偏移 158 与分量 ID 1,2,3
        let mut i = 2;
        let mut found_sof0 = false;
        while i + 4 < jpeg.len() {
            if jpeg[i] != 0xFF {
                break;
            }
            let marker = jpeg[i + 1];
            if marker == 0xDA {
                assert_eq!(jpeg[i + 4], 3, "SOS 必须为 3 分量");
                assert_eq!(jpeg[i + 5], 1, "SOS comp 0 ID 必须为 1");
                assert_eq!(jpeg[i + 7], 2, "SOS comp 1 ID 必须为 2");
                assert_eq!(jpeg[i + 9], 3, "SOS comp 2 ID 必须为 3");
                break;
            }
            if marker == 0xD9 {
                break;
            }
            let len = u16::from_be_bytes([jpeg[i + 2], jpeg[i + 3]]) as usize;
            if marker == 0xC0 {
                assert_eq!(i, 158, "SOF0 必须紧跟 APP0+DQT#0+DQT#1 位于偏移 158");
                let nf = jpeg[i + 9];
                assert_eq!(nf, 3, "必须为 3 分量 YCbCr");
                assert_eq!(jpeg[i + 10], 1, "Y 分量 ID 必须为 1");
                assert_eq!(jpeg[i + 11], 0x22, "Y 分量必须为 2x2 采样 (YUV 4:2:0)");
                assert_eq!(jpeg[i + 13], 2, "Cb 分量 ID 必须为 2");
                assert_eq!(jpeg[i + 14], 0x11, "Cb 分量必须为 1x1 采样");
                assert_eq!(jpeg[i + 16], 3, "Cr 分量 ID 必须为 3");
                assert_eq!(jpeg[i + 17], 0x11, "Cr 分量必须为 1x1 采样");
                found_sof0 = true;
            }
            i += 2 + len;
        }
        assert!(found_sof0, "未找到 SOF0 Baseline DCT 标记");
    }
}
