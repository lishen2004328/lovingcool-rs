//! 雷利酷原厂主题库扫描与 JSON 解析模块。

use crate::layout::{CanvasLayout, Widget};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize)]
pub struct VendorThemeSummary {
    pub file_name: String,
    pub full_path: String,
    pub label: String,
    pub width: u32,
    pub height: u32,
    pub preview_path: Option<String>,
    pub bg_media_path: Option<String>,
    pub widget_count: usize,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LovingCoolTheme {
    #[serde(rename = "deviceWidth", default = "default_dim")]
    pub width: u32,
    #[serde(rename = "deviceHeight", default = "default_dim")]
    pub height: u32,
    #[serde(default)]
    pub label: String,
    #[serde(rename = "preView", default)]
    pub preview: String,
    #[serde(rename = "bgMedia", default)]
    pub bg_media: Vec<String>,
    #[serde(default)]
    pub children: Vec<ThemeNode>,
}

fn default_dim() -> u32 {
    480
}

#[derive(Debug, Clone, Deserialize)]
pub struct ThemeNode {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(rename = "type", default)]
    pub node_type: String,
    #[serde(rename = "parentId", default)]
    #[allow(dead_code)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub tx: f32,
    #[serde(default)]
    pub ty: f32,
    #[serde(default)]
    pub scale: Option<[f32; 2]>,
    #[serde(default)]
    pub index: i32,
    #[serde(default)]
    pub children: serde_json::Value,
}

/// 获取本机原厂 `LOVINGCOOL_MONITOR_INTERNAL` 数据目录
pub fn vendor_data_dir() -> Option<PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    let p = PathBuf::from(appdata).join("LOVINGCOOL_MONITOR_INTERNAL");
    if p.exists() {
        Some(p)
    } else {
        None
    }
}

fn resolve_vendor_asset(base_dir: &Path, rel: &str) -> Option<PathBuf> {
    if rel.trim().is_empty() {
        return None;
    }
    let normalized = rel.trim().replace('/', "\\");
    let p = Path::new(&normalized);
    if p.is_absolute() && p.exists() {
        return Some(p.to_path_buf());
    }
    let candidate = base_dir.join(&normalized);
    if candidate.exists() {
        return Some(candidate);
    }
    let install_candidate =
        PathBuf::from(r"C:\Program Files\LOVINGCOOL MONITOR\resources\main").join(&normalized);
    if install_candidate.exists() {
        return Some(install_candidate);
    }
    None
}

/// 自动扫描本机所有已安装的原厂雷利酷主题
pub fn scan_vendor_themes() -> Vec<VendorThemeSummary> {
    let Some(base) = vendor_data_dir() else {
        return Vec::new();
    };
    let themes_dir = base.join("themes");
    let Ok(entries) = fs::read_dir(&themes_dir) else {
        return Vec::new();
    };

    let mut list = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(theme) = LovingCoolTheme::load(&path) else {
            continue;
        };
        let file_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        let label = if !theme.label.trim().is_empty() {
            theme.label.trim().to_string()
        } else {
            file_name.trim_end_matches(".json").to_string()
        };

        let preview_path = resolve_vendor_asset(&base, &theme.preview)
            .map(|p| p.to_string_lossy().to_string());
        let bg_media_path = theme
            .bg_media
            .first()
            .and_then(|m| resolve_vendor_asset(&base, m))
            .map(|p| p.to_string_lossy().to_string());

        let widget_count = theme
            .children
            .iter()
            .filter(|n| {
                matches!(
                    n.node_type.as_str(),
                    "text" | "data" | "progress" | "arc" | "block"
                )
            })
            .count();

        list.push(VendorThemeSummary {
            file_name,
            full_path: path.to_string_lossy().to_string(),
            label,
            width: theme.width,
            height: theme.height,
            preview_path,
            bg_media_path,
            widget_count,
        });
    }

    // 480x480 同分辨率主题优先排在前面
    list.sort_by(|a, b| {
        let a_sq = a.width == 480 && a.height == 480;
        let b_sq = b.width == 480 && b.height == 480;
        b_sq.cmp(&a_sq).then_with(|| a.label.cmp(&b.label))
    });
    list
}

