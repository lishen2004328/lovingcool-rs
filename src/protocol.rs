//! 雷利酷 (LOVINGCOOL MONITOR / TXW818 / 33C3:7788) USB-CDC 串口协议实现。
//!
//! 帧格式：
//! - 命令帧: `[0x55, 0xAA, len_lo, len_hi, key, ...payload, sum_lo, sum_hi]`
//!   - `len = payload.len() + 7`（小端 u16）
//!   - `sum = sum(bytes[0..5+payload.len()]) & 0xFFFF`（小端 u16）
//! - 实时图像帧：
//!   - 固件 `<= 2.8`：直接发送 JPEG 原始字节流
//!   - 固件 `> 2.8`：`[len_u32_le][jpeg][sum_u16_le]`

use anyhow::{anyhow, Context, Result};
use log::{debug, info, warn};
use serde::Deserialize;
use serialport::{SerialPort, SerialPortType};
use std::io::{Read, Write};
use std::thread;
use std::time::Duration;

pub const CMD_RESTART: u8 = 0x01;
pub const CMD_SET_BRIGHTNESS: u8 = 0x03;
pub const CMD_GET_INFO: u8 = 0x06;
pub const CMD_COMMIT_LIVE: u8 = 0x11;
#[allow(dead_code)]
pub const CMD_CLOSE: u8 = 0x21;

/// 枚举到的串口信息
#[derive(Debug, Clone)]
pub struct PortSummary {
    pub port_name: String,
    pub vid: Option<u16>,
    pub pid: Option<u16>,
    pub manufacturer: Option<String>,
    pub product: Option<String>,
    pub serial_number: Option<String>,
}

/// 设备返回的 `get_info` 数据
#[derive(Debug, Clone, Default, Deserialize)]
pub struct DeviceInfo {
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(default)]
    pub brightness: u8,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub uid: String,
    #[serde(default)]
    pub region: String,
}

impl DeviceInfo {
    /// 解析版本号数值（如 "2.6" -> Some(2.6), "Ver1.0" -> Some(1.0)）。
    pub fn version_number(&self) -> Option<f32> {
        let mut buf = String::new();
        let mut seen_digit = false;
        let mut seen_dot = false;
        for ch in self.version.chars() {
            if ch.is_ascii_digit() {
                buf.push(ch);
                seen_digit = true;
            } else if ch == '.' && seen_digit && !seen_dot {
                buf.push('.');
                seen_dot = true;
            } else if seen_digit {
                break;
            }
        }
        buf.parse::<f32>().ok()
    }

    /// 固件版本 > 2.8 时需要带长度与校验和的 JPEG 封包。
    pub fn uses_frame_wrapper(&self) -> bool {
        self.version_number().map(|v| v > 2.8).unwrap_or(false)
    }
}

/// 枚举本机所有串口设备
pub fn list_ports() -> Result<Vec<PortSummary>> {
    let ports = serialport::available_ports().context("枚举串口失败")?;
    let mut out = Vec::with_capacity(ports.len());
    for p in ports {
        let (vid, pid, manufacturer, product, serial_number) = match p.port_type {
            SerialPortType::UsbPort(u) => (
                Some(u.vid),
                Some(u.pid),
                u.manufacturer,
                u.product,
                u.serial_number,
            ),
            _ => (None, None, None, None, None),
        };
        out.push(PortSummary {
            port_name: p.port_name,
            vid,
            pid,
            manufacturer,
            product,
            serial_number,
        });
    }
    Ok(out)
}

/// 按 VID/PID 自动查找串口名
pub fn find_port_by_vid_pid(vid: u16, pid: u16) -> Result<Option<String>> {
    for p in list_ports()? {
        if p.vid == Some(vid) && p.pid == Some(pid) {
            return Ok(Some(p.port_name));
        }
    }
    Ok(None)
}

/// 构造 `[0x55, 0xAA, len_lo, len_hi, key, ...payload, sum_lo, sum_hi]` 命令帧
pub fn build_command_frame(key: u8, payload: &[u8]) -> Vec<u8> {
    let total_len = payload.len() + 7;
    let mut frame = Vec::with_capacity(total_len);
    frame.push(0x55);
    frame.push(0xAA);
    frame.push((total_len & 0xFF) as u8);
    frame.push(((total_len >> 8) & 0xFF) as u8);
    frame.push(key);
    frame.extend_from_slice(payload);
    let checksum: u16 = frame.iter().map(|&b| b as u32).sum::<u32>() as u16;
    frame.push((checksum & 0xFF) as u8);
    frame.push(((checksum >> 8) & 0xFF) as u8);
    frame
}

/// 校验并提取命令响应中的 JSON body（`bytes[5..len-2]`）
pub fn parse_command_response(raw: &[u8]) -> Result<&[u8]> {
    if raw.len() < 7 {
        return Err(anyhow!("响应过短: {} 字节", raw.len()));
    }
    if raw[0] != 0x55 || raw[1] != 0xAA {
        return Err(anyhow!("响应帧头无效: {:02X} {:02X}", raw[0], raw[1]));
    }
    let declared_len = u16::from_le_bytes([raw[2], raw[3]]) as usize;
    let end = if declared_len >= 7 && declared_len <= raw.len() {
        declared_len
    } else {
        raw.len()
    };
    Ok(&raw[5..end - 2])
}

