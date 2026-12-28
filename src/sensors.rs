//! 轻量级系统传感器采集模块（替代高占用的 SystemInfos.exe）。

use chrono::Local;
use log::{info, warn};
use nvml_wrapper::enum_wrappers::device::TemperatureSensor;
use nvml_wrapper::Nvml;
use serde::Serialize;
use std::time::Instant;
use sysinfo::{Components, Disks, Networks, System};

#[derive(Debug, Clone, Default, Serialize)]
pub struct SensorSnapshot {
    pub cpu_name: String,
    pub cpu_usage: f32,
    pub cpu_freq_mhz: u64,
    pub cpu_temp: Option<f32>,

    pub gpu_name: String,
    pub gpu_usage: Option<f32>,
    pub gpu_temp: Option<f32>,
    pub gpu_mem_used_mb: Option<u64>,
    pub gpu_mem_total_mb: Option<u64>,
    pub gpu_power_w: Option<f32>,

    pub mem_used_gb: f32,
    pub mem_total_gb: f32,
    pub mem_usage: f32,

    pub disk_usage: f32,
    pub disk_temp: Option<f32>,

    pub net_down_kbps: f32,
    pub net_up_kbps: f32,

    pub uptime_secs: u64,
}

impl SensorSnapshot {
    /// 格式化任意数据源，返回 `(文本数值, 原始浮点值)`
    pub fn evaluate_source(&self, key: &str, decimals: usize) -> (String, f32) {
        let fmt_f = |v: f32, d: usize| format!("{:.*}", d, v);
        match key {
            "cpu_usage" | "cpuLayout_utilization" | "cpu_utilization" => {
                (fmt_f(self.cpu_usage, decimals), self.cpu_usage)
            }
            "cpu_temp" | "cpuLayout_temperature" | "cpu_temperature" => match self.cpu_temp {
                Some(t) => (fmt_f(t, decimals), t),
                None => ("--".into(), 0.0),
            },
            "cpu_freq" | "cpuLayout_speed" => {
                (format!("{}", self.cpu_freq_mhz), self.cpu_freq_mhz as f32)
            }
            "gpu_usage" | "graphics_utilization" => match self.gpu_usage {
                Some(u) => (fmt_f(u, decimals), u),
                None => ("--".into(), 0.0),
            },
            "gpu_temp" | "graphics_temperature" => match self.gpu_temp {
                Some(t) => (fmt_f(t, decimals), t),
                None => ("--".into(), 0.0),
            },
            "gpu_power" | "graphics_power" => match self.gpu_power_w {
                Some(p) => (fmt_f(p, decimals), p),
                None => ("--".into(), 0.0),
            },
            "gpu_mem_used" => match self.gpu_mem_used_mb {
                Some(m) => (format!("{}", m), m as f32),
                None => ("--".into(), 0.0),
            },
            "gpu_mem_usage" => match (self.gpu_mem_used_mb, self.gpu_mem_total_mb) {
                (Some(u), Some(t)) if t > 0 => {
                    let pct = u as f32 / t as f32 * 100.0;
                    (fmt_f(pct, decimals), pct)
                }
                _ => ("--".into(), 0.0),
            },
            "mem_usage" | "memLayout_utilization" | "mem_utilization" => {
                (fmt_f(self.mem_usage, decimals), self.mem_usage)
            }
            "mem_used" | "memLayout_used" => {
                (fmt_f(self.mem_used_gb, decimals.max(1)), self.mem_usage)
            }
            "mem_pair" => (
                format!("{:.1} / {:.1} GB", self.mem_used_gb, self.mem_total_gb),
                self.mem_usage,
            ),
            "disk_usage" | "diskLayout_utilization" | "disk_utilization" => {
                (fmt_f(self.disk_usage, decimals), self.disk_usage)
            }
            "disk_temp" | "diskLayout_temperature" => match self.disk_temp {
                Some(t) => (fmt_f(t, decimals), t),
                None => ("--".into(), 0.0),
            },
            "net_down" | "network_rx" => (fmt_f(self.net_down_kbps, decimals), self.net_down_kbps),
            "net_up" | "network_tx" => (fmt_f(self.net_up_kbps, decimals), self.net_up_kbps),
            "clock_hms" => (Local::now().format("%H:%M:%S").to_string(), 0.0),
            "clock_hm" => (Local::now().format("%H:%M").to_string(), 0.0),
            "date_md" => (Local::now().format("%m/%d").to_string(), 0.0),
            "date_ymd" => (Local::now().format("%Y-%m-%d").to_string(), 0.0),
            _ => ("--".into(), 0.0),
        }
    }
}