impl LovingCoolTheme {
    pub fn load(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path)
            .with_context(|| format!("读取主题 JSON 失败: {}", path.display()))?;
        let theme: Self = serde_json::from_str(&text)
            .with_context(|| format!("解析主题 JSON 失败: {}", path.display()))?;
        Ok(theme)
    }

    /// 转换为 `CanvasLayout` 可编辑画布模型（自动缩放适配目标屏幕尺寸）
    pub fn to_canvas_layout(
        &self,
        target_w: u32,
        target_h: u32,
        resolved_background: String,
    ) -> CanvasLayout {
        let sx = if self.width > 0 {
            target_w as f32 / self.width as f32
        } else {
            1.0
        };
        let sy = if self.height > 0 {
            target_h as f32 / self.height as f32
        } else {
            1.0
        };

        let mut sorted_nodes: Vec<&ThemeNode> = self.children.iter().collect();
        sorted_nodes.sort_by_key(|n| n.index);

        let mut widgets = Vec::new();
        for (idx, node) in sorted_nodes.into_iter().enumerate() {
            if !node.children.is_object() {
                continue;
            }
            let c = &node.children;
            let scale_x = node.scale.map(|s| s[0]).unwrap_or(1.0).max(0.25);
            let scale_y = node.scale.map(|s| s[1]).unwrap_or(1.0).max(0.25) * sy;
            // 原厂雷利酷 JSON 中 node.tx / node.ty 已是相对画布的绝对偏移，不可重复叠加 parentId group 偏移
            let mut x = (c.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32 + node.tx) * sx;
            let y = (c.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32 + node.ty) * sy;

            let in_bounds = x >= -80.0
                && x <= (target_w as f32 + 80.0)
                && y >= -40.0
                && y <= (target_h as f32 + 40.0);

            let id = if node.id.is_empty() {
                format!("w_{}", idx)
            } else {
                node.id.clone()
            };

            match node.node_type.as_str() {
                "text" => {
                    let text = c
                        .get("text")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    if text.is_empty() {
                        continue;
                    }
                    let font_size = (c.get("fontSize").and_then(|v| v.as_f64()).unwrap_or(20.0)
                        as f32
                        * scale_y)
                        .clamp(10.0, 120.0);
                    let color = parse_rgba(
                        c.get("color")
                            .and_then(|v| v.as_str())
                            .unwrap_or("255,255,255,1"),
                    );
                    let raw_align = c
                        .get("align")
                        .and_then(|v| v.as_str())
                        .unwrap_or("left");
                    let align = if raw_align == "center" {
                        x += 56.0 * scale_x * sx;
                        "center".to_string()
                    } else {
                        raw_align.to_string()
                    };
                    widgets.push(Widget {
                        id,
                        name: format!("文本: {}", text),
                        kind: "text".into(),
                        visible: in_bounds,
                        x: x.round().clamp(4.0, target_w as f32 - 4.0),
                        y: y.round().clamp(0.0, target_h as f32 - 8.0),
                        w: 120.0,
                        h: font_size + 6.0,
                        radius: 0.0,
                        stroke: 0.0,
                        font_size: font_size.round(),
                        align,
                        color,
                        bg_color: [0, 0, 0, 0],
                        text,
                        source: String::new(),
                        prefix: String::new(),
                        suffix: String::new(),
                        decimals: 0,
                        max_value: 100.0,
                    });
                }
                "data" => {
                    let raw_src = c
                        .get("dataSource")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    if raw_src.is_empty() {
                        continue;
                    }
                    let (source, default_unit) = normalize_vendor_source(raw_src);
                    let hide_unit = c
                        .get("hideUnit")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    let suffix = if hide_unit {
                        String::new()
                    } else {
                        default_unit.to_string()
                    };
                    let font_size = (c.get("fontSize").and_then(|v| v.as_f64()).unwrap_or(22.0)
                        as f32
                        * scale_y)
                        .clamp(10.0, 120.0);
                    let color = parse_rgba(
                        c.get("color")
                            .and_then(|v| v.as_str())
                            .unwrap_or("255,255,255,1"),
                    );
                    let align = c
                        .get("align")
                        .and_then(|v| v.as_str())
                        .unwrap_or("left")
                        .to_string();
                    let decimals =
                        c.get("tofixCount").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                    widgets.push(Widget {
                        id,
                        name: format!("数据: {}", source),
                        kind: "metric".into(),
                        visible: in_bounds,
                        x: x.round().clamp(4.0, target_w as f32 - 4.0),
                        y: y.round().clamp(0.0, target_h as f32 - 8.0),
                        w: 100.0,
                        h: font_size + 6.0,
                        radius: 0.0,
                        stroke: 0.0,
                        font_size: font_size.round(),
                        align,
                        color,
                        bg_color: [0, 0, 0, 0],
                        text: String::new(),
                        source,
                        prefix: String::new(),
                        suffix,
                        decimals,
                        max_value: 100.0,
                    });
                }
                "block" => {
                    let raw_w =
                        (c.get("width").and_then(|v| v.as_f64()).unwrap_or(100.0) as f32 * scale_x * sx)
                            .max(4.0);
                    let raw_h =
                        (c.get("height").and_then(|v| v.as_f64()).unwrap_or(40.0) as f32 * scale_y)
                            .max(4.0);
                    let radius =
                        c.get("borderRadius").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                    let fill_color = c
                        .get("backgroundColor")
                        .and_then(|v| v.as_array())
                        .and_then(|a| a.first())
                        .and_then(|v| v.as_str())
                        .or_else(|| c.get("backgroundColor").and_then(|v| v.as_str()))
                        .map(parse_rgba)
                        .unwrap_or([10, 14, 26, 95]);
                    let bx = x.round().clamp(0.0, (target_w as f32 - 4.0).max(0.0));
                    let by = y.round().clamp(0.0, (target_h as f32 - 4.0).max(0.0));
                    let bw = raw_w.min(target_w as f32 - bx).max(4.0);
                    let bh = raw_h.min(target_h as f32 - by).max(4.0);
                    widgets.push(Widget {
                        id,
                        name: if node.label.is_empty() {
                            "底衬色块".into()
                        } else {
                            node.label.clone()
                        },
                        kind: "card".into(),
                        visible: in_bounds,
                        x: bx,
                        y: by,
                        w: bw.round(),
                        h: bh.round(),
                        radius: radius.round(),
                        stroke: 0.0,
                        font_size: 16.0,
                        align: "left".into(),
                        color: fill_color,
                        bg_color: [0, 0, 0, 0],
                        text: String::new(),
                        source: String::new(),
                        prefix: String::new(),
                        suffix: String::new(),
                        decimals: 0,
                        max_value: 100.0,
                    });
                }
                "progress" => {
                    let raw_src = c
                        .get("dataSource")
                        .and_then(|v| v.as_str())
                        .unwrap_or("cpu_usage");
                    let (source, _) = normalize_vendor_source(raw_src);
                    let orig_w = (c.get("width").and_then(|v| v.as_f64()).unwrap_or(180.0) as f32
                        * scale_x
                        * sx)
                        .max(20.0);
                    let orig_h = (c.get("height").and_then(|v| v.as_f64()).unwrap_or(16.0) as f32
                        * scale_y)
                        .max(4.0);
                    let rot = c.get("rotate").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                    let is_vertical = ((rot.round() as i32).abs() % 180) == 90;
                    // 旋转 90°/270° 的竖向进度条以原矩形中心为轴交换宽高
                    let (width, height, px, py) = if is_vertical {
                        let cx = x + orig_w * 0.5;
                        let cy = y + orig_h * 0.5;
                        (orig_h, orig_w, cx - orig_h * 0.5, cy - orig_w * 0.5)
                    } else {
                        (orig_w, orig_h, x, y)
                    };
                    let radius =
                        c.get("borderRadius").and_then(|v| v.as_f64()).unwrap_or(8.0) as f32;
                    let trail_color = parse_rgba(
                        c.get("trailColor")
                            .and_then(|v| v.as_str())
                            .unwrap_or("255,255,255,0.2"),
                    );
                    let fill_color = c
                        .get("borderBgColor")
                        .and_then(|v| v.as_array())
                        .and_then(|a| a.first())
                        .and_then(|v| v.as_str())
                        .map(parse_rgba)
                        .unwrap_or([147, 239, 220, 255]);
                    widgets.push(Widget {
                        id,
                        name: if node.label.is_empty() {
                            format!("进度条: {}", source)
                        } else {
                            format!("{}: {}", node.label, source)
                        },
                        kind: "bar".into(),
                        visible: px + width >= 0.0
                            && px <= target_w as f32 + 20.0
                            && py + height >= 0.0
                            && py <= target_h as f32 + 20.0,
                        x: px.round().clamp(0.0, (target_w as f32 - width.min(target_w as f32)).max(0.0)),
                        y: py.round().clamp(0.0, (target_h as f32 - height.min(target_h as f32)).max(0.0)),
                        w: width.round(),
                        h: height.round(),
                        radius: radius.round(),
                        stroke: 0.0,
                        font_size: 16.0,
                        align: "left".into(),
                        color: fill_color,
                        bg_color: trail_color,
                        text: String::new(),
                        source,
                        prefix: String::new(),
                        suffix: String::new(),
                        decimals: 0,
                        max_value: 100.0,
                    });
                }
                "arc" => {
                    let raw_src = c
                        .get("dataSource")
                        .and_then(|v| v.as_str())
                        .unwrap_or("gpu_temp");
                    let (source, _) = normalize_vendor_source(raw_src);
                    let box_w =
                        c.get("width").and_then(|v| v.as_f64()).unwrap_or(200.0) as f32 * scale_x * sx;
                    let box_h =
                        c.get("height").and_then(|v| v.as_f64()).unwrap_or(200.0) as f32 * scale_y;
                    let r_pct = c
                        .get("radiusWidth")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(50.0) as f32;
                    let radius = (box_w.min(box_h) * (r_pct / 100.0) * 0.78).clamp(24.0, 120.0);
                    let stroke = (c
                        .get("strokeWidth")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(10.0) as f32
                        * scale_y)
                        .clamp(4.0, 20.0);
                    let trail_color = parse_rgba(
                        c.get("trailColor")
                            .and_then(|v| v.as_str())
                            .unwrap_or("255,255,255,0.2"),
                    );
                    let fill_color = c
                        .get("borderBgColor")
                        .and_then(|v| v.as_array())
                        .and_then(|a| a.first())
                        .and_then(|v| v.as_str())
                        .map(parse_rgba)
                        .unwrap_or([147, 239, 220, 255]);
                    let cx = (x + box_w * 0.5).clamp(radius + 6.0, target_w as f32 - radius - 6.0);
                    let cy = (y + box_h * 0.5).clamp(radius + 6.0, target_h as f32 - radius - 6.0);
                    let arc_visible = cx >= 0.0
                        && cx <= target_w as f32
                        && cy >= 0.0
                        && cy <= target_h as f32;
                    widgets.push(Widget {
                        id,
                        name: format!("圆弧: {}", source),
                        kind: "ring".into(),
                        visible: arc_visible,
                        x: cx.round(),
                        y: cy.round(),
                        w: (radius * 2.0).round(),
                        h: (radius * 2.0).round(),
                        radius: radius.round(),
                        stroke: stroke.round(),
                        font_size: 16.0,
                        align: "center".into(),
                        color: fill_color,
                        bg_color: trail_color,
                        text: String::new(),
                        source,
                        prefix: String::new(),
                        suffix: String::new(),
                        decimals: 0,
                        max_value: 100.0,
                    });
                }
                _ => {}
            }
        }

        // 自动纠偏原厂主题里的明显错绑（例如 39_480_480_雨夜Rainy Night 的 "CPU USAGE" 进度条被错绑成 cpu_temp）
        fix_vendor_widget_mismatches(&mut widgets);

        // 将半透明底衬色块稳定置底，避免原厂 index 顺序导致底衬盖住文字或进度条
        widgets.sort_by_key(|w| if w.kind == "card" { 0u8 } else { 1u8 });

        CanvasLayout {
            width: target_w,
            height: target_h,
            bg_color: [11, 15, 25],
            accent_color: [147, 239, 220],
            show_glow: resolved_background.is_empty(),
            background: resolved_background,
            widgets,
        }
    }
}

