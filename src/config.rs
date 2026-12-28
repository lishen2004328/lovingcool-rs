//! 配置管理模块：从 TOML 文件加载或保存设备与运行参数。

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub device: DeviceConfig,
    pub runtime: RuntimeConfig,
    pub theme: ThemeConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceConfig {
    /// 手动指定串口名（例如 "COM3"）；留空则按 vid/pid 自动匹配
    pub port: String,
    pub vid: u16,
    pub pid: u16,
    pub baudrate: u32,
    pub brightness: u8,
    pub rotate: u16,
    pub max_jpeg_kb: f32,
    pub jpeg_quality: u8,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RuntimeConfig {
    pub sensor_interval_ms: u64,
    pub frame_interval_ms: u64,
    pub reconnect_interval_ms: u64,
    pub tray: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeConfig {
    /// 渲染模式（统一走 layout.json 可视化画布引擎）
    pub mode: String,
    pub background: String,
    pub theme_json: String,
    pub font_path: String,
    pub accent_rgb: [u8; 3],
    pub show_clock: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            device: DeviceConfig::default(),
            runtime: RuntimeConfig::default(),
            theme: ThemeConfig::default(),
        }
    }
}

impl Default for DeviceConfig {
    fn default() -> Self {
        Self {
            port: String::new(),
            vid: 0x33C3,
            pid: 0x7788,
            baudrate: 2_000_000,
            brightness: 100,
            rotate: 270,
            max_jpeg_kb: 54.0,
            jpeg_quality: 92,
            width: 480,
            height: 480,
        }
    }
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            sensor_interval_ms: 500,
            frame_interval_ms: 100,
            reconnect_interval_ms: 2000,
            tray: true,
        }
    }
}

impl Default for ThemeConfig {
    fn default() -> Self {
        Self {
            mode: "studio".to_string(),
            background: String::new(),
            theme_json: String::new(),
            font_path: String::new(),
            accent_rgb: [147, 239, 220],
            show_clock: true,
        }
    }
}

impl AppConfig {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = fs::read_to_string(path)
            .with_context(|| format!("读取配置文件失败: {}", path.display()))?;
        let cfg: Self = toml::from_str(&text)
            .with_context(|| format!("解析配置文件失败: {}", path.display()))?;
        Ok(cfg)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let content = toml::to_string_pretty(self).context("序列化配置失败")?;
        fs::write(path, content)
            .with_context(|| format!("保存配置文件失败: {}", path.display()))?;
        Ok(())
    }

    pub fn app_dir() -> PathBuf {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."))
    }

    pub fn default_path() -> PathBuf {
        let dir = Self::app_dir();
        let candidate = dir.join("config.toml");
        if candidate.exists() {
            candidate
        } else {
            PathBuf::from("config.toml")
        }
    }

    pub fn layout_path(cfg_path: &Path) -> PathBuf {
        cfg_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .join("layout.json")
    }
}