pub struct SensorCollector {
    sys: System,
    networks: Networks,
    disks: Disks,
    components: Components,
    nvml: Option<Nvml>,
    gpu_name: String,
    cpu_name: String,
    last_net_rx: u64,
    last_net_tx: u64,
    last_sample: Instant,
    #[cfg(windows)]
    last_cpu_times: Option<(u64, u64, u64)>,
    #[cfg(windows)]
    pdh_cpu_util: Option<Win32PdhCounter>,
    #[cfg(windows)]
    pdh_gpu_util: Option<Win32GpuPdhMonitor>,
    #[cfg(windows)]
    hwinfo: Option<HwInfoClient>,
    cpu_ema: Option<f32>,
    gpu_usage_ema: Option<f32>,
    last_hwinfo_read: Instant,
    cached_hwinfo_cpu_temp: Option<f32>,
    cached_hwinfo_disk_temp: Option<f32>,
}

/// 轻量级 Windows 原生 PDH 计数器（用于读取与 Windows 11 任务管理器 100% 同源的 `% Processor Utility`）
#[cfg(windows)]
struct Win32PdhCounter {
    query: isize,
    counter: isize,
}

#[cfg(windows)]
impl Win32PdhCounter {
    fn open_processor_utility() -> Option<Self> {
        use windows_sys::Win32::System::Performance::{
            PdhAddEnglishCounterW, PdhCollectQueryData, PdhOpenQueryW,
        };
        let path: Vec<u16> = "\\Processor Information(_Total)\\% Processor Utility"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            let mut query: isize = 0;
            if PdhOpenQueryW(std::ptr::null(), 0, &mut query) != 0 || query == 0 {
                return None;
            }
            let mut counter: isize = 0;
            if PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter) != 0 || counter == 0 {
                windows_sys::Win32::System::Performance::PdhCloseQuery(query);
                return None;
            }
            // 首次预热采样
            let _ = PdhCollectQueryData(query);
            Some(Self { query, counter })
        }
    }

    fn read(&self) -> Option<f32> {
        use windows_sys::Win32::System::Performance::{
            PdhCollectQueryData, PdhGetFormattedCounterValue, PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE,
        };
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return None;
            }
            let mut value: PDH_FMT_COUNTERVALUE = std::mem::zeroed();
            if PdhGetFormattedCounterValue(self.counter, PDH_FMT_DOUBLE, std::ptr::null_mut(), &mut value) != 0 {
                return None;
            }
            let v = value.Anonymous.doubleValue;
            if v.is_finite() {
                Some((v as f32).clamp(0.0, 100.0))
            } else {
                None
            }
        }
    }
}

#[cfg(windows)]
impl Drop for Win32PdhCounter {
    fn drop(&mut self) {
        unsafe {
            if self.query != 0 {
                windows_sys::Win32::System::Performance::PdhCloseQuery(self.query);
            }
        }
    }
}

/// Windows 原生 GPU 引擎占用率监控（与 Win11 任务管理器同源：按 LUID + 引擎类型求和后取最大值）
#[cfg(windows)]
struct Win32GpuPdhMonitor {
    query: isize,
    counter: isize,
}