/// 根据邻近标签自动修复原厂主题里水平进度条的数据源错绑
fn fix_vendor_widget_mismatches(widgets: &mut [Widget]) {
    let labels: Vec<(f32, f32, String)> = widgets
        .iter()
        .filter(|w| w.kind == "text")
        .map(|w| (w.x, w.y, w.text.to_ascii_uppercase()))
        .collect();

    for w in widgets.iter_mut() {
        if w.kind != "bar" || w.h > w.w {
            continue;
        }
        let bar_left = w.x - 40.0;
        let bar_right = w.x + w.w + 40.0;
        let mut matched_usage: Option<&str> = None;
        for (lx, ly, txt) in &labels {
            let dy = w.y - *ly;
            if dy >= -8.0 && dy <= 56.0 && *lx >= bar_left && *lx <= bar_right {
                if txt.contains("CPU") && txt.contains("USAGE") {
                    matched_usage = Some("cpu_usage");
                    break;
                }
                if txt.contains("GPU") && txt.contains("USAGE") {
                    matched_usage = Some("gpu_usage");
                    break;
                }
                if (txt.contains("MEM") || txt.contains("RAM")) && txt.contains("USAGE") {
                    matched_usage = Some("mem_usage");
                    break;
                }
            }
        }
        if let Some(expected) = matched_usage {
            if w.source != expected {
                w.source = expected.to_string();
                w.name = format!("进度条: {}", expected);
            }
        }
    }
}

