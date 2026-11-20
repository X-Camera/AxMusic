//! 任务栏歌词窗口：顶层置顶覆盖在任务栏上（右缘最小留白），显示当前播放歌词。
//! 不用 SetParent 嵌入——跨进程子窗口的 WebView2 收不到真实鼠标输入。
//! 仅 Windows；非 Windows 为空实现。

#[cfg(not(windows))]
mod imp {
    use tauri::AppHandle;

    pub fn enable(_app: &AppHandle, _margin_logical: i32) -> Result<(), String> {
        Err("任务栏歌词仅支持 Windows".into())
    }

    pub fn disable(_app: &AppHandle) {}

    pub fn set_content_width(_app: &AppHandle, _width: i32) {}

    pub fn set_margin(_app: &AppHandle, _margin_logical: i32) {}
}

#[cfg(windows)]
mod imp {
    use std::sync::atomic::{AtomicI32, AtomicIsize, Ordering};
    use std::sync::{Mutex, OnceLock};
    use std::time::Duration;

    use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};
    use windows::core::w;
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    use windows::Win32::UI::Accessibility::{
        SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowExW, FindWindowW, GetClassNameW, GetForegroundWindow, GetWindow,
        GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsWindow, IsWindowVisible,
        SetWindowLongPtrW, SetWindowPos, ShowWindow, EVENT_SYSTEM_FOREGROUND, GWL_EXSTYLE,
        GWLP_HWNDPARENT, GW_HWNDPREV, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE, WINEVENT_OUTOFCONTEXT,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    };

    const LABEL: &str = "taskbar-lyrics";
    /// 前端测量前的默认宽度（物理像素）
    const DEFAULT_WIDTH: i32 = 620;
    const MIN_WIDTH: i32 = 220;
    const MAX_WIDTH: i32 = 1200;
    /// 任务栏左缘至少留出的空隙（物理像素）
    const TRAY_GAP: i32 = 8;
    const INSET: i32 = 4;
    /// 任务栏自动隐藏时，与显示器相交小于该像素即视为隐藏
    const TASKBAR_VISIBLE_MIN: i32 = 8;
    /// 巡检间隔：兜底跟随任务栏位置/自动隐藏/全屏与 z 序（前台变化由钩子即时处理）
    const WATCHDOG_TICK: Duration = Duration::from_millis(100);

    static HWND_CELL: OnceLock<Mutex<Option<isize>>> = OnceLock::new();
    static CONTENT_WIDTH: AtomicI32 = AtomicI32::new(DEFAULT_WIDTH);
    /// 胶囊右缘距屏幕右缘的**最小**距离（物理像素），由设置里的逻辑像素按窗口缩放换算后写入
    static RIGHT_MARGIN: AtomicI32 =
        AtomicI32::new(crate::settings::TASKBAR_LYRICS_MARGIN_DEFAULT as i32);
    /// 前台窗口变化钩子句柄（0 = 未安装）
    static FOREGROUND_HOOK: AtomicIsize = AtomicIsize::new(0);

    fn cell() -> &'static Mutex<Option<isize>> {
        HWND_CELL.get_or_init(|| Mutex::new(None))
    }

    /// 前台窗口变化（点任务栏/托盘图标、切应用）→ 立刻校正显隐与 z 序，不等巡检。
    /// OUTOFCONTEXT 回调由安装钩子的主线程（有消息循环）派发。
    unsafe extern "system" fn on_foreground_changed(
        _hook: HWINEVENTHOOK,
        _event: u32,
        _foreground: HWND,
        _object: i32,
        _child: i32,
        _thread: u32,
        _time: u32,
    ) {
        let Some(raw) = *cell().lock().unwrap_or_else(|e| e.into_inner()) else {
            return;
        };
        let hwnd = HWND(raw as *mut std::ffi::c_void);
        if IsWindow(hwnd).as_bool() {
            let _ = place(hwnd);
        }
    }

    /// 安装前台变化钩子（必须在有消息循环的主线程调用）
    fn install_foreground_hook() {
        if FOREGROUND_HOOK.load(Ordering::Relaxed) != 0 {
            return;
        }
        unsafe {
            let hook = SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                Some(on_foreground_changed),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            );
            if !hook.is_invalid() {
                FOREGROUND_HOOK.store(hook.0 as isize, Ordering::Relaxed);
            }
        }
    }

    fn uninstall_foreground_hook() {
        let raw = FOREGROUND_HOOK.swap(0, Ordering::Relaxed);
        if raw != 0 {
            unsafe {
                let _ = UnhookWinEvent(HWINEVENTHOOK(raw as *mut std::ffi::c_void));
            }
        }
    }

    pub fn enable(app: &AppHandle, margin_logical: i32) -> Result<(), String> {
        if let Some(w) = app.get_webview_window(LABEL) {
            let alive = w
                .hwnd()
                .map(|raw| unsafe { IsWindow(HWND(raw.0 as *mut std::ffi::c_void)).as_bool() })
                .unwrap_or(false);
            if alive {
                set_margin(app, margin_logical);
                let _ = app.run_on_main_thread(install_foreground_hook);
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
                let scale = win.scale_factor().unwrap_or(1.0);
                RIGHT_MARGIN.store(margin_physical(margin_logical, scale), Ordering::Relaxed);
                install_foreground_hook();
                unsafe {
                    // 不抢焦点、不进 Alt+Tab；顶层窗口样式保持 WS_POPUP 由 Tauri 管理
                    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
                    SetWindowLongPtrW(
                        hwnd,
                        GWL_EXSTYLE,
                        ex | WS_EX_NOACTIVATE.0 as isize | WS_EX_TOOLWINDOW.0 as isize,
                    );
                    // 把任务栏设为属主：Windows 始终把属主窗口保持在属主之上，
                    // 点击任务栏/托盘图标时不用再抢 z 序，胶囊完全不闪（跨进程属主实测有效）。
                    // 代价是任务栏窗口销毁（Explorer 重启）会连带销毁本窗口，巡检负责重建。
                    if let Ok(taskbar) = FindWindowW(w!("Shell_TrayWnd"), None) {
                        if !taskbar.is_invalid() {
                            SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, taskbar.0 as isize);
                        }
                    }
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
        // 同步卸载：避免快速关→开时排队的卸载在重新安装之后才执行，把钩子摘掉
        uninstall_foreground_hook();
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

    /// 逻辑像素按窗口缩放换算成物理像素
    fn margin_physical(margin_logical: i32, scale: f64) -> i32 {
        ((margin_logical.max(0) as f64) * scale).round() as i32
    }

    /// 设置里的右缘留白变化：换算后立刻重排（窗口没开时忽略）。
    pub fn set_margin(app: &AppHandle, margin_logical: i32) {
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            let Some(win) = handle.get_webview_window(LABEL) else {
                return;
            };
            let scale = win.scale_factor().unwrap_or(1.0);
            RIGHT_MARGIN.store(margin_physical(margin_logical, scale), Ordering::Relaxed);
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

    /// 低频巡检：跟随任务栏位置/尺寸、自动隐藏与前台全屏应用，并把被任务栏压住的窗口抬回来。
    /// 窗口没了（属主任务栏销毁）时按设置重建。
    fn spawn_watchdog(app: AppHandle, hwnd_raw: isize) {
        std::thread::spawn(move || loop {
            std::thread::sleep(WATCHDOG_TICK);
            let current = *cell().lock().unwrap_or_else(|e| e.into_inner());
            if current != Some(hwnd_raw) {
                break;
            }
            let hwnd = HWND(hwnd_raw as *mut std::ffi::c_void);
            if !unsafe { IsWindow(hwnd).as_bool() } {
                if let Ok(mut guard) = cell().lock() {
                    if *guard == Some(hwnd_raw) {
                        *guard = None;
                    }
                }
                respawn_after_owner_loss(&app);
                break;
            }
            let tick_app = app.clone();
            let _ = tick_app.run_on_main_thread(move || unsafe {
                let _ = place(HWND(hwnd_raw as *mut std::ffi::c_void));
            });
        });
    }

    /// 任务栏歌词是否仍启用 + 当前留白（设置锁只短暂持有）
    fn taskbar_mode(app: &AppHandle) -> Option<(bool, u32)> {
        let state = app.try_state::<crate::commands::AppState>()?;
        let g = state.settings.lock().ok()?;
        Some((g.taskbar_lyrics, g.taskbar_lyrics_margin))
    }

    /// 属主任务栏被销毁（Explorer 重启）时窗口会被连带销毁：若仍启用则重建一个。
    fn respawn_after_owner_loss(app: &AppHandle) {
        if !matches!(taskbar_mode(app), Some((true, _))) {
            return;
        }
        // 等 Tauri 处理完 Destroyed、把旧窗口从管理器里移除，否则同 label 重建会失败
        for _ in 0..15 {
            if app.get_webview_window(LABEL).is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        // 等待期间用户可能已在主窗里关掉任务栏模式，别把刚关掉的窗口又建回来
        let Some((true, margin)) = taskbar_mode(app) else {
            return;
        };
        if let Err(e) = enable(app, margin as i32) {
            eprintln!("[taskbar-lyrics] 属主任务栏重启后重建窗口失败: {e}");
        }
    }

    /// 定位到任务栏右侧最小留白处（通知区左扩时避让）；任务栏隐藏或前台全屏时隐藏自己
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

        // 右缘留白是「最小距离」：通知区图标增多向左扩展时，胶囊跟着往左让；
        // 留白过大时收紧，至少给胶囊留出 MIN_WIDTH
        let margin = RIGHT_MARGIN
            .load(Ordering::Relaxed)
            .clamp(0, (taskbar_w - MIN_WIDTH - TRAY_GAP).max(0));
        let right_edge = match tray_notify_left(taskbar, &taskbar_rect) {
            Some(tray_left) => {
                (taskbar_rect.left + tray_left - TRAY_GAP).min(taskbar_rect.right - margin)
            }
            None => taskbar_rect.right - margin,
        };
        let desired = CONTENT_WIDTH.load(Ordering::Relaxed);
        let width = desired
            .clamp(MIN_WIDTH, MAX_WIDTH)
            .min(right_edge - taskbar_rect.left - TRAY_GAP);
        if width < 80 {
            return Ok(());
        }
        let height = taskbar_h - INSET * 2;
        if height <= 0 {
            return Ok(());
        }
        let x = right_edge - width;
        let y = taskbar_rect.top + INSET;

        let mut current = RECT::default();
        let _ = GetWindowRect(hwnd, &mut current);
        let visible = IsWindowVisible(hwnd).as_bool();
        let same_geometry = current.left == x
            && current.top == y
            && current.right - current.left == width
            && current.bottom - current.top == height;
        // 点任务栏/托盘图标时 Explorer 会把任务栏提到同为置顶的我们之上，
        // 窗口 IsWindowVisible 仍为 true 却被整条盖住。几何没变也要单独校正 z 序。
        let covered = taskbar_above(hwnd, taskbar);
        if visible && same_geometry {
            if covered {
                raise_above_taskbar(hwnd, taskbar)?;
            }
            return Ok(());
        }

        // 被任务栏压住时插回任务栏正上方（落在“任务栏上面那个窗口”之后，
        // 不会压住已打开的托盘菜单）；否则只改位置尺寸，不动 z 序。
        let insert_after = covered.then(|| GetWindow(taskbar, GW_HWNDPREV).ok().unwrap_or_default());
        let mut flags = SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_SHOWWINDOW;
        if insert_after.is_none() {
            flags |= SWP_NOZORDER;
        }
        SetWindowPos(
            hwnd,
            insert_after.unwrap_or_default(),
            x,
            y,
            width,
            height,
            flags,
        )
        .map_err(|e| format!("定位任务栏歌词窗口失败: {e}"))?;
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        Ok(())
    }

    /// 任务栏是否在 z 序上压着我们的窗口：从自己往上走，先遇到任务栏就是被压住。
    unsafe fn taskbar_above(hwnd: HWND, taskbar: HWND) -> bool {
        let mut cur = hwnd;
        for _ in 0..256 {
            match GetWindow(cur, GW_HWNDPREV) {
                Ok(next) if !next.is_invalid() => {
                    if next == taskbar {
                        return true;
                    }
                    cur = next;
                }
                _ => return false,
            }
        }
        false
    }

    /// 插回任务栏正上方：盖住任务栏，但保留已打开弹窗（托盘菜单等）盖在胶囊上面。
    unsafe fn raise_above_taskbar(hwnd: HWND, taskbar: HWND) -> Result<(), String> {
        let after = GetWindow(taskbar, GW_HWNDPREV).ok().unwrap_or_default();
        if after == hwnd {
            return Ok(());
        }
        SetWindowPos(
            hwnd,
            after,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        )
        .map_err(|e| format!("调整任务栏歌词层级失败: {e}"))?;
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

pub use imp::{disable, enable, set_content_width, set_margin};