#[cfg(windows)]
impl Win32GpuPdhMonitor {
    fn open() -> Option<Self> {
        use windows_sys::Win32::System::Performance::{
            PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhOpenQueryW,
        };
        let path: Vec<u16> = "\\GPU Engine(*)\\Utilization Percentage"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            let mut query: isize = 0;
            if PdhOpenQueryW(std::ptr::null(), 0, &mut query) != 0 || query == 0 {
                return None;
            }
            let mut counter: isize = 0;
            if PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter) != 0 || counter == 0 {
                PdhCloseQuery(query);
                return None;
            }
            let _ = PdhCollectQueryData(query);
            Some(Self { query, counter })
        }
    }

    fn read_total_usage(&self) -> Option<f32> {
        use std::collections::HashMap;
        use windows_sys::Win32::System::Performance::{
            PdhCollectQueryData, PdhGetFormattedCounterArrayW, PDH_FMT_COUNTERVALUE_ITEM_W,
            PDH_FMT_DOUBLE,
        };
        const PDH_MORE_DATA: u32 = 0x8000_07D2;

        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return None;
            }
            let mut buf_size: u32 = 0;
            let mut item_count: u32 = 0;
            let status = PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_DOUBLE,
                &mut buf_size,
                &mut item_count,
                std::ptr::null_mut(),
            );
            if status != PDH_MORE_DATA || buf_size == 0 {
                return None;
            }

            // 按 8 字节对齐分配缓冲区，避免未对齐指针读取结构体
            let words = (buf_size as usize + 7) / 8;
            let mut buf = vec![0u64; words];
            let mut real_count: u32 = 0;
            let status = PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_DOUBLE,
                &mut buf_size,
                &mut real_count,
                buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W,
            );
            if status != 0 || real_count == 0 {
                return None;
            }

            let items = std::slice::from_raw_parts(
                buf.as_ptr() as *const PDH_FMT_COUNTERVALUE_ITEM_W,
                real_count as usize,
            );
            let mut sums: HashMap<String, f64> = HashMap::new();
            for item in items {
                let val = item.FmtValue.Anonymous.doubleValue;
                if !val.is_finite() || val <= 0.0 || item.szName.is_null() {
                    continue;
                }
                let mut len = 0usize;
                while *item.szName.add(len) != 0 && len < 512 {
                    len += 1;
                }
                let name = String::from_utf16_lossy(std::slice::from_raw_parts(item.szName, len))
                    .to_ascii_lowercase();
                if let Some(key) = extract_gpu_engine_key(&name) {
                    *sums.entry(key).or_insert(0.0) += val;
                }
            }
            let max_pct = sums.values().copied().fold(0.0f64, f64::max);
            Some((max_pct as f32).clamp(0.0, 100.0))
        }
    }
}

#[cfg(windows)]
impl Drop for Win32GpuPdhMonitor {
    fn drop(&mut self) {
        unsafe {
            if self.query != 0 {
                windows_sys::Win32::System::Performance::PdhCloseQuery(self.query);
            }
        }
    }
}

#[cfg(any(windows, test))]
fn extract_gpu_engine_key(instance_lower: &str) -> Option<String> {
    let luid_pos = instance_lower.find("luid_")?;
    let after_luid = &instance_lower[luid_pos..];
    let phys_pos = after_luid.find("_phys_")?;
    let luid = &after_luid[..phys_pos];
    let eng_pos = after_luid.find("_engtype_")?;
    let eng = &after_luid[eng_pos + "_engtype_".len()..];
    if eng.is_empty() {
        return None;
    }
    Some(format!("{}:{}", luid, eng))
}

/// 精简版 HWiNFO64.dll 结构体（字节偏移与原厂 HWInfoSDK.HWInfo 逐字段对齐）
#[cfg(windows)]
#[repr(C)]
struct HwiSensorLocation {
    e_sensor_location: i32,
    e_sensor_location2: i32,
    i_location_index: i32,
    sz_location_name: [u8; 128],
    sz_location_name2: [u8; 128],
}

#[cfg(windows)]
#[repr(C)]
struct HwiReadingLocation {
    e_reading_location: i32,
    i_location_index: i32,
    i_location_index2: i32,
    sz_location_name: [u8; 128],
}

#[cfg(windows)]
#[repr(C)]
struct HwiReadingType {
    e_type: i32,
    e_sub_type: i32,
}