fn normalize_vendor_source(raw: &str) -> (String, &'static str) {
    match raw {
        "cpuLayout_utilization" | "cpu_utilization" => ("cpu_usage".into(), "%"),
        "cpuLayout_temperature" | "cpu_temperature" => ("cpu_temp".into(), "°C"),
        "cpuLayout_speed" => ("cpu_freq".into(), " MHz"),
        "graphics_utilization" => ("gpu_usage".into(), "%"),
        "graphics_temperature" => ("gpu_temp".into(), "°C"),
        "graphics_power" => ("gpu_power".into(), " W"),
        "memLayout_utilization" => ("mem_usage".into(), "%"),
        "memLayout_used" => ("mem_used".into(), " GB"),
        "diskLayout_utilization" => ("disk_usage".into(), "%"),
        "diskLayout_temperature" => ("disk_temp".into(), "°C"),
        "network_rx" => ("net_down".into(), " KB/s"),
        "network_tx" => ("net_up".into(), " KB/s"),
        other => (other.to_string(), ""),
    }
}

pub fn parse_rgba(s: &str) -> [u8; 4] {
    let parts: Vec<&str> = s.split(',').map(|p| p.trim()).collect();
    let r = parts
        .first()
        .and_then(|v| v.parse::<f32>().ok())
        .unwrap_or(255.0)
        .clamp(0.0, 255.0) as u8;
    let g = parts
        .get(1)
        .and_then(|v| v.parse::<f32>().ok())
        .unwrap_or(255.0)
        .clamp(0.0, 255.0) as u8;
    let b = parts
        .get(2)
        .and_then(|v| v.parse::<f32>().ok())
        .unwrap_or(255.0)
        .clamp(0.0, 255.0) as u8;
    let a = parts
        .get(3)
        .and_then(|v| v.parse::<f32>().ok())
        .unwrap_or(1.0)
        .clamp(0.0, 1.0);
    [r, g, b, (a * 255.0).round() as u8]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_fix_vendor_usage_bar_mismatch() {
        let mut widgets = vec![
            Widget {
                id: "lbl".into(),
                kind: "text".into(),
                x: 40.0,
                y: 428.0,
                text: "CPU USAGE".into(),
                ..Default::default()
            },
            Widget {
                id: "bar".into(),
                kind: "bar".into(),
                x: 1.0,
                y: 451.0,
                w: 184.0,
                h: 18.0,
                source: "cpu_temp".into(),
                ..Default::default()
            },
            Widget {
                id: "vbar".into(),
                kind: "bar".into(),
                x: 10.0,
                y: 120.0,
                w: 24.0,
                h: 240.0,
                source: "cpu_temp".into(),
                ..Default::default()
            },
        ];
        fix_vendor_widget_mismatches(&mut widgets);
        assert_eq!(widgets[1].source, "cpu_usage");
        assert_eq!(widgets[2].source, "cpu_temp");
    }

    #[test]
    fn test_all_local_vendor_themes_convert_cleanly() {
        let summaries = scan_vendor_themes();
        for s in &summaries {
            let theme = LovingCoolTheme::load(Path::new(&s.full_path)).expect("load theme");
            let layout = theme.to_canvas_layout(480, 480, String::new());
            if s.file_name.contains("雨夜Rainy Night") {
                let bad_cpu_bars: Vec<_> = layout
                    .widgets
                    .iter()
                    .filter(|w| w.kind == "bar" && w.w > w.h && w.source == "cpu_temp")
                    .collect();
                assert!(bad_cpu_bars.is_empty(), "雨夜主题水平 CPU 进度条仍错绑 cpu_temp");
            }
            if s.file_name.contains("音乐") || s.file_name.contains("电竞女孩") {
                let vbars: Vec<_> = layout
                    .widgets
                    .iter()
                    .filter(|w| w.kind == "bar" && w.h > w.w)
                    .collect();
                assert_eq!(vbars.len(), 2, "{} 应还原 2 条竖向温度条", s.file_name);
            }
        }
    }
}
