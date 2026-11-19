//! 任务栏歌词窗口：顶层置顶覆盖在任务栏通知区左侧，显示当前播放歌词。
//! 不用 SetParent 嵌入——跨进程子窗口的 WebView2 收不到真实鼠标输入。
//! 仅 Windows；非 Windows 为空实现。

#[cfg(not(windows))]
mod imp {
    use tauri::AppHandle;

    pub fn enable(_app: &AppHandle) -> Result<(), String> {
        Err("任务栏歌词仅支持 Windows".into())
    }

    pub fn disable(_app: &AppHandle) {}

    pub fn set_content_width(_app: &AppHandle, _width: i32) {}
}

#[cfg(windows)]
mod imp {
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::sync::{Mutex, OnceLock};
    use std::time::Duration;

    use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};
    use windows::core::w;
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowExW, FindWindowW, GetClassNameW, GetForegroundWindow, GetWindowLongPtrW,
        GetWindowRect, GetWindowThreadProcessId, IsWindow, IsWindowVisible, SetWindowLongPtrW,
        SetWindowPos, ShowWindow, GWL_EXSTYLE, HWND_TOPMOST, SWP_FRAMECHANGED, SWP_NOACTIVATE,
        SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    };

    const LABEL: &str = "taskbar-lyrics";
    /// 前端测量前的默认宽度（物理像素）
    const DEFAULT_WIDTH: i32 = 620;
    const MIN_WIDTH: i32 = 220;
    const MAX_WIDTH: i32 = 1200;
    /// 找不到托盘窗口时，从任务栏右缘预留的物理像素
    const TRAY_FALLBACK: i32 = 320;
    const TRAY_GAP: i32 = 8;
    const INSET: i32 = 4;
    /// 任务栏自动隐藏时，与显示器相交小于该像素即视为隐藏
    const TASKBAR_VISIBLE_MIN: i32 = 8;

    static HWND_CELL: OnceLock<Mutex<Option<isize>>> = OnceLock::new();
    static CONTENT_WIDTH: AtomicI32 = AtomicI32::new(DEFAULT_WIDTH);

    fn cell() -> &'static Mutex<Option<isize>> {
        HWND_CELL.get_or_init(|| Mutex::new(None))
    }

    pub fn enable(app: &AppHandle) -> Result<(), String> {
        if let Some(w) = app.get_webview_window(LABEL) {
            let alive = w
                .hwnd()
                .map(|raw| unsafe { IsWindow(HWND(raw.0 as *mut std::ffi::c_void)).as_bool() })
                .unwrap_or(false);
            if alive {
                let _ = w.show();
                return Ok(());
            }
            let _ = w.destroy();
        }

        WebviewWindowBuilder::new(
            app,
            LABEL,
            WebviewUrl::App("index.html?win=taskbar".into()),
        )
        .title("AxMusic 任务栏歌词")
        .inner_size(DEFAULT_WIDTH as f64, 40.0)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .resizable(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .focused(false)
        .visible(false)
        .build()
        .map_err(|e| format!("创建任务栏歌词窗口失败: {e}"))?;

        // 句柄获取与首次定位统一回主线程，避免在命令线程里直接操作窗口卡住事件循环
        let app2 = app.clone();
        let (tx, rx) = std::sync::mpsc::channel::<Result<isize, String>>();
        app.run_on_main_thread(move || {
            let result = (|| {
                let win = app2
                    .get_webview_window(LABEL)
                    .ok_or_else(|| "任务栏歌词窗口未注册".to_string())?;
                let raw = win.hwnd().map_err(|e| e.to_string())?;
                let hwnd = HWND(raw.0 as *mut std::ffi::c_void);
                unsafe {
                    // 不抢焦点、不进 Alt+Tab；顶层窗口样式保持 WS_POPUP 由 Tauri 管理
                    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
                    SetWindowLongPtrW(
                        hwnd,
                        GWL_EXSTYLE,
                        ex | WS_EX_NOACTIVATE.0 as isize | WS_EX_TOOLWINDOW.0 as isize,
                    );
                    place(hwnd)?;
                }
                Ok(hwnd.0 as isize)
            })();
            let _ = tx.send(result);
        })
        .map_err(|e| format!("调度主线程失败: {e}"))?;

        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(raw)) => {
                *cell().lock().unwrap_or_else(|e| e.into_inner()) = Some(raw);
                spawn_watchdog(app.clone(), raw);
                Ok(())
            }
            Ok(Err(e)) => {
                if let Some(w) = app.get_webview_window(LABEL) {
                    let _ = w.close();
                }
                Err(e)
            }
            Err(_) => {
                if let Some(w) = app.get_webview_window(LABEL) {
                    let _ = w.close();
                }
                Err("任务栏歌词窗口初始化超时".into())
            }
        }
    }

    pub fn disable(app: &AppHandle) {
        *cell().lock().unwrap_or_else(|e| e.into_inner()) = None;
        if let Some(w) = app.get_webview_window(LABEL) {
            let _ = w.close();
        }
    }

    pub fn set_content_width(app: &AppHandle, width: i32) {
        CONTENT_WIDTH.store(width.clamp(MIN_WIDTH, MAX_WIDTH), Ordering::Relaxed);
        let _ = app.run_on_main_thread(|| {
            let Some(raw) = *cell().lock().unwrap_or_else(|e| e.into_inner()) else {
                return;
            };
            let hwnd = HWND(raw as *mut std::ffi::c_void);
            unsafe {
                if IsWindow(hwnd).as_bool() {
                    let _ = place(hwnd);
                }
            }
        });
    }

    /// 低频巡检：跟随任务栏位置/尺寸、自动隐藏与前台全屏应用
    fn spawn_watchdog(app: AppHandle, hwnd_raw: isize) {
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_millis(800));
            let current = *cell().lock().unwrap_or_else(|e| e.into_inner());
            if current != Some(hwnd_raw) {
                break;
            }
            let app = app.clone();
            let _ = app.run_on_main_thread(move || {
                let hwnd = HWND(hwnd_raw as *mut std::ffi::c_void);
                unsafe {
                    if IsWindow(hwnd).as_bool() {
                        let _ = place(hwnd);
                    } else if let Ok(mut guard) = cell().lock() {
                        if *guard == Some(hwnd_raw) {
                            *guard = None;
                        }
                    }
                }
            });
        });
    }

    /// 定位到通知区左侧；任务栏隐藏或前台全屏时隐藏自己
    unsafe fn place(hwnd: HWND) -> Result<(), String> {
        let taskbar = FindWindowW(w!("Shell_TrayWnd"), None)
            .map_err(|e| format!("找不到任务栏窗口: {e}"))?;
        if taskbar.is_invalid() {
            return Err("找不到任务栏窗口".into());
        }

        let mut taskbar_rect = RECT::default();
        GetWindowRect(taskbar, &mut taskbar_rect)
            .map_err(|e| format!("读取任务栏尺寸失败: {e}"))?;
        let taskbar_w = taskbar_rect.right - taskbar_rect.left;
        let taskbar_h = taskbar_rect.bottom - taskbar_rect.top;
        if taskbar_w <= 0 || taskbar_h <= 0 {
            return Ok(());
        }
        // 竖向任务栏（Win11 26H2 才回归）v1 不排布，保持隐藏
        if taskbar_w < taskbar_h {
            let _ = ShowWindow(hwnd, SW_HIDE);
            return Ok(());
        }
        if !taskbar_visible(taskbar, &taskbar_rect) || fullscreen_foreground_blocks() {
            let _ = ShowWindow(hwnd, SW_HIDE);
            return Ok(());
        }

        let tray_left =
            tray_notify_left(taskbar, &taskbar_rect).unwrap_or(taskbar_w - TRAY_FALLBACK);
        let avail = tray_left - TRAY_GAP * 2;
        let desired = CONTENT_WIDTH.load(Ordering::Relaxed);
        let width = desired.clamp(MIN_WIDTH, MAX_WIDTH).min(avail);
        if width < 80 {
            return Ok(());
        }
        let height = taskbar_h - INSET * 2;
        if height <= 0 {
            return Ok(());
        }
        let x = taskbar_rect.left + tray_left - TRAY_GAP - width;
        let y = taskbar_rect.top + INSET;

        let mut current = RECT::default();
        let _ = GetWindowRect(hwnd, &mut current);
        let visible = IsWindowVisible(hwnd).as_bool();
        if visible
            && current.left == x
            && current.top == y
            && current.right - current.left == width
            && current.bottom - current.top == height
        {
            return Ok(());
        }

        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            x,
            y,
            width,
            height,
            SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_SHOWWINDOW,
        )
        .map_err(|e| format!("定位任务栏歌词窗口失败: {e}"))?;
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        Ok(())
    }

    /// 任务栏是否真的露在屏幕上（自动隐藏时会滑出屏幕）
    unsafe fn taskbar_visible(taskbar: HWND, rect: &RECT) -> bool {
        let monitor = MonitorFromWindow(taskbar, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return true;
        }
        let m = info.rcMonitor;
        let overlap_x = (rect.right.min(m.right) - rect.left.max(m.left)).max(0);
        let overlap_y = (rect.bottom.min(m.bottom) - rect.top.max(m.top)).max(0);
        overlap_x >= TASKBAR_VISIBLE_MIN && overlap_y >= TASKBAR_VISIBLE_MIN
    }

    /// 前台是别的应用的全屏窗口时隐藏，避免盖在游戏/视频上
    unsafe fn fullscreen_foreground_blocks() -> bool {
        let fg = GetForegroundWindow();
        if fg.is_invalid() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid as *mut u32));
        if pid == std::process::id() {
            return false;
        }
        let mut class_buf = [0u16; 64];
        let len = GetClassNameW(fg, &mut class_buf);
        let class = String::from_utf16_lossy(&class_buf[..len as usize]);
        if matches!(
            class.as_str(),
            "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "Progman" | "WorkerW"
        ) {
            return false;
        }
        let mut rect = RECT::default();
        if GetWindowRect(fg, &mut rect).is_err() {
            return false;
        }
        let monitor = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return false;
        }
        let m = info.rcMonitor;
        rect.left <= m.left && rect.top <= m.top && rect.right >= m.right && rect.bottom >= m.bottom
    }

    /// 通知区域左缘（屏幕坐标换算到任务栏内坐标）
    unsafe fn tray_notify_left(taskbar: HWND, taskbar_rect: &RECT) -> Option<i32> {
        let tray = FindWindowExW(taskbar, None, w!("TrayNotifyWnd"), None).ok()?;
        if tray.is_invalid() {
            return None;
        }
        let mut rect = RECT::default();
        GetWindowRect(tray, &mut rect).ok()?;
        let left = rect.left - taskbar_rect.left;
        (left > 0).then_some(left)
    }
}

pub use imp::{disable, enable, set_content_width};