#[cfg(windows)]
#[repr(C)]
struct HwiSensorInfo {
    t_sensor_location: HwiSensorLocation,
    t_reading_location: HwiReadingLocation,
    t_reading_type: HwiReadingType,
}

#[cfg(windows)]
#[repr(C)]
struct HwiSensorReadResult {
    is_valid: i32,
    value: f64,
    sz_units: [u8; 32],
    t_sensor_info: HwiSensorInfo,
}

#[cfg(windows)]
fn c_bytes_to_string(buf: &[u8]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).trim().to_string()
}

/// 直接按 ordinal 动态加载原厂自带的 HWiNFO64.dll 读取 AMD Ryzen 9800X3D 等真实硬件温度（零额外子进程）
#[cfg(windows)]
struct HwInfoClient {
    h_dll: *mut std::ffi::c_void,
    fn_deinit: unsafe extern "C" fn() -> i32,
    fn_read_sensor: unsafe extern "C" fn(i32),
    fn_get_value: unsafe extern "C" fn(i32, i32, i32, *mut HwiSensorReadResult) -> i32,
    cpu_target: Option<(i32, i32)>,
    disk_target: Option<(i32, i32)>,
}

#[cfg(windows)]
impl HwInfoClient {
    const READING_TEMP: i32 = 1;
    const HWI_FLAG_DEFAULT: u32 = 0x0000_0040;
    const ORD_INIT: usize = 863;
    const ORD_DEINIT: usize = 416;
    const ORD_GET_NUM_SENSORS: usize = 723;
    const ORD_READ_SENSOR: usize = 366;
    const ORD_GET_SENSOR_NAME: usize = 840;
    const ORD_GET_SENSOR_VALUE: usize = 906;

