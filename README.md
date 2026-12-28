# LovingCoolRS

用纯 Rust 重写的 **雷利酷（LOVINGCOOL MONITOR）** 水冷副屏驱动与可视化主题工作台，适配 `USB\VID_33C3&PID_7788`（`TXW818-ST7701S-4.0inch` / DP-01 SC60 等 USB-CDC 串口屏幕）。

用单一原生守护进程 + 按需独立 UI 窗口替代原厂 Electron 多进程与 `SystemInfos.exe`，显著降低内存与 CPU 占用。

## 实测占用对比

| 方案 | 进程形态 | 私有内存 | 备注 |
| --- | --- | --- | --- |
| 原厂驱动 | Electron 多进程 + `SystemInfos.exe` | ~630.6 MB | 常驻软渲染 |
| **LovingCoolRS** | 单一原生 Rust 进程（UI 关窗即退出） | ~77–79 MB（含直连 `HWiNFO64.dll` 测温） | 降幅约 87.5% |

> 若本机未安装或未加载 `HWiNFO64.dll`，程序仍可正常运行并进一步降低内存占用（CPU 温度字段显示 `--`）。

## 核心功能

- **按需独立 UI 窗口（零常驻界面内存）**
  - 直接双击 `LovingCoolRS.exe` 或左键单击托盘图标，弹出基于 `127.0.0.1` 的无地址栏 `LovingCoolRS Studio`（Edge/Chrome `--app=` 模式）。
  - 关闭窗口后前端进程彻底释放，仅保留后台守护进程。
- **480×480 可视化拖拽画布工作台**
  - 支持鼠标拖拽、键盘方向键 `1px` 微调、吸附、圆屏遮罩参考、图层显隐/复制/调序。
  - 内置 3 套预设：`全能仪表盘`、`壁纸悬浮胶囊`、`双环赛博核心`（左上/左侧默认绑定真实 `cpu_temp` °C）。
  - 支持控件：`card`（底衬卡片）、`text`（文本）、`metric`（实时指标）、`bar`（横/竖圆角进度条）、`ring`（圆环仪表）。
- **准确同源的硬件传感器采集**
  - **CPU 占用率**：Windows 原生 PDH `\Processor Information(_Total)\% Processor Utility`（回退 `GetSystemTimes`）+ EMA 平滑，与任务管理器一致。
  - **GPU 占用率**：Windows 原生 PDH `\GPU Engine(*)\Utilization Percentage` 按 `(LUID, 引擎类型)` 汇总取最大（与 Win11 任务管理器同源，包含 WSL2/Hyper-V 等共享队列），回退 NVML。
  - **CPU / SSD 温度**：动态按 ordinal 加载本机已安装的 `HWiNFO64.dll` 读取真实温度（如 AMD Ryzen `Tctl/Tdie` 与 NVMe `Drive Temperature`），无需额外拉起 `SystemInfos.exe`。
  - **GPU 温度 / 功耗 / 显存**：NVML 直读。
- **自定义壁纸 / GIF / MP4 真彩动态背景**
  - 支持 `PNG / JPG / WebP / GIF` 以及 `MP4 / WebM / MOV` 短视频。
  - 视频自动通过本机 `ffmpeg.exe` 离线抽为 24-bit 真彩色 JPEG 帧序列目录（`vseq_*`），避免 256 色 GIF 抖动棋盘格噪点。
- **一键扫描导入原厂雷利酷主题并自动纠偏**
  - 自动扫描 `%APPDATA%\LOVINGCOOL_MONITOR_INTERNAL\themes\*.json`。
  - 修正了原厂 JSON 重复叠加 `parentId` 偏移、未处理 `arc`/`block`、以及部分主题 `CPU USAGE` 进度条错绑 `cpu_temp` 的问题。
  - 支持还原 `rotate: 90°/270°` 的竖向进度条（自底向上填充）。
- **硬件实时控制与静默开机自启**
  - 亮度调节（0–100%）、物理旋转（0°/90°/180°/270°）、帧间隔（40–5000 ms）、JPEG 体积上限、暂停/恢复、重启屏幕、开机静默自启开关（`HKCU\...\Run`）。

## 协议说明（基于实机通信分析）

- **连接**：USB CDC-ACM 虚拟串口（`VID=0x33C3`, `PID=0x7788`），`2,000,000 baud`，开启 `DTR`。
- **命令帧**：`[0x55, 0xAA, len_lo, len_hi, key, ...payload, sum_lo, sum_hi]`（`len = payload.len() + 7`，`sum` 为前序字节求和 `& 0xFFFF` 小端）。
- **常用命令字**：`0x01` 重启 / `0x03` 亮度 / `0x06` 查询设备信息 / `0x11` 进入实时推流（运行中周期性保活）。
- **图像帧格式**：
  - 固件 `<= 2.8`：直接发送裸 JPEG 字节流，按 `40960` 字节分块、块间 `10 ms` 间隔写入。
  - 必须为 **Baseline YUV 4:2:0**，且 JFIF 头规范化为：`APP0 JFIF 1.1` → `DQT#0` → `DQT#1` → `SOF0`（分量 ID `1,2,3`）→ `DHT×4` → `SOS`（分量 ID `1,2,3`）。
  - 固件 `> 2.8`：使用 `[u32 LE len][jpeg][u16 LE sum]` 封包，停止推流发 `FF D9 FF D9`。

## 常用命令行

```powershell
# 查看串口设备
.\LovingCoolRS.exe list-ports

# 采集并打印一次传感器快照（不占串口）
.\LovingCoolRS.exe dump-sensors

# 渲染一帧当前布局预览图（不占串口）
.\LovingCoolRS.exe preview --out preview.png

# 探测副屏型号/分辨率/固件版本（需先退出原厂驱动释放 COM3）
.\LovingCoolRS.exe probe

# 设置背光亮度 (0-100)
.\LovingCoolRS.exe brightness 80

# 重启副屏控制器
.\LovingCoolRS.exe restart

# 发送单张图片到副屏
.\LovingCoolRS.exe send-image .\wallpaper.png --rotate 270

# 启动后台守护进程（开机静默入托盘）
.\LovingCoolRS.exe daemon
```

## 从源码构建（Windows）

### MSVC 工具链（推荐）

```powershell
cargo test
cargo build --release
```

### GNU 工具链（无 Visual Studio 环境）

```powershell
rustup target add x86_64-pc-windows-gnu
rustup component add llvm-tools-preview --target x86_64-pc-windows-gnu
cargo +stable-x86_64-pc-windows-gnu test
cargo +stable-x86_64-pc-windows-gnu build --release
```

产物位于 `target/release/lovingcool-rs.exe`（可重命名为 `LovingCoolRS.exe` 并配套 `config.toml` 使用）。

## 免责声明与许可

- 本项目为非官方社区开源实现，与 LOVINGCOOL 官方无关。
- 仓库**不包含**原厂二进制文件、`HWiNFO64.dll`、`ffmpeg.exe` 或任何原厂主题图片/视频素材；相关组件仅在用户本机已合法安装时按需调用。
- 许可证请见仓库根目录 `LICENSE` 文件。