/// 根据固件版本封装 JPEG 实时帧
pub fn wrap_jpeg_frame(jpeg: &[u8], use_wrapper: bool) -> Vec<u8> {
    if !use_wrapper {
        return jpeg.to_vec();
    }
    let mut out = Vec::with_capacity(jpeg.len() + 6);
    out.extend_from_slice(&(jpeg.len() as u32).to_le_bytes());
    out.extend_from_slice(jpeg);
    let checksum: u16 = out.iter().map(|&b| b as u32).sum::<u32>() as u16;
    out.extend_from_slice(&checksum.to_le_bytes());
    out
}

/// 雷利酷副屏设备会话
pub struct LovingCoolDevice {
    port_name: String,
    port: Box<dyn SerialPort>,
    live_started: bool,
    last_live_at: Option<std::time::Instant>,
    pub info: Option<DeviceInfo>,
    pub use_frame_wrapper: bool,
}

impl LovingCoolDevice {
    /// 打开指定串口或按 VID/PID 自动探测打开。
    pub fn open(port_override: &str, vid: u16, pid: u16, baudrate: u32) -> Result<Self> {
        let port_name = if !port_override.trim().is_empty() {
            port_override.trim().to_string()
        } else {
            find_port_by_vid_pid(vid, pid)?.ok_or_else(|| {
                anyhow!(
                    "未找到 VID:PID = {:04X}:{:04X} 的串口设备，请确认副屏已连接",
                    vid,
                    pid
                )
            })?
        };

        let mut port = serialport::new(&port_name, baudrate)
            .timeout(Duration::from_millis(500))
            .open()
            .with_context(|| {
                format!(
                    "无法打开串口 {}（如果原厂 LOVINGCOOL MONITOR 正在运行，请先完全退出以释放端口）",
                    port_name
                )
            })?;

        // 2Mbaud USB-CDC 必须拉高 DTR，否则会出现丢包或无响应
        if let Err(e) = port.write_data_terminal_ready(true) {
            warn!("设置 DTR 失败: {}", e);
        }
        thread::sleep(Duration::from_millis(200));
        let _ = port.clear(serialport::ClearBuffer::Input);

        info!(
            "已连接串口 {} (baud={}, DTR=true)",
            port_name, baudrate
        );

        Ok(Self {
            port_name,
            port,
            live_started: false,
            last_live_at: None,
            info: None,
            use_frame_wrapper: false,
        })
    }

    pub fn port_name(&self) -> &str {
        &self.port_name
    }

    /// 写入原始字节流（按原厂 `writeSerialChunks` 规则每 40960 字节分块、块间 10ms 间隔，避免 TXW818 DMA 丢包/花屏）
    fn write_all_flush(&mut self, data: &[u8]) -> Result<()> {
        const CHUNK_SIZE: usize = 40960;
        for (idx, chunk) in data.chunks(CHUNK_SIZE).enumerate() {
            if idx > 0 {
                thread::sleep(Duration::from_millis(10));
            }
            self.port
                .write_all(chunk)
                .with_context(|| format!("串口 {} 写入失败", self.port_name))?;
            self.port
                .flush()
                .with_context(|| format!("串口 {} flush 失败", self.port_name))?;
        }
        Ok(())
    }

    /// 发送命令帧（不等待响应）
    pub fn send_command_no_reply(&mut self, key: u8, payload: &[u8]) -> Result<()> {
        let frame = build_command_frame(key, payload);
        debug!("TX cmd=0x{:02X} len={}", key, frame.len());
        self.write_all_flush(&frame)
    }