    fn try_open() -> Option<Self> {
        use windows_sys::Win32::Foundation::FreeLibrary;
        use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

        let candidates = [
            "C:\\Program Files\\LOVINGCOOL MONITOR\\resources\\main\\SDK\\VC#\\SystemInfos\\vs2008\\bin\\x64\\Release\\HWiNFO64.dll",
            "HWiNFO64.dll",
        ];

        let mut h_dll: *mut std::ffi::c_void = std::ptr::null_mut();
        let mut loaded_path = "";
        for path in candidates {
            if path.contains('\\') && !std::path::Path::new(path).exists() {
                continue;
            }
            let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
            let handle = unsafe { LoadLibraryW(wide.as_ptr()) };
            if !handle.is_null() {
                h_dll = handle;
                loaded_path = path;
                break;
            }
        }
        if h_dll.is_null() {
            return None;
        }

        unsafe {
            let p_init = GetProcAddress(h_dll, Self::ORD_INIT as *const u8);
            let p_deinit = GetProcAddress(h_dll, Self::ORD_DEINIT as *const u8);
            let p_num = GetProcAddress(h_dll, Self::ORD_GET_NUM_SENSORS as *const u8);
            let p_read = GetProcAddress(h_dll, Self::ORD_READ_SENSOR as *const u8);
            let p_name = GetProcAddress(h_dll, Self::ORD_GET_SENSOR_NAME as *const u8);
            let p_val = GetProcAddress(h_dll, Self::ORD_GET_SENSOR_VALUE as *const u8);

            let (Some(p_init), Some(p_deinit), Some(p_num), Some(p_read), Some(p_name), Some(p_val)) =
                (p_init, p_deinit, p_num, p_read, p_name, p_val)
            else {
                warn!("HWiNFO64.dll 导出序号缺失，跳过加载");
                FreeLibrary(h_dll);
                return None;
            };

            let fn_init: unsafe extern "C" fn(u32) -> i32 = std::mem::transmute(p_init);
            let fn_deinit: unsafe extern "C" fn() -> i32 = std::mem::transmute(p_deinit);
            let fn_num: unsafe extern "C" fn() -> i32 = std::mem::transmute(p_num);
            let fn_read_sensor: unsafe extern "C" fn(i32) = std::mem::transmute(p_read);
            let fn_get_name: unsafe extern "C" fn(i32, *mut u8, i32) = std::mem::transmute(p_name);
            let fn_get_value: unsafe extern "C" fn(i32, i32, i32, *mut HwiSensorReadResult) -> i32 =
                std::mem::transmute(p_val);

            let ret = fn_init(Self::HWI_FLAG_DEFAULT);
            if ret != 0 {
                warn!("HWiNFO64.dll 初始化失败 (ret={})，请确认是否以管理员权限运行", ret);
                FreeLibrary(h_dll);
                return None;
            }

            let count = fn_num();
            let mut cpu_best: Option<(i32, i32, i32, String)> = None;
            let mut disk_best: Option<(i32, i32, i32, String)> = None;

            for i in 0..count.max(0) {
                fn_read_sensor(i);
                let mut name_buf = [0u8; 256];
                fn_get_name(i, name_buf.as_mut_ptr(), name_buf.len() as i32);
                let sensor_name = c_bytes_to_string(&name_buf);
                let sensor_lower = sensor_name.to_ascii_lowercase();

                for idx in 0..256 {
                    let mut res: HwiSensorReadResult = std::mem::zeroed();
                    let ok = fn_get_value(Self::READING_TEMP, i, idx, &mut res);
                    if ok == 0 {
                        break;
                    }
                    if (res.is_valid & 0xFF) == 0 || !res.value.is_finite() || res.value <= 0.0 || res.value >= 150.0 {
                        continue;
                    }
                    let reading_name = c_bytes_to_string(&res.t_sensor_info.t_reading_location.sz_location_name);
                    let r_lower = reading_name.to_ascii_lowercase();

                    let cpu_score = if r_lower.contains("tctl/tdie") {
                        100
                    } else if r_lower.contains("cpu die (average)") {
                        90
                    } else if r_lower.contains("cpu package") {
                        85
                    } else if sensor_lower.contains("cpu") && r_lower.contains("core temperatures") {
                        70
                    } else if sensor_lower.contains("cpu") && r_lower.contains("ccd1 (tdie)") {
                        65
                    } else {
                        0
                    };
                    if cpu_score > 0
                        && cpu_best.as_ref().map(|b| cpu_score > b.0).unwrap_or(true)
                    {
                        cpu_best = Some((cpu_score, i, idx, format!("{} : {}", sensor_name, reading_name)));
                    }

                    let is_disk_sensor = sensor_lower.contains("nvme")
                        || sensor_lower.contains("ssd")
                        || sensor_lower.contains("s.m.a.r.t.")
                        || sensor_lower.contains("galax")
                        || sensor_lower.contains("great wall");
                    let disk_score = if is_disk_sensor
                        && !r_lower.contains("warning")
                        && !r_lower.contains("critical")
                        && !r_lower.contains("threshold")
                        && !r_lower.contains("remaining")
                    {
                        if r_lower == "drive temperature" {
                            90
                        } else if r_lower.contains("drive temperature") {
                            80
                        } else {
                            50
                        }
                    } else {
                        0
                    };
                    if disk_score > 0
                        && disk_best.as_ref().map(|b| disk_score > b.0).unwrap_or(true)
                    {
                        disk_best = Some((disk_score, i, idx, format!("{} : {}", sensor_name, reading_name)));
                    }
                }
            }

            info!(
                "HWiNFO64.dll 加载成功 ({} 个传感器, path={}): cpu={:?}, disk={:?}",
                count,
                loaded_path,
                cpu_best.as_ref().map(|x| &x.3),
                disk_best.as_ref().map(|x| &x.3),
            );

            Some(Self {
                h_dll,
                fn_deinit,
                fn_read_sensor,
                fn_get_value,
                cpu_target: cpu_best.map(|x| (x.1, x.2)),
                disk_target: disk_best.map(|x| (x.1, x.2)),
            })
        }
    }

