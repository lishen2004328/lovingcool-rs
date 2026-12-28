//! 超轻量级 Windows 原生系统托盘、单实例互斥锁与注册表开机自启动管理。

use crate::server::open_studio_window;
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, AtomicU16, Ordering},
    Arc, Mutex,
};

#[derive(Debug, Clone, Copy)]
pub enum TrayCommand {
    TogglePause,
    SetBrightness(u8),
    RestartScreen,
    Quit,
}

#[derive(Clone)]
pub struct TraySharedState {
    pub paused: Arc<AtomicBool>,
    pub quit: Arc<AtomicBool>,
    pub studio_port: Arc<AtomicU16>,
    pub pending_cmd: Arc<Mutex<Option<TrayCommand>>>,
    pub config_path: PathBuf,
}

impl TraySharedState {
    pub fn new(config_path: PathBuf) -> Self {
        Self {
            paused: Arc::new(AtomicBool::new(false)),
            quit: Arc::new(AtomicBool::new(false)),
            studio_port: Arc::new(AtomicU16::new(0)),
            pending_cmd: Arc::new(Mutex::new(None)),
            config_path,
        }
    }

    pub fn take_command(&self) -> Option<TrayCommand> {
        self.pending_cmd.lock().ok().and_then(|mut g| g.take())
    }
}

#[cfg(windows)]
pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
pub fn attach_parent_console_if_cli() {
    if std::env::args_os().len() > 1 {
        unsafe {
            use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

#[cfg(not(windows))]
pub fn attach_parent_console_if_cli() {}

pub struct SingleInstanceGuard {
    #[cfg(windows)]
    handle: windows_sys::Win32::Foundation::HANDLE,
}

impl SingleInstanceGuard {
    #[cfg(windows)]
    pub fn try_acquire() -> Option<Self> {
        unsafe {
            use std::ptr::null;
            use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
            use windows_sys::Win32::System::Threading::CreateMutexW;

            let name = to_wide("Local\\LovingCoolRsSingleInstanceMutex");
            let handle = CreateMutexW(null(), 1, name.as_ptr());
            if handle.is_null() {
                return None;
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(handle);
                return None;
            }
            Some(Self { handle })
        }
    }

    #[cfg(not(windows))]
    pub fn try_acquire() -> Option<Self> {
        Some(Self {})
    }
}

#[cfg(windows)]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        unsafe {
            use windows_sys::Win32::Foundation::CloseHandle;
            if !self.handle.is_null() {
                CloseHandle(self.handle);
            }
        }
    }
}

const RUN_REG_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_REG_VALUE: &str = "LovingCoolRS";

#[cfg(windows)]
pub fn is_autostart_enabled() -> bool {
    unsafe {
        use std::ptr::null_mut;
        use windows_sys::Win32::System::Registry::{
            RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
        };

        let mut hkey: HKEY = null_mut();
        let subkey = to_wide(RUN_REG_SUBKEY);
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return false;
        }
        let val_name = to_wide(RUN_REG_VALUE);
        let mut data_len: u32 = 0;
        let status = RegQueryValueExW(
            hkey,
            val_name.as_ptr(),
            null_mut(),
            null_mut(),
            null_mut(),
            &mut data_len,
        );
        RegCloseKey(hkey);
        status == 0 && data_len > 2
    }
}

#[cfg(not(windows))]
pub fn is_autostart_enabled() -> bool {
    false
}

/// 开启开机自启动时附带 `daemon` 参数，使开机静默入托盘不弹主窗口；用户双击图标时无参数则直接弹出主界面
#[cfg(windows)]
pub fn set_autostart_enabled(enable: bool) -> bool {
    unsafe {
        use std::ptr::null_mut;
        use windows_sys::Win32::System::Registry::{
            RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
            KEY_SET_VALUE, REG_SZ,
        };

        let mut hkey: HKEY = null_mut();
        let subkey = to_wide(RUN_REG_SUBKEY);
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_SET_VALUE, &mut hkey) != 0 {
            return false;
        }
        let val_name = to_wide(RUN_REG_VALUE);
        let ok = if enable {
            if let Ok(exe) = std::env::current_exe() {
                let cmd = format!("\"{}\" daemon", exe.display());
                let wide = to_wide(&cmd);
                let byte_len = (wide.len() * 2) as u32;
                RegSetValueExW(
                    hkey,
                    val_name.as_ptr(),
                    0,
                    REG_SZ,
                    wide.as_ptr() as *const u8,
                    byte_len,
                ) == 0
            } else {
                false
            }
        } else {
            let r = RegDeleteValueW(hkey, val_name.as_ptr());
            r == 0 || r == 2
        };
        RegCloseKey(hkey);
        ok
    }
}