    /// 发送命令帧并一次性读取响应（避免分两次 read 丢失尾部数据）
    pub fn send_command(&mut self, key: u8, payload: &[u8]) -> Result<Vec<u8>> {
        let _ = self.port.clear(serialport::ClearBuffer::Input);
        self.send_command_no_reply(key, payload)?;
        thread::sleep(Duration::from_millis(150));

        let mut buf = vec![0u8; 4096];
        let mut total = 0usize;
        for attempt in 0..6 {
            match self.port.read(&mut buf[total..]) {
                Ok(n) if n > 0 => {
                    total += n;
                    if total >= 7 && buf[0] == 0x55 && buf[1] == 0xAA {
                        let expected = u16::from_le_bytes([buf[2], buf[3]]) as usize;
                        if total >= expected || expected < 7 {
                            break;
                        }
                    }
                }
                Ok(_) => {
                    if total > 0 {
                        break;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
                    if total > 0 {
                        break;
                    }
                }
                Err(e) => {
                    return Err(anyhow!("串口 {} 读取失败: {}", self.port_name, e));
                }
            }
            if attempt < 5 {
                thread::sleep(Duration::from_millis(50));
            }
        }
        buf.truncate(total);
        Ok(buf)
    }

    /// 查询设备硬件信息并自动识别固件版本封包策略
    pub fn get_info(&mut self) -> Result<DeviceInfo> {
        let raw = self.send_command(CMD_GET_INFO, &[])?;
        let body = parse_command_response(&raw)?;
        let text = std::str::from_utf8(body).context("设备信息非有效 UTF-8")?;
        let val: serde_json::Value =
            serde_json::from_str(text).with_context(|| format!("解析设备信息 JSON 失败: {}", text))?;
        let data = val.get("data").cloned().unwrap_or(val);
        let info: DeviceInfo =
            serde_json::from_value(data).context("反序列化 DeviceInfo 失败")?;
        self.use_frame_wrapper = info.uses_frame_wrapper();
        self.info = Some(info.clone());
        Ok(info)
    }

    /// 设置背光亮度（0-100）
    pub fn set_brightness(&mut self, percent: u8) -> Result<()> {
        let clamped = percent.min(100);
        self.send_command_no_reply(CMD_SET_BRIGHTNESS, &[clamped])
    }

    /// 重启屏幕控制器
    pub fn restart(&mut self) -> Result<()> {
        self.live_started = false;
        self.send_command_no_reply(CMD_RESTART, &[])
    }

    /// 确保已发送 `0x11` 进入实时推流模式，并按原厂做法定期补发 `0x11` 保活防止退回默认壁纸
    pub fn ensure_live(&mut self) -> Result<()> {
        let need_refresh = !self.live_started
            || self
                .last_live_at
                .map(|t| t.elapsed() >= Duration::from_secs(5))
                .unwrap_or(true);
        if need_refresh {
            let _ = self.port.clear(serialport::ClearBuffer::Input);
            self.send_command_no_reply(CMD_COMMIT_LIVE, &[])?;
            thread::sleep(Duration::from_millis(if self.live_started { 25 } else { 150 }));
            let _ = self.port.clear(serialport::ClearBuffer::Input);
            self.live_started = true;
            self.last_live_at = Some(std::time::Instant::now());
        }
        Ok(())
    }

    /// 切换主题/壁纸时强制重新唤醒 live 会话
    pub fn force_relive(&mut self) {
        self.live_started = false;
        self.last_live_at = None;
    }

    /// 发送一帧已编码好的 JPEG 图像
    pub fn send_jpeg_frame(&mut self, jpeg: &[u8]) -> Result<()> {
        self.ensure_live()?;
        if self.use_frame_wrapper {
            let framed = wrap_jpeg_frame(jpeg, true);
            self.write_all_flush(&framed)
        } else {
            self.write_all_flush(jpeg)
        }
    }

    /// 停止实时推流（固件 > 2.8 时发送双 EOI 复位标记）
    pub fn stop_live(&mut self) -> Result<()> {
        if self.live_started && self.use_frame_wrapper {
            self.write_all_flush(&[0xFF, 0xD9, 0xFF, 0xD9])?;
        }
        self.live_started = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_command_frame_checksum() {
        let frame = build_command_frame(CMD_GET_INFO, &[]);
        assert_eq!(frame, vec![0x55, 0xAA, 0x07, 0x00, 0x06, 0x0C, 0x01]);
    }

    #[test]
    fn test_brightness_frame() {
        let frame = build_command_frame(CMD_SET_BRIGHTNESS, &[80]);
        assert_eq!(frame.len(), 8);
        assert_eq!(frame[0..5], [0x55, 0xAA, 0x08, 0x00, 0x03]);
        assert_eq!(frame[5], 80);
        let expected_sum: u16 = frame[..6].iter().map(|&b| b as u16).sum();
        assert_eq!(u16::from_le_bytes([frame[6], frame[7]]), expected_sum);
    }

    #[test]
    fn test_firmware_wrapper_threshold() {
        let old = DeviceInfo {
            version: "2.6".into(),
            ..Default::default()
        };
        assert!(!old.uses_frame_wrapper());

        let v1 = DeviceInfo {
            version: "Ver1.0".into(),
            ..Default::default()
        };
        assert!(!v1.uses_frame_wrapper());

        let new = DeviceInfo {
            version: "2.9".into(),
            ..Default::default()
        };
        assert!(new.uses_frame_wrapper());
    }

    #[test]
    fn test_wrap_jpeg_frame() {
        let payload = [0xFF, 0xD8, 0x01, 0xFF, 0xD9];
        assert_eq!(wrap_jpeg_frame(&payload, false), payload);
        let wrapped = wrap_jpeg_frame(&payload, true);
        assert_eq!(wrapped.len(), payload.len() + 6);
        assert_eq!(u32::from_le_bytes([wrapped[0], wrapped[1], wrapped[2], wrapped[3]]), 5);
        let sum: u16 = wrapped[..wrapped.len() - 2].iter().map(|&b| b as u16).sum();
        assert_eq!(
            u16::from_le_bytes([wrapped[wrapped.len() - 2], wrapped[wrapped.len() - 1]]),
            sum
        );
    }
}