    fn read_temps(&self) -> (Option<f32>, Option<f32>) {
        let mut last_sensor: Option<i32> = None;
        let mut read_one = |target: Option<(i32, i32)>| -> Option<f32> {
            let (sensor_idx, reading_idx) = target?;
            unsafe {
                if last_sensor != Some(sensor_idx) {
                    (self.fn_read_sensor)(sensor_idx);
                    last_sensor = Some(sensor_idx);
                }
                let mut res: HwiSensorReadResult = std::mem::zeroed();
                if (self.fn_get_value)(Self::READING_TEMP, sensor_idx, reading_idx, &mut res) != 0
                    && (res.is_valid & 0xFF) != 0
                    && res.value.is_finite()
                    && res.value > 0.0
                    && res.value < 150.0
                {
                    Some(res.value as f32)
                } else {
                    None
                }
            }
        };
        let cpu = read_one(self.cpu_target);
        let disk = read_one(self.disk_target);
        (cpu, disk)
    }
}

#[cfg(windows)]
impl Drop for HwInfoClient {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.fn_deinit)();
            if !self.h_dll.is_null() {
                windows_sys::Win32::Foundation::FreeLibrary(self.h_dll);
            }
        }
    }
}

#[cfg(windows)]
fn read_win32_cpu_times() -> Option<(u64, u64, u64)> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::GetSystemTimes;

    #[inline]
    fn ft_to_u64(ft: FILETIME) -> u64 {
        ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
    }

    unsafe {
        let mut idle = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let mut kernel = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let mut user = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        if GetSystemTimes(&mut idle, &mut kernel, &mut user) != 0 {
            Some((ft_to_u64(idle), ft_to_u64(kernel), ft_to_u64(user)))
        } else {
            None
        }
    }
}

impl SensorCollector {
    pub fn new() -> Self {
        let mut sys = System::new();
        sys.refresh_cpu_all();
        sys.refresh_memory();

        let networks = Networks::new_with_refreshed_list();
        let disks = Disks::new_with_refreshed_list();
        let components = Components::new_with_refreshed_list();

        let (last_net_rx, last_net_tx) = Self::sum_net_bytes(&networks);

        let cpu_name = sys
            .cpus()
            .first()
            .map(|c| c.brand().trim().to_string())
            .unwrap_or_else(|| "CPU".to_string());

        let (nvml, gpu_name) = match Nvml::init() {
            Ok(n) => {
                let name = n
                    .device_by_index(0)
                    .and_then(|d| d.name())
                    .unwrap_or_else(|_| "NVIDIA GPU".to_string());
                info!("NVML 初始化成功: {}", name);
                (Some(n), name)
            }
            Err(_) => (None, "GPU".to_string()),
        };

        #[cfg(windows)]
        let hwinfo = HwInfoClient::try_open();
        #[cfg(windows)]
        let pdh_gpu_util = Win32GpuPdhMonitor::open();
        #[cfg(windows)]
        if pdh_gpu_util.is_some() {
            info!("Windows GPU Engine PDH 监控已启用（与任务管理器同源）");
        }

        Self {
            sys,
            networks,
            disks,
            components,
            nvml,
            gpu_name,
            cpu_name,
            last_net_rx,
            last_net_tx,
            last_sample: Instant::now(),
            #[cfg(windows)]
            last_cpu_times: read_win32_cpu_times(),
            #[cfg(windows)]
            pdh_cpu_util: Win32PdhCounter::open_processor_utility(),
            #[cfg(windows)]
            pdh_gpu_util,
            #[cfg(windows)]
            hwinfo,
            cpu_ema: None,
            gpu_usage_ema: None,
            last_hwinfo_read: Instant::now() - std::time::Duration::from_secs(10),
            cached_hwinfo_cpu_temp: None,
            cached_hwinfo_disk_temp: None,
        }
    }

    fn sum_net_bytes(networks: &Networks) -> (u64, u64) {
        let mut rx = 0u64;
        let mut tx = 0u64;
        for (name, data) in networks.iter() {
            if name.to_lowercase().contains("loopback") {
                continue;
            }
            rx = rx.saturating_add(data.total_received());
            tx = tx.saturating_add(data.total_transmitted());
        }
        (rx, tx)
    }

