//! 可视化画布图层模型（CanvasLayout）与内置主题预设。

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CanvasLayout {
    pub width: u32,
    pub height: u32,
    pub bg_color: [u8; 3],
    pub accent_color: [u8; 3],
    pub show_glow: bool,
    pub background: String,
    pub widgets: Vec<Widget>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Widget {
    pub id: String,
    pub name: String,
    /// 图层类型: "card" | "text" | "metric" | "bar" | "ring"
    pub kind: String,
    pub visible: bool,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub radius: f32,
    pub stroke: f32,
    pub font_size: f32,
    /// 对齐方式: "left" | "center" | "right"
    pub align: String,
    pub color: [u8; 4],
    pub bg_color: [u8; 4],
    pub text: String,
    pub source: String,
    pub prefix: String,
    pub suffix: String,
    pub decimals: usize,
    pub max_value: f32,
}

impl Default for Widget {
    fn default() -> Self {
        Self {
            id: "w_0".into(),
            name: "图层".into(),
            kind: "text".into(),
            visible: true,
            x: 40.0,
            y: 40.0,
            w: 120.0,
            h: 32.0,
            radius: 12.0,
            stroke: 5.0,
            font_size: 24.0,
            align: "left".into(),
            color: [255, 255, 255, 255],
            bg_color: [255, 255, 255, 40],
            text: "TEXT".into(),
            source: "gpu_temp".into(),
            prefix: String::new(),
            suffix: String::new(),
            decimals: 0,
            max_value: 100.0,
        }
    }
}

impl Default for CanvasLayout {
    fn default() -> Self {
        Self::preset_dashboard(480, 480)
    }
}

impl CanvasLayout {
    pub fn load_or_default(path: &Path, width: u32, height: u32) -> Self {
        if path.exists() {
            if let Ok(txt) = fs::read_to_string(path) {
                if let Ok(layout) = serde_json::from_str::<Self>(&txt) {
                    return layout;
                }
            }
        }
        Self::preset_dashboard(width, height)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let json = serde_json::to_string_pretty(self).context("序列化画布布局失败")?;
        fs::write(path, json).with_context(|| format!("写入画布布局失败: {}", path.display()))?;
        Ok(())
    }

    /// 预设 1：经典全能硬件仪表盘（每个元素均可独立拖拽与编辑）
    pub fn preset_dashboard(width: u32, height: u32) -> Self {
        let mk_card = |id: &str, name: &str, x: f32, y: f32, w: f32, h: f32, r: f32, a: u8| Widget {
            id: id.into(),
            name: name.into(),
            kind: "card".into(),
            visible: true,
            x,
            y,
            w,
            h,
            radius: r,
            color: [20, 27, 42, a],
            ..Default::default()
        };
        let mk_text = |id: &str, name: &str, x: f32, y: f32, size: f32, col: [u8; 4], txt: &str, align: &str| Widget {
            id: id.into(),
            name: name.into(),
            kind: "text".into(),
            visible: true,
            x,
            y,
            font_size: size,
            align: align.into(),
            color: col,
            text: txt.into(),
            ..Default::default()
        };
        let mk_metric = |id: &str, name: &str, x: f32, y: f32, size: f32, col: [u8; 4], src: &str, pre: &str, suf: &str, dec: usize, align: &str| Widget {
            id: id.into(),
            name: name.into(),
            kind: "metric".into(),
            visible: true,
            x,
            y,
            font_size: size,
            align: align.into(),
            color: col,
            source: src.into(),
            prefix: pre.into(),
            suffix: suf.into(),
            decimals: dec,
            ..Default::default()
        };
        let mk_bar = |id: &str, name: &str, x: f32, y: f32, w: f32, h: f32, src: &str, col: [u8; 4]| Widget {
            id: id.into(),
            name: name.into(),
            kind: "bar".into(),
            visible: true,
            x,
            y,
            w,
            h,
            radius: h / 2.0,
            color: col,
            bg_color: [255, 255, 255, 35],
            source: src.into(),
            max_value: 100.0,
            ..Default::default()
        };
        let mk_ring = |id: &str, name: &str, cx: f32, cy: f32, r: f32, stroke: f32, src: &str, col: [u8; 4]| Widget {
            id: id.into(),
            name: name.into(),
            kind: "ring".into(),
            visible: true,
            x: cx,
            y: cy,
            w: r * 2.0,
            h: r * 2.0,
            radius: r,
            stroke,
            color: col,
            bg_color: [255, 255, 255, 30],
            source: src.into(),
            max_value: 100.0,
            ..Default::default()
        };

        let widgets = vec![
            mk_metric("clock", "顶部时钟", 26.0, 24.0, 38.0, [245, 248, 255, 255], "clock_hms", "", "", 0, "left"),
            mk_metric("date", "右上日期", 452.0, 34.0, 22.0, [160, 174, 196, 220], "date_md", "", "", 0, "right"),
            mk_card("divider", "顶部分割线", 22.0, 70.0, 436.0, 2.0, 1.0, 36),
            // CPU 卡片组（左上默认显示真实 CPU 温度，底部进度条显示 CPU 占用）
            mk_card("cpu_card", "CPU 底卡", 22.0, 86.0, 211.0, 152.0, 20.0, 215),
            mk_text("cpu_lbl", "CPU 标题", 40.0, 104.0, 20.0, [147, 239, 220, 255], "CPU", "left"),
            mk_ring("cpu_ring", "CPU 温度圆环", 195.0, 128.0, 18.0, 4.0, "cpu_temp", [147, 239, 220, 240]),
            mk_metric("cpu_val", "CPU 温度", 40.0, 138.0, 44.0, [255, 255, 255, 255], "cpu_temp", "", "°C", 0, "left"),
            mk_metric("cpu_freq", "CPU 频率", 40.0, 186.0, 18.0, [170, 184, 204, 230], "cpu_freq", "", " MHz", 0, "left"),
            mk_bar("cpu_bar", "CPU 进度条", 40.0, 210.0, 175.0, 10.0, "cpu_usage", [147, 239, 220, 240]),
            // GPU 卡片组
            mk_card("gpu_card", "GPU 底卡", 247.0, 86.0, 211.0, 152.0, 20.0, 215),
            mk_text("gpu_lbl", "GPU 标题", 265.0, 104.0, 20.0, [130, 177, 255, 255], "GPU", "left"),
            mk_ring("gpu_ring", "GPU 圆环", 420.0, 128.0, 18.0, 4.0, "gpu_temp", [130, 177, 255, 240]),
            mk_metric("gpu_temp", "GPU 温度", 265.0, 138.0, 44.0, [255, 255, 255, 255], "gpu_temp", "", "°C", 0, "left"),
            mk_metric("gpu_load", "GPU 占用", 265.0, 186.0, 18.0, [170, 184, 204, 230], "gpu_usage", "", "%", 0, "left"),
            mk_metric("gpu_pwr", "GPU 功耗", 440.0, 186.0, 18.0, [170, 184, 204, 230], "gpu_power", "", " W", 0, "right"),
            mk_bar("gpu_bar", "GPU 进度条", 265.0, 210.0, 175.0, 10.0, "gpu_usage", [130, 177, 255, 240]),
            // 内存卡片组
            mk_card("ram_card", "RAM 底卡", 22.0, 252.0, 436.0, 92.0, 18.0, 215),
            mk_text("ram_lbl", "RAM 标题", 40.0, 270.0, 20.0, [196, 160, 255, 255], "RAM", "left"),
            mk_metric("ram_pair", "内存容量", 106.0, 270.0, 21.0, [245, 248, 255, 255], "mem_pair", "", "", 1, "left"),
            mk_metric("ram_pct", "内存百分比", 440.0, 270.0, 21.0, [196, 160, 255, 240], "mem_usage", "", "%", 0, "right"),
            mk_bar("ram_bar", "RAM 进度条", 40.0, 316.0, 400.0, 10.0, "mem_usage", [196, 160, 255, 235]),
            // 网络与磁盘底卡
            mk_card("net_card", "NET 底卡", 22.0, 358.0, 211.0, 100.0, 16.0, 195),
            mk_text("net_lbl", "NET 标题", 40.0, 374.0, 17.0, [160, 176, 198, 230], "NET", "left"),
            mk_metric("net_down", "下行速率", 40.0, 404.0, 19.0, [245, 248, 255, 255], "net_down", "↓ ", " KB/s", 0, "left"),
            mk_metric("net_up", "上行速率", 40.0, 428.0, 17.0, [160, 176, 198, 220], "net_up", "↑ ", " KB/s", 0, "left"),
            mk_card("disk_card", "DISK 底卡", 247.0, 358.0, 211.0, 100.0, 16.0, 195),
            mk_text("disk_lbl", "DISK 标题", 265.0, 374.0, 17.0, [160, 176, 198, 230], "DISK", "left"),
            mk_metric("disk_val", "磁盘使用率", 265.0, 408.0, 24.0, [245, 248, 255, 255], "disk_usage", "", "% USED", 0, "left"),
        ];

        Self {
            width,
            height,
            bg_color: [11, 15, 25],
            accent_color: [147, 239, 220],
            show_glow: true,
            background: String::new(),
            widgets,
        }
    }

    /// 预设 2：适合二次元/风景壁纸的极简底部悬浮胶囊
    pub fn preset_wallpaper_hud(width: u32, height: u32, background: String) -> Self {
        let widgets = vec![
            Widget {
                id: "clock_big".into(),
                name: "左上时钟".into(),
                kind: "metric".into(),
                visible: true,
                x: 28.0,
                y: 24.0,
                font_size: 46.0,
                align: "left".into(),
                color: [255, 255, 255, 245],
                source: "clock_hm".into(),
                ..Default::default()
            },
            Widget {
                id: "hud_pill".into(),
                name: "底部半透明胶囊".into(),
                kind: "card".into(),
                visible: true,
                x: 20.0,
                y: 382.0,
                w: 440.0,
                h: 76.0,
                radius: 22.0,
                color: [10, 14, 22, 175],
                ..Default::default()
            },
            Widget {
                id: "hud_cpu".into(),
                name: "CPU 温度".into(),
                kind: "metric".into(),
                visible: true,
                x: 42.0,
                y: 407.0,
                font_size: 23.0,
                align: "left".into(),
                color: [147, 239, 220, 255],
                source: "cpu_temp".into(),
                prefix: "CPU ".into(),
                suffix: "°C".into(),
                ..Default::default()
            },
            Widget {
                id: "hud_gpu".into(),
                name: "GPU 温度".into(),
                kind: "metric".into(),
                visible: true,
                x: 240.0,
                y: 407.0,
                font_size: 23.0,
                align: "center".into(),
                color: [130, 177, 255, 255],
                source: "gpu_temp".into(),
                prefix: "GPU ".into(),
                suffix: "°C".into(),
                ..Default::default()
            },
            Widget {
                id: "hud_ram".into(),
                name: "RAM 占用".into(),
                kind: "metric".into(),
                visible: true,
                x: 438.0,
                y: 407.0,
                font_size: 23.0,
                align: "right".into(),
                color: [235, 240, 255, 255],
                source: "mem_usage".into(),
                prefix: "RAM ".into(),
                suffix: "%".into(),
                ..Default::default()
            },
        ];

        Self {
            width,
            height,
            bg_color: [11, 15, 25],
            accent_color: [147, 239, 220],
            show_glow: background.is_empty(),
            background,
            widgets,
        }
    }

    /// 预设 3：双大环赛博核心监控（特别适合水冷圆屏/方屏居中视觉）
    pub fn preset_dual_rings(width: u32, height: u32, background: String) -> Self {
        let widgets = vec![
            Widget {
                id: "top_clock".into(),
                name: "居中时钟".into(),
                kind: "metric".into(),
                visible: true,
                x: 240.0,
                y: 36.0,
                font_size: 36.0,
                align: "center".into(),
                color: [245, 248, 255, 255],
                source: "clock_hms".into(),
                ..Default::default()
            },
            Widget {
                id: "left_ring".into(),
                name: "CPU 大圆环".into(),
                kind: "ring".into(),
                visible: true,
                x: 135.0,
                y: 235.0,
                radius: 78.0,
                stroke: 10.0,
                color: [147, 239, 220, 245],
                bg_color: [255, 255, 255, 32],
                source: "cpu_temp".into(),
                max_value: 100.0,
                ..Default::default()
            },
            Widget {
                id: "left_title".into(),
                name: "CPU 标签".into(),
                kind: "text".into(),
                visible: true,
                x: 135.0,
                y: 196.0,
                font_size: 18.0,
                align: "center".into(),
                color: [147, 239, 220, 240],
                text: "CPU TEMP".into(),
                ..Default::default()
            },
            Widget {
                id: "left_val".into(),
                name: "CPU 温度".into(),
                kind: "metric".into(),
                visible: true,
                x: 135.0,
                y: 222.0,
                font_size: 38.0,
                align: "center".into(),
                color: [255, 255, 255, 255],
                source: "cpu_temp".into(),
                suffix: "°C".into(),
                ..Default::default()
            },
            Widget {
                id: "right_ring".into(),
                name: "GPU 大圆环".into(),
                kind: "ring".into(),
                visible: true,
                x: 345.0,
                y: 235.0,
                radius: 78.0,
                stroke: 10.0,
                color: [130, 177, 255, 245],
                bg_color: [255, 255, 255, 32],
                source: "gpu_temp".into(),
                max_value: 100.0,
                ..Default::default()
            },
            Widget {
                id: "right_title".into(),
                name: "GPU 标签".into(),
                kind: "text".into(),
                visible: true,
                x: 345.0,
                y: 196.0,
                font_size: 18.0,
                align: "center".into(),
                color: [130, 177, 255, 240],
                text: "GPU TEMP".into(),
                ..Default::default()
            },
            Widget {
                id: "right_val".into(),
                name: "GPU 温度".into(),
                kind: "metric".into(),
                visible: true,
                x: 345.0,
                y: 222.0,
                font_size: 38.0,
                align: "center".into(),
                color: [255, 255, 255, 255],
                source: "gpu_temp".into(),
                suffix: "°C".into(),
                ..Default::default()
            },
            Widget {
                id: "bot_ram_bar".into(),
                name: "底部内存条".into(),
                kind: "bar".into(),
                visible: true,
                x: 60.0,
                y: 412.0,
                w: 360.0,
                h: 10.0,
                radius: 5.0,
                color: [196, 160, 255, 240],
                bg_color: [255, 255, 255, 35],
                source: "mem_usage".into(),
                max_value: 100.0,
                ..Default::default()
            },
            Widget {
                id: "bot_ram_txt".into(),
                name: "底部内存文本".into(),
                kind: "metric".into(),
                visible: true,
                x: 240.0,
                y: 378.0,
                font_size: 20.0,
                align: "center".into(),
                color: [220, 226, 240, 240],
                source: "mem_pair".into(),
                prefix: "RAM  ".into(),
                ..Default::default()
            },
        ];

        Self {
            width,
            height,
            bg_color: [10, 13, 22],
            accent_color: [147, 239, 220],
            show_glow: background.is_empty(),
            background,
            widgets,
        }
    }
}