#[cfg(not(windows))]
pub fn set_autostart_enabled(_enable: bool) -> bool {
    false
}

#[cfg(windows)]
pub fn spawn_tray_thread(state: TraySharedState) {
    std::thread::spawn(move || {
        unsafe {
            run_win32_tray(state);
        }
    });
}

#[cfg(not(windows))]
pub fn spawn_tray_thread(_state: TraySharedState) {}

#[cfg(windows)]
unsafe fn load_app_icon() -> windows_sys::Win32::UI::WindowsAndMessaging::HICON {
    use std::ptr::null_mut;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        LoadIconW, LoadImageW, HICON, IDI_APPLICATION, IMAGE_ICON, LR_DEFAULTSIZE, LR_LOADFROMFILE,
    };

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let ico_path = dir.join("app.ico");
            if ico_path.exists() {
                let wide = to_wide(&ico_path.to_string_lossy());
                let h = LoadImageW(
                    null_mut(),
                    wide.as_ptr(),
                    IMAGE_ICON,
                    0,
                    0,
                    LR_LOADFROMFILE | LR_DEFAULTSIZE,
                );
                if !h.is_null() {
                    return h as HICON;
                }
            }
        }
    }
    LoadIconW(null_mut(), IDI_APPLICATION)
}

#[cfg(windows)]
unsafe fn run_win32_tray(state: TraySharedState) {
    use std::ptr::null_mut;
    use std::sync::OnceLock;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Shell::{
        ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
        NOTIFYICONDATAW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
        DispatchMessageW, GetCursorPos, GetMessageW, PostQuitMessage, RegisterClassW,
        SetForegroundWindow, TrackPopupMenu, TranslateMessage, CW_USEDEFAULT, MF_CHECKED,
        MF_SEPARATOR, MF_STRING, MSG, SW_SHOWNORMAL, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD,
        WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_RBUTTONUP, WM_USER, WNDCLASSW,
    };

    const WM_TRAYICON: u32 = WM_USER + 101;
    const CMD_OPEN_STUDIO: u32 = 1000;
    const CMD_TOGGLE: u32 = 1001;
    const CMD_BRIGHT_100: u32 = 1002;
    const CMD_BRIGHT_50: u32 = 1003;
    const CMD_BRIGHT_10: u32 = 1004;
    const CMD_RESTART: u32 = 1005;
    const CMD_OPEN_CFG: u32 = 1006;
    const CMD_AUTOSTART: u32 = 1007;
    const CMD_QUIT: u32 = 1008;

    static GLOBAL_STATE: OnceLock<TraySharedState> = OnceLock::new();
    let _ = GLOBAL_STATE.set(state.clone());

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            // 左键单击或双击托盘图标：直接弹出可视化编辑主界面
            WM_TRAYICON
                if lparam as u32 == WM_LBUTTONUP || lparam as u32 == WM_LBUTTONDBLCLK =>
            {
                if let Some(st) = GLOBAL_STATE.get() {
                    let port = st.studio_port.load(Ordering::Relaxed);
                    if port > 0 {
                        open_studio_window(port);
                    }
                }
                0
            }
            WM_TRAYICON if lparam as u32 == WM_RBUTTONUP => {
                let menu = CreatePopupMenu();
                let paused = GLOBAL_STATE
                    .get()
                    .map(|s| s.paused.load(Ordering::Relaxed))
                    .unwrap_or(false);

                AppendMenuW(
                    menu,
                    MF_STRING,
                    CMD_OPEN_STUDIO as usize,
                    to_wide("打开主界面 (Studio)").as_ptr(),
                );
                AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());

                let toggle_label = if paused { "恢复推流" } else { "暂停推流" };
                AppendMenuW(menu, MF_STRING, CMD_TOGGLE as usize, to_wide(toggle_label).as_ptr());
                AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
                AppendMenuW(menu, MF_STRING, CMD_BRIGHT_100 as usize, to_wide("亮度 100%").as_ptr());
                AppendMenuW(menu, MF_STRING, CMD_BRIGHT_50 as usize, to_wide("亮度 50%").as_ptr());
                AppendMenuW(menu, MF_STRING, CMD_BRIGHT_10 as usize, to_wide("亮度 10%").as_ptr());
                AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());

                let autostart_flags = if is_autostart_enabled() {
                    MF_STRING | MF_CHECKED
                } else {
                    MF_STRING
                };
                AppendMenuW(
                    menu,
                    autostart_flags,
                    CMD_AUTOSTART as usize,
                    to_wide("开机自启动").as_ptr(),
                );
                AppendMenuW(menu, MF_STRING, CMD_OPEN_CFG as usize, to_wide("打开配置文件").as_ptr());
                AppendMenuW(menu, MF_STRING, CMD_RESTART as usize, to_wide("重启屏幕").as_ptr());
                AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
                AppendMenuW(menu, MF_STRING, CMD_QUIT as usize, to_wide("退出").as_ptr());

                let mut pt = POINT { x: 0, y: 0 };
                GetCursorPos(&mut pt);
                SetForegroundWindow(hwnd);
                let cmd = TrackPopupMenu(
                    menu,
                    TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD,
                    pt.x,
                    pt.y,
                    0,
                    hwnd,
                    null_mut(),
                );
                DestroyMenu(menu);

                if let Some(st) = GLOBAL_STATE.get() {
                    let mapped = match cmd as u32 {
                        CMD_OPEN_STUDIO => {
                            let port = st.studio_port.load(Ordering::Relaxed);
                            if port > 0 {
                                open_studio_window(port);
                            }
                            None
                        }
                        CMD_TOGGLE => {
                            let next = !st.paused.load(Ordering::Relaxed);
                            st.paused.store(next, Ordering::Relaxed);
                            Some(TrayCommand::TogglePause)
                        }
                        CMD_BRIGHT_100 => Some(TrayCommand::SetBrightness(100)),
                        CMD_BRIGHT_50 => Some(TrayCommand::SetBrightness(50)),
                        CMD_BRIGHT_10 => Some(TrayCommand::SetBrightness(10)),
                        CMD_AUTOSTART => {
                            let cur = is_autostart_enabled();
                            let _ = set_autostart_enabled(!cur);
                            None
                        }
                        CMD_OPEN_CFG => {
                            let op = to_wide("open");
                            let file = to_wide(&st.config_path.to_string_lossy());
                            ShellExecuteW(
                                null_mut(),
                                op.as_ptr(),
                                file.as_ptr(),
                                null_mut(),
                                null_mut(),
                                SW_SHOWNORMAL,
                            );
                            None
                        }
                        CMD_RESTART => Some(TrayCommand::RestartScreen),
                        CMD_QUIT => {
                            st.quit.store(true, Ordering::Relaxed);
                            PostQuitMessage(0);
                            Some(TrayCommand::Quit)
                        }
                        _ => None,
                    };
                    if let Some(c) = mapped {
                        if let Ok(mut g) = st.pending_cmd.lock() {
                            *g = Some(c);
                        }
                    }
                }
                0
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    let hinstance = GetModuleHandleW(null_mut());
    let class_name = to_wide("LovingCoolRsTray");
    let wc = WNDCLASSW {
        style: 0,
        lpfnWndProc: Some(wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinstance,
        hIcon: null_mut(),
        hCursor: null_mut(),
        hbrBackground: null_mut(),
        lpszMenuName: null_mut(),
        lpszClassName: class_name.as_ptr(),
    };
    RegisterClassW(&wc);

    let hwnd = CreateWindowExW(
        0,
        class_name.as_ptr(),
        to_wide("LovingCoolRS").as_ptr(),
        0,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        0,
        0,
        null_mut(),
        null_mut(),
        hinstance,
        null_mut(),
    );
    if hwnd.is_null() {
        return;
    }

    let hicon = load_app_icon();
    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_TRAYICON;
    nid.hIcon = hicon;
    let tip = to_wide("LovingCoolRS · 单击打开主界面");
    let copy_len = tip.len().min(nid.szTip.len());
    nid.szTip[..copy_len].copy_from_slice(&tip[..copy_len]);

    Shell_NotifyIconW(NIM_ADD, &nid);

    let mut msg: MSG = std::mem::zeroed();
    while !state.quit.load(Ordering::Relaxed) {
        if GetMessageW(&mut msg, null_mut(), 0, 0) <= 0 {
            break;
        }
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }

    Shell_NotifyIconW(NIM_DELETE, &nid);
    let _ = DestroyIcon(hicon);
}