    pub fn sample(&mut self) -> SensorSnapshot {
        self.sys.refresh_cpu_frequency();
        self.sys.refresh_memory();
        self.networks.refresh(true);
        self.disks.refresh(true);
        self.components.refresh(true);

        let now = Instant::now();
        let dt = now.duration_since(self.last_sample).as_secs_f32().max(0.05);
        self.last_sample = now;

        let (rx, tx) = Self::sum_net_bytes(&self.networks);
        let net_down_kbps = (rx.saturating_sub(self.last_net_rx) as f32 / 1024.0) / dt;
        let net_up_kbps = (tx.saturating_sub(self.last_net_tx) as f32 / 1024.0) / dt;
        self.last_net_rx = rx;
        self.last_net_tx = tx;

        // Windows 下优先使用与 Win11 任务管理器 100% 同源的 `% Processor Utility`，回退 `GetSystemTimes`
        #[cfg(windows)]
        let raw_cpu_usage = {
            let pdh_val = self.pdh_cpu_util.as_ref().and_then(|c| c.read());
            let cur = read_win32_cpu_times();
            let gst_val = match (self.last_cpu_times, cur) {
                (Some((oi, ok, ou)), Some((ni, nk, nu))) => {
                    let d_idle = ni.saturating_sub(oi);
                    let d_kernel = nk.saturating_sub(ok);
                    let d_user = nu.saturating_sub(ou);
                    let total = d_kernel.saturating_add(d_user);
                    if total > 0 {
                        let busy = total.saturating_sub(d_idle);
                        ((busy as f64 / total as f64) * 100.0).clamp(0.0, 100.0) as f32
                    } else {
                        0.0
                    }
                }
                _ => 0.0,
            };
            self.last_cpu_times = cur;
            pdh_val.unwrap_or(gst_val)
        };
        #[cfg(not(windows))]
        let raw_cpu_usage = {
            self.sys.refresh_cpu_usage();
            self.sys.global_cpu_usage().clamp(0.0, 100.0)
        };
        // 轻度指数平滑（0.65 新 + 0.35 旧），避免单点脉冲瞬跳与任务管理器视觉脱节
        let cpu_usage = match self.cpu_ema {
            Some(prev) => prev * 0.35 + raw_cpu_usage * 0.65,
            None => raw_cpu_usage,
        };
        self.cpu_ema = Some(cpu_usage);
        let cpu_freq_mhz = self.sys.cpus().first().map(|c| c.frequency()).unwrap_or(0);

        let mem_total_gb = self.sys.total_memory() as f32 / (1024.0 * 1024.0 * 1024.0);
        let mem_used_gb = self.sys.used_memory() as f32 / (1024.0 * 1024.0 * 1024.0);
        let mem_usage = if mem_total_gb > 0.0 {
            (mem_used_gb / mem_total_gb * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        };

        let (mut disk_used, mut disk_total) = (0u64, 0u64);
        for d in self.disks.iter() {
            let total = d.total_space();
            let avail = d.available_space();
            disk_total = disk_total.saturating_add(total);
            disk_used = disk_used.saturating_add(total.saturating_sub(avail));
        }
        let disk_usage = if disk_total > 0 {
            (disk_used as f64 / disk_total as f64 * 100.0) as f32
        } else {
            0.0
        };

        let mut cpu_temp = None;
        let mut disk_temp = None;
        for comp in self.components.iter() {
            let label = comp.label().to_lowercase();
            if let Some(t) = comp.temperature() {
                if t > 0.0 && t < 150.0 {
                    if cpu_temp.is_none()
                        && (label.contains("cpu")
                            || label.contains("core")
                            || label.contains("tctl")
                            || label.contains("package"))
                    {
                        cpu_temp = Some(t);
                    } else if disk_temp.is_none()
                        && (label.contains("nvme")
                            || label.contains("ssd")
                            || label.contains("disk")
                            || label.contains("drive"))
                    {
                        disk_temp = Some(t);
                    }
                }
            }
        }

        #[cfg(windows)]
        if let Some(hw) = &self.hwinfo {
            if self.last_hwinfo_read.elapsed() >= std::time::Duration::from_millis(900) {
                let (ct, dt) = hw.read_temps();
                if ct.is_some() {
                    self.cached_hwinfo_cpu_temp = ct;
                }
                if dt.is_some() {
                    self.cached_hwinfo_disk_temp = dt;
                }
                self.last_hwinfo_read = Instant::now();
            }
            if cpu_temp.is_none() {
                cpu_temp = self.cached_hwinfo_cpu_temp;
            }
            if disk_temp.is_none() {
                disk_temp = self.cached_hwinfo_disk_temp;
            }
        }

        // GPU 占用率优先使用与 Win11 任务管理器 100% 同源的 PDH GPU Engine（按 LUID + 引擎类型汇总取最大），回退 NVML
        #[cfg(windows)]
        let pdh_gpu_raw = self.pdh_gpu_util.as_ref().and_then(|m| m.read_total_usage());
        #[cfg(not(windows))]
        let pdh_gpu_raw: Option<f32> = None;

        let (nvml_usage, gpu_temp, gpu_mem_used_mb, gpu_mem_total_mb, gpu_power_w) =
            if let Some(nvml) = &self.nvml {
                if let Ok(dev) = nvml.device_by_index(0) {
                    let raw_usage = dev.utilization_rates().ok().map(|u| u.gpu as f32);
                    let temp = dev.temperature(TemperatureSensor::Gpu).ok().map(|t| t as f32);
                    let mem = dev.memory_info().ok();
                    let used_mb = mem.as_ref().map(|m| m.used / (1024 * 1024));
                    let total_mb = mem.as_ref().map(|m| m.total / (1024 * 1024));
                    let power_w = dev.power_usage().ok().map(|mw| mw as f32 / 1000.0);
                    (raw_usage, temp, used_mb, total_mb, power_w)
                } else {
                    (None, None, None, None, None)
                }
            } else {
                (None, None, None, None, None)
            };

        let gpu_usage = pdh_gpu_raw.or(nvml_usage).map(|u| {
            let sm = match self.gpu_usage_ema {
                Some(prev) => prev * 0.4 + u * 0.6,
                None => u,
            };
            self.gpu_usage_ema = Some(sm);
            sm
        });

        SensorSnapshot {
            cpu_name: self.cpu_name.clone(),
            cpu_usage,
            cpu_freq_mhz,
            cpu_temp,
            gpu_name: self.gpu_name.clone(),
            gpu_usage,
            gpu_temp,
            gpu_mem_used_mb,
            gpu_mem_total_mb,
            gpu_power_w,
            mem_used_gb,
            mem_total_gb,
            mem_usage,
            disk_usage,
            disk_temp,
            net_down_kbps,
            net_up_kbps,
            uptime_secs: System::uptime(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_gpu_engine_key() {
        let s = "pid_14284_luid_0x00000000_0x00014b4e_phys_0_eng_0_engtype_3d";
        assert_eq!(
            extract_gpu_engine_key(s).as_deref(),
            Some("luid_0x00000000_0x00014b4e:3d")
        );
        let s2 = "pid_2248_luid_0x00000000_0x00014b4e_phys_0_eng_1_engtype_copy";
        assert_eq!(
            extract_gpu_engine_key(s2).as_deref(),
            Some("luid_0x00000000_0x00014b4e:copy")
        );
        assert_eq!(extract_gpu_engine_key("invalid_name"), None);
    }

    #[cfg(windows)]
    #[test]
    fn test_hwinfo_struct_layout() {
        assert_eq!(std::mem::size_of::<HwiSensorLocation>(), 268);
        assert_eq!(std::mem::size_of::<HwiReadingLocation>(), 140);
        assert_eq!(std::mem::size_of::<HwiReadingType>(), 8);
        assert_eq!(std::mem::size_of::<HwiSensorInfo>(), 416);
        assert_eq!(std::mem::size_of::<HwiSensorReadResult>(), 464);
    }
}
