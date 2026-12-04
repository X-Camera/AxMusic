//! Tauri IPC commands.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::library::{AlbumCard, ArtistCard, LibraryDb, LibraryRoot, LibraryStats, TrackFilter, TrackRow};
use crate::listen_history::{
    AnnualReport, DailyListen, EndReason, ListenEvent, ListenHub, ListenSummary, ListenTracker,
    ListenYear, TopListenItem,
};
use crate::player::{Player, PlayerSnapshot, QueueItem, TrackInfo};
use crate::playlists::{
    FavoriteToggleResult, PlaylistAddItem, PlaylistDetail, PlaylistSummary,
};
use crate::settings::AppSettings;
use crate::{play_session, playlists, scanner, settings};

/// 音量落盘防抖：拖动滑杆每次 input 都会调 player_set_volume，
/// 引擎即时生效，settings.json 落盘 300ms 拖尾一次（避免磁盘狂写）。
pub struct VolumePersist {
    /// 最近一次已落盘的音量
    pub saved: f32,
    /// 待落盘的最新音量
    pub pending: f32,
    /// 拖尾计时线程是否在跑
    pub timer_running: bool,
}

pub struct AppState {
    /// Library working DB (`<library>/axmusic.db`). None until a library root is set.
    pub db: Mutex<Option<LibraryDb>>,
    pub player: Mutex<Player>,
    pub scanning: Mutex<bool>,
    pub settings: Mutex<AppSettings>,
    pub volume_persist: Mutex<VolumePersist>,
    /// 听歌历史（双库：有库写库内、无库写 data_root；查询汇总去重）
    pub listen: Mutex<ListenHub>,
    /// 听歌计时（切歌/退出时落库）
    pub listen_tracker: Mutex<ListenTracker>,
}

/// 记忆播放列表（队列/当前曲/进度），供退出与变更时落盘。
pub fn persist_play_session(state: &AppState) {
    if let Ok(player) = state.player.lock() {
        play_session::save_from_snapshot(&player.snapshot());
    }
}

/// 退出时把未达切歌点的当前听歌落库。
pub fn flush_listen_on_exit(state: &AppState) {
    let Ok(mut tracker) = state.listen_tracker.lock() else {
        return;
    };
    let listen_guard = state.listen.lock().ok();
    let listen_ref = listen_guard.as_ref().map(|hub| hub.writer());
    tracker.finish_current(EndReason::Exit, listen_ref);
}

/// 观察播放器快照：累计听歌时长，切歌时写事件。
/// 元数据在持 listen 锁之外解析（read_track 可能做慢 I/O）。
fn observe_listen(state: &AppState, snap: &PlayerSnapshot) {
    let track = snap.track.as_ref();
    // 是否换曲（只锁 tracker 看一眼路径）
    let need_meta = {
        let Ok(tracker) = state.listen_tracker.lock() else {
            return;
        };
        match (tracker.pending_path(), track.map(|t| t.path.as_str())) {
            (Some(cur), Some(next)) => cur != next,
            (None, Some(_)) => true,
            _ => false,
        }
    };
    let meta = if need_meta {
        let lib_guard = state.db.lock().ok();
        let lib_ref = lib_guard.as_ref().and_then(|g| g.as_ref());
        track.map(|t| crate::listen_history::resolve_meta(&t.path, &t.title, lib_ref))
    } else {
        None
    };

    let Ok(mut tracker) = state.listen_tracker.lock() else {
        return;
    };
    let listen_guard = state.listen.lock().ok();
    let listen_ref = listen_guard.as_ref().map(|hub| hub.writer());
    tracker.observe(snap, listen_ref, meta);
}

/// 手动切歌前收口当前曲（同 path 重播、repeat-one 也走这里）。
fn finish_listen(state: &AppState, reason: EndReason) {
    let Ok(mut tracker) = state.listen_tracker.lock() else {
        return;
    };
    let listen_guard = state.listen.lock().ok();
    let listen_ref = listen_guard.as_ref().map(|hub| hub.writer());
    tracker.finish_current(reason, listen_ref);
}

/// 广播播放器快照、记忆播放列表，并推进听歌计时。
fn emit_player_state(app: &AppHandle, snap: &PlayerSnapshot) {
    let _ = app.emit("player://state", snap);
    play_session::save_from_snapshot(snap);
    crate::play_ui::sync_play_ui(app, snap.status == crate::player::PlayStatus::Playing);
    if let Some(state) = app.try_state::<AppState>() {
        observe_listen(&state, snap);
    }
}

/// 托盘 / 任务栏缩略图共用的播放控制入口：与 IPC player_toggle / next / prev 同源。
pub fn control_player(app: &AppHandle, action: &str) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let Ok(mut player) = state.player.lock() else {
        return;
    };
    match action {
        "play_pause" => player.engine.play_pause(),
        "next" => {
            let _ = player.next();
        }
        "prev" => {
            let _ = player.prev();
        }
        _ => return,
    }
    let snap = player.snapshot();
    drop(player);
    emit_player_state(app, &snap);
}

fn require_db<'a>(
    state: &'a State<'_, AppState>,
) -> Result<std::sync::MutexGuard<'a, Option<LibraryDb>>, String> {
    let guard = state.db.lock().map_err(|e| e.to_string())?;
    if guard.is_none() {
        return Err("尚未初始化库目录".into());
    }
    Ok(guard)
}

fn db_ref<'a>(guard: &'a std::sync::MutexGuard<'_, Option<LibraryDb>>) -> Result<&'a LibraryDb, String> {
    guard
        .as_ref()
        .ok_or_else(|| "尚未初始化库目录".to_string())
}

#[derive(Debug, Serialize, Deserialize)]
pub struct InitLibraryRequest {
    /// "new" | "existing"
    pub mode: String,
    pub parent: Option<String>,
    pub name: Option<String>,
    pub path: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct IncludeResult {
    pub copied_to: String,
    pub track: TrackRow,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ScanResult {
    pub total: u64,
    pub added: u64,
    pub updated: u64,
    pub errors: u64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct PathsInfo {
    pub data_root: String,
    pub portable: bool,
    pub db_path: String,
    pub settings_path: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct AppInfo {
    pub name: String,
    pub version: String,
}

// ── paths / meta ──────────────────────────────────────────────────

#[tauri::command]
pub fn get_paths() -> PathsInfo {
    crate::paths::ensure_data_root();
    let app_settings = settings::load();
    let db_path = app_settings
        .library_root
        .as_deref()
        .map(|root| crate::paths::library_db_path(std::path::Path::new(root)))
        .filter(|p| p.exists());
    PathsInfo {
        data_root: crate::paths::data_root().to_string_lossy().to_string(),
        portable: crate::paths::is_portable(),
        db_path: db_path
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default(),
        settings_path: crate::settings::settings_path().to_string_lossy().to_string(),
    }
}

#[tauri::command]
pub fn get_app_info() -> AppInfo {
    AppInfo {
        name: "AxMusic".into(),
        version: env!("CARGO_PKG_VERSION").into(),
    }
}

// ── settings ──────────────────────────────────────────────────────

/// 设置页部分更新：只覆盖非 null 字段。
#[derive(Debug, Default, Deserialize)]
pub struct SettingsPatch {
    pub volume: Option<f32>,
    pub shuffle: Option<bool>,
    pub repeat: Option<crate::settings::RepeatMode>,
    pub restore_volume: Option<bool>,
    pub replaygain_mode: Option<crate::settings::ReplayGainMode>,
    pub lyrics_save_mode: Option<crate::settings::LyricsSaveMode>,
    pub lyrics_prefer: Option<crate::settings::LyricsPrefer>,
    pub lyrics_sources: Option<crate::settings::LyricsSources>,
    pub lyrics_font_scale: Option<f32>,
    pub lyrics_font: Option<crate::settings::LyricsFont>,
    pub lyrics_line_height: Option<f32>,
    pub side_lyrics_font_scale: Option<f32>,
    pub side_lyrics_font: Option<crate::settings::LyricsFont>,
    pub side_lyrics_line_height: Option<f32>,
    /// 主界面歌词区背景动效（整组覆盖）
    pub side_viz: Option<crate::settings::SideVizSettings>,
    pub songs_view: Option<crate::settings::SongsView>,
    pub close_behavior: Option<crate::settings::CloseBehavior>,
    pub theme_mode: Option<crate::settings::ThemeMode>,
    pub color_scheme: Option<crate::settings::ColorScheme>,
    /// 任务栏歌词右缘距屏幕右缘（逻辑像素）
    pub taskbar_lyrics_margin: Option<u32>,
    /// 创建歌曲快捷方式的最近目标目录
    pub shortcut_dir: Option<String>,
}

#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> Result<crate::settings::AppSettings, String> {
    let guard = state.settings.lock().map_err(|e| e.to_string())?;
    Ok(guard.clone())
}

#[tauri::command]
pub fn update_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    patch: SettingsPatch,
) -> Result<crate::settings::AppSettings, String> {
    // 锁序约定：全局只允许 settings → player 这一层嵌套方向（player_set_* 均不嵌套）
    let mut guard = state.settings.lock().map_err(|e| e.to_string())?;
    // 响度均衡要读盘重算，放到锁外再做，避免持两把全局锁做 I/O
    let mut rg_mode_changed: Option<crate::settings::ReplayGainMode> = None;
    if let Some(v) = patch.volume {
        guard.volume = v.clamp(0.0, 1.0);
    }
    if let Some(v) = patch.shuffle {
        guard.shuffle = v;
        if let Ok(mut player) = state.player.lock() {
            player.set_shuffle(v);
        }
    }
    if let Some(r) = patch.repeat {
        guard.repeat = r;
        if let Ok(mut player) = state.player.lock() {
            player.set_repeat(to_player_repeat(r));
        }
    }
    if let Some(v) = patch.restore_volume {
        guard.restore_volume = v;
    }
    if let Some(m) = patch.replaygain_mode {
        guard.replaygain_mode = m;
        rg_mode_changed = Some(m);
    }
    if let Some(m) = patch.lyrics_save_mode {
        guard.lyrics_save_mode = m;
    }
    if let Some(p) = patch.lyrics_prefer {
        guard.lyrics_prefer = p;
    }
    if let Some(s) = patch.lyrics_sources {
        // 至少保留一个源，避免搜索永远空跑
        if s.lrclib || s.netease || s.qq {
            guard.lyrics_sources = s;
        }
    }
    if let Some(v) = patch.lyrics_font_scale {
        guard.lyrics_font_scale = v.clamp(0.75, 1.5);
    }
    if let Some(f) = patch.lyrics_font {
        guard.lyrics_font = f;
    }
    if let Some(v) = patch.lyrics_line_height {
        guard.lyrics_line_height = v.clamp(1.0, 2.0);
    }
    if let Some(v) = patch.side_lyrics_font_scale {
        guard.side_lyrics_font_scale = v.clamp(0.75, 1.5);
    }
    if let Some(f) = patch.side_lyrics_font {
        guard.side_lyrics_font = f;
    }
    if let Some(v) = patch.side_lyrics_line_height {
        guard.side_lyrics_line_height = v.clamp(1.0, 2.0);
    }
    if let Some(v) = patch.side_viz {
        guard.side_viz.enabled = v.enabled;
        guard.side_viz.kind = v.kind;
        guard.side_viz.commons = v.commons.clamped();
        guard.side_viz.fluid = v.fluid.clamped();
        guard.side_viz.silk = v.silk.clamped();
        guard.side_viz.spectrum_ex = v.spectrum_ex.clamped();
        guard.side_viz.particles_ex = v.particles_ex.clamped();
        guard.side_viz.radial_ex = v.radial_ex.clamped();
    }
    if let Some(v) = patch.songs_view {
        guard.songs_view = v;
    }
    if let Some(c) = patch.close_behavior {
        guard.close_behavior = c;
    }
    if let Some(t) = patch.theme_mode {
        guard.theme_mode = t;
    }
    if let Some(c) = patch.color_scheme {
        guard.color_scheme = c;
    }
    let mut taskbar_margin: Option<u32> = None;
    if let Some(v) = patch.taskbar_lyrics_margin {
        let v = v.min(2000);
        if guard.taskbar_lyrics_margin != v {
            guard.taskbar_lyrics_margin = v;
            taskbar_margin = Some(v);
        }
    }
    if let Some(v) = patch.shortcut_dir {
        let v = v.trim();
        guard.shortcut_dir = (!v.is_empty()).then(|| v.to_string());
    }
    settings::save(&guard).map_err(|e| e.to_string())?;
    let snapshot = guard.clone();
    drop(guard);
    // 任务栏歌词开着时立刻按新留白重排（窗口不存在时内部直接忽略）
    if let Some(v) = taskbar_margin {
        crate::taskbar_lyrics::set_margin(&app, v as i32);
    }
    let _ = app.emit("settings://changed", &snapshot);

    // 锁外重算当前曲增益，并广播 player://state，让徽标立刻对准新模式
    if let Some(m) = rg_mode_changed {
        let snap = {
            let mut player = state.player.lock().map_err(|e| e.to_string())?;
            player.set_replaygain_mode(m);
            player.snapshot()
        };
        let _ = app.emit("player://state", &snap);
    }
    Ok(snapshot)
}

/// 任务栏歌词开关：窗口开/关成功后再落盘，失败不改设置。
/// 必须 async——同步命令在主线程执行，内部创建窗口会卡死事件循环。
#[tauri::command]
pub async fn taskbar_lyrics_set(
    app: AppHandle,
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<bool, String> {
    if enabled {
        let margin = state
            .settings
            .lock()
            .map(|g| g.taskbar_lyrics_margin)
            .unwrap_or(crate::settings::TASKBAR_LYRICS_MARGIN_DEFAULT);
        crate::taskbar_lyrics::enable(&app, margin as i32)?;
    } else {
        crate::taskbar_lyrics::disable(&app);
    }
    let mut guard = state.settings.lock().map_err(|e| e.to_string())?;
    if guard.taskbar_lyrics != enabled {
        guard.taskbar_lyrics = enabled;
        settings::save(&guard).map_err(|e| e.to_string())?;
        let snapshot = guard.clone();
        drop(guard);
        let _ = app.emit("settings://changed", &snapshot);
    }
    // 模式切换后的主窗口表现：进入即隐藏（任务栏按钮随之消失），退出还原正常窗口
    if let Some(w) = app.get_webview_window("main") {
        if enabled {
            let _ = w.hide();
        } else {
            let _ = w.unminimize();
            let _ = w.show();
            let _ = w.set_focus();
        }
    }
    Ok(enabled)
}

/// 任务栏歌词内容宽度（物理像素由前端按 devicePixelRatio 换算）。
#[tauri::command]
pub fn taskbar_lyrics_resize(app: AppHandle, width: i32) {
    crate::taskbar_lyrics::set_content_width(&app, width);
}

/// 在资源管理器中打开目录（设置页「打开数据目录」）。
#[tauri::command]
pub fn open_path(path: String) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer")
            .arg(&path)
            .spawn()
            .map_err(|e| e.to_string())?;
        return Ok(());
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = path;
        Err("暂不支持打开目录".into())
    }
}

/// 用系统默认浏览器打开网页（设置页「关于」仓库链接）。
#[tauri::command]
pub fn open_url(url: String) -> Result<(), String> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("仅支持打开网页链接".into());
    }
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", &url])
            .spawn()
            .map_err(|e| e.to_string())?;
        return Ok(());
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = url;
        Err("暂不支持打开链接".into())
    }
}

// ── 资源管理器右键菜单 ────────────────────────────────────────────

#[tauri::command]
pub fn shell_menu_status() -> crate::shell_menu::ShellMenuStatus {
    crate::shell_menu::status()
}

#[tauri::command]
pub fn shell_menu_register() -> Result<crate::shell_menu::ShellMenuStatus, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = crate::shell_menu::strip_extended_prefix(&exe);
    crate::shell_menu::register(&exe).map_err(|e| e.to_string())?;
    Ok(crate::shell_menu::status())
}

#[tauri::command]
pub fn shell_menu_unregister() -> Result<crate::shell_menu::ShellMenuStatus, String> {
    crate::shell_menu::unregister().map_err(|e| e.to_string())?;
    Ok(crate::shell_menu::status())
}

/// 右键「播放 / 入队」落到播放器。多选 play 在归并窗口内视为追加，避免逐文件清空队列。
pub fn apply_ctx_action(app: &AppHandle, action: crate::shell_menu::CtxAction, paths: Vec<PathBuf>) {
    use crate::shell_menu::{mark_play_burst, play_burst_active, queue_item_from_path, CtxAction};

    // 只读判断同批多选；真正落地成功后才 mark，失败不会把下一首误并成入队
    let burst = action == CtxAction::Play && play_burst_active();

    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let items: Vec<QueueItem> = paths.iter().map(|p| queue_item_from_path(p)).collect();
    if items.is_empty() {
        return;
    }
    let Ok(mut player) = state.player.lock() else {
        return;
    };
    match action {
        CtxAction::Play => {
            let applied = if burst && items.len() == 1 {
                player.enqueue(items);
                true
            } else {
                player.play_queue(items, 0).is_ok()
            };
            if applied {
                mark_play_burst();
            }
        }
        CtxAction::Enqueue => {
            player.enqueue(items);
        }
    }
    let snap = player.snapshot();
    drop(player);
    emit_player_state(app, &snap);
}

/// 关闭询问弹窗：缩到托盘 / 退出；remember=true 时记住为默认关闭行为。
#[tauri::command]
pub fn resolve_window_close(
    app: AppHandle,
    state: State<'_, AppState>,
    action: String,
    remember: bool,
) -> Result<(), String> {
    let behavior = match action.as_str() {
        "tray" => crate::settings::CloseBehavior::Tray,
        "exit" => crate::settings::CloseBehavior::Exit,
        _ => return Err("未知关闭操作".into()),
    };
    if remember {
        let mut guard = state.settings.lock().map_err(|e| e.to_string())?;
        guard.close_behavior = behavior;
        settings::save(&guard).map_err(|e| e.to_string())?;
        let snapshot = guard.clone();
        drop(guard);
        let _ = app.emit("settings://changed", &snapshot);
    }
    match behavior {
        crate::settings::CloseBehavior::Tray => {
            use tauri::Manager;
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.hide();
            }
            Ok(())
        }
        crate::settings::CloseBehavior::Exit => {
            app.exit(0);
            Ok(())
        }
        crate::settings::CloseBehavior::Ask => Ok(()),
    }
}

/// 临时关闭/恢复本窗口的 DWM 过渡动画。
/// 最大化/还原的“缩小放大”缩放动画由 DWM 异步播放，不关的话
/// 复合窗口操作即使同帧完成也照样看到动画。失败仅降级为保留动画。
#[cfg(target_os = "windows")]
fn set_window_transitions_disabled(window: &tauri::Window, disabled: bool) {
    use windows::Win32::Foundation::{BOOL, HWND};
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_TRANSITIONS_FORCEDISABLED,
    };
    let Ok(raw) = window.hwnd() else { return };
    let hwnd = HWND(raw.0 as _);
    let value = BOOL(disabled as i32);
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_TRANSITIONS_FORCEDISABLED,
            &value as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<BOOL>() as u32,
        );
    }
}

#[cfg(not(target_os = "windows"))]
fn set_window_transitions_disabled(_window: &tauri::Window, _disabled: bool) {}

/// 原位解除最大化：窗口几何完全不动（始终盖满工作区），只清状态。
/// 不能用 ShowWindow(SW_RESTORE)：它会先把窗口缩回浮动矩形，
/// 中间态被 DWM 呈现一帧 → 闪桌面。这里分三步：
/// 1. 直接清 WS_MAXIMIZE 样式位 —— 解除全屏 SetWindowPos 被钳在工作区的限制；
/// 2. 补发 WM_SIZE(SIZE_RESTORED) —— 同步 tao 内部的 MAXIMIZED 标记，
///    否则 tao 进全屏重建样式时会把 WS_MAXIMIZE 加回去（黑条 bug 的根源）；
/// 3. 把还原位置钉在当前窗口矩形 —— 退出全屏时 tao 按存档还原到工作区大小，
///    进出全程不存在小于工作区的中间态，桌面无从露出。
#[cfg(target_os = "windows")]
fn demaximize_in_place(window: &tauri::Window) -> Result<(), String> {
    use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClientRect, GetWindowLongPtrW, GetWindowRect, SendMessageW, SetWindowLongPtrW,
        SetWindowPlacement, GWL_STYLE, SIZE_RESTORED, SW_SHOWNORMAL, WINDOWPLACEMENT,
        WM_SIZE, WS_MAXIMIZE,
    };
    let hwnd = HWND(window.hwnd().map_err(|e| e.to_string())?.0 as _);
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        SetWindowLongPtrW(hwnd, GWL_STYLE, style & !(WS_MAXIMIZE.0 as isize));

        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        let (w, h) = (client.right - client.left, client.bottom - client.top);
        SendMessageW(
            hwnd,
            WM_SIZE,
            WPARAM(SIZE_RESTORED as usize),
            LPARAM(((h as isize) << 16) | ((w as isize) & 0xFFFF)),
        );

        let mut rc = RECT::default();
        let _ = GetWindowRect(hwnd, &mut rc);
        let wp = WINDOWPLACEMENT {
            length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
            showCmd: SW_SHOWNORMAL.0 as u32,
            rcNormalPosition: rc,
            ..Default::default()
        };
        let _ = SetWindowPlacement(hwnd, &wp);
    }
    Ok(())
}

#[cfg(not(target_os = "windows"))]
fn demaximize_in_place(window: &tauri::Window) -> Result<(), String> {
    window.unmaximize().map_err(|e| e.to_string())
}

/// 进真全屏。最大化窗口直接 set_fullscreen 会留任务栏黑条（tao 上游 bug：
/// 内部 MAXIMIZED 标记未清，重建样式时 WS_MAXIMIZE 被加回，窗口钳在工作区）。
/// 这里原位解除最大化（几何不动），再进全屏只是从工作区“长出”任务栏一条；
/// 全程关 DWM 过渡动画。返回进入前是否最大化，供退出时还原。
#[tauri::command]
pub fn enter_true_fullscreen(window: tauri::Window) -> Result<bool, String> {
    if window.is_fullscreen().map_err(|e| e.to_string())? {
        return Ok(false);
    }
    let was_maximized = window.is_maximized().map_err(|e| e.to_string())?;
    set_window_transitions_disabled(&window, true);
    let result = (|| -> Result<(), String> {
        if was_maximized {
            demaximize_in_place(&window)?;
        }
        window.set_fullscreen(true).map_err(|e| e.to_string())
    })();
    set_window_transitions_disabled(&window, false);
    result?;
    Ok(was_maximized)
}

/// 退真全屏；restore_maximized=true 时同帧还原最大化（同样关过渡动画）。
#[tauri::command]
pub fn exit_true_fullscreen(
    window: tauri::Window,
    restore_maximized: bool,
) -> Result<(), String> {
    if !window.is_fullscreen().map_err(|e| e.to_string())? {
        return Ok(());
    }
    set_window_transitions_disabled(&window, true);
    let result = (|| -> Result<(), String> {
        window.set_fullscreen(false).map_err(|e| e.to_string())?;
        if restore_maximized {
            window.maximize().map_err(|e| e.to_string())?;
        }
        Ok(())
    })();
    set_window_transitions_disabled(&window, false);
    result
}

// ── library ───────────────────────────────────────────────────────

#[tauri::command]
pub fn get_library_root(state: State<'_, AppState>) -> Result<Option<LibraryRoot>, String> {
    let root = state
        .settings
        .lock()
        .map_err(|e| e.to_string())?
        .library_root
        .clone();
    Ok(root.map(|path| LibraryRoot {
        id: 0,
        initialized_at: String::new(),
        path,
    }))
}

#[tauri::command]
pub fn init_library(
    state: State<'_, AppState>,
    req: InitLibraryRequest,
) -> Result<LibraryRoot, String> {
    let dir: PathBuf = match req.mode.as_str() {
        "new" => {
            let parent = PathBuf::from(req.parent.ok_or("缺少父目录")?);
            let name = req.name.ok_or("缺少文件夹名")?;
            crate::library::create_library_dir(&parent, &name).map_err(|e| e.to_string())?
        }
        "existing" => {
            let path = PathBuf::from(req.path.ok_or("缺少目录路径")?);
            if !path.is_dir() {
                return Err("所选路径不是文件夹".into());
            }
            path
        }
        other => return Err(format!("未知模式: {other}")),
    };

    // App config: remember library root in settings.json
    {
        let mut app_settings = state.settings.lock().map_err(|e| e.to_string())?;
        app_settings.library_root = Some(dir.to_string_lossy().to_string());
        settings::save(&app_settings).map_err(|e| e.to_string())?;
    }
    // 全局 library_root：歌词路径解析等无 AppState 场景使用
    crate::paths::set_library_root(Some(dir.clone()));

    // Working DB lives in the library root
    let db_path = crate::paths::library_db_path(&dir);
    // 库目录骨架（archived / Unarchived / lrc / covers / playlists / data）
    crate::paths::ensure_library_dirs(&dir).map_err(|e| e.to_string())?;
    let db = LibraryDb::open(&db_path).map_err(|e| e.to_string())?;
    let root_row = db.set_library_root(&dir).map_err(|e| e.to_string())?;
    *state.db.lock().map_err(|e| e.to_string())? = Some(db);

    // 听歌史：当前曲先收口进旧写入目标，再切库（之后写 <新库>/data/，查询仍汇总两边）
    flush_listen_on_exit(&state);
    {
        let mut hub = state.listen.lock().map_err(|e| e.to_string())?;
        if let Err(e) = hub.set_library(Some(&dir)) {
            eprintln!("[AxMusic] 听歌历史库切换失败（不影响播放）: {e}");
        }
    }

    Ok(root_row)
}

#[tauri::command]
pub fn get_tracks(
    state: State<'_, AppState>,
    filter: Option<TrackFilter>,
) -> Result<Vec<TrackRow>, String> {
    let guard = require_db(&state)?;
    let db = db_ref(&guard)?;
    db.list_tracks(&filter.unwrap_or_default())
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn get_albums(state: State<'_, AppState>) -> Result<Vec<AlbumCard>, String> {
    let guard = require_db(&state)?;
    let db = db_ref(&guard)?;
    db.list_albums().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn get_album_tracks(
    state: State<'_, AppState>,
    group_key: String,
) -> Result<Vec<TrackRow>, String> {
    let guard = require_db(&state)?;
    let db = db_ref(&guard)?;
    db.tracks_of_album(&group_key)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn get_artists(state: State<'_, AppState>) -> Result<Vec<ArtistCard>, String> {
    let guard = require_db(&state)?;
    let db = db_ref(&guard)?;
    db.list_artists().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn get_artist_albums(state: State<'_, AppState>, artist: String) -> Result<Vec<AlbumCard>, String> {
    let guard = require_db(&state)?;
    let db = db_ref(&guard)?;
    db.albums_of_artist(&artist).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn get_artist_tracks(state: State<'_, AppState>, artist: String) -> Result<Vec<TrackRow>, String> {
    let guard = require_db(&state)?;
    let db = db_ref(&guard)?;
    db.tracks_of_artist(&artist).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn get_track_count(state: State<'_, AppState>) -> Result<i64, String> {
    let guard = require_db(&state)?;
    let db = db_ref(&guard)?;
    db.track_count().map_err(|e| e.to_string())
}

/// 库统计（管理页右栏未选中曲目时展示）。
#[tauri::command]
pub fn library_stats(state: State<'_, AppState>) -> Result<LibraryStats, String> {
    let guard = require_db(&state)?;
    let db = db_ref(&guard)?;
    db.library_stats().map_err(|e| e.to_string())
}

/// 提取文件内嵌封面 → 96px JPEG data URL（按 path+mtime+size 磁盘缓存于 `<库>/covers/.thumbs/`）。
/// 无封面或解析失败返回 Ok(None)，前端显示占位图。
#[tauri::command]
pub async fn track_cover_thumb(
    state: State<'_, AppState>,
    path: String,
) -> Result<Option<String>, String> {
    // 缩略图缓存在 `<库>/covers/.thumbs/`（随库走）；无库根时只提取不缓存
    let thumbs_dir = state
        .settings
        .lock()
        .map_err(|e| e.to_string())?
        .library_root
        .clone()
        .map(|root| PathBuf::from(root).join("covers").join(".thumbs"));
    tauri::async_runtime::spawn_blocking(move || {
        cover_thumb_blocking(Path::new(&path), thumbs_dir.as_deref())
    })
    .await
    .map_err(|e| e.to_string())?
}

fn cover_thumb_blocking(path: &Path, thumbs_dir: Option<&Path>) -> Result<Option<String>, String> {
    cover_image_blocking(path, thumbs_dir, 96)
}

/// 报告用大封面（默认 640px；1024 上限）。缓存与缩略图同目录，按尺寸区分文件。
#[tauri::command]
pub async fn track_cover_image(
    state: State<'_, AppState>,
    path: String,
    max_edge: Option<u32>,
) -> Result<Option<String>, String> {
    let max_edge = max_edge.unwrap_or(640).clamp(96, 1024);
    let thumbs_dir = state
        .settings
        .lock()
        .map_err(|e| e.to_string())?
        .library_root
        .clone()
        .map(|root| PathBuf::from(root).join("covers").join(".thumbs"));
    tauri::async_runtime::spawn_blocking(move || {
        cover_image_blocking(Path::new(&path), thumbs_dir.as_deref(), max_edge)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 年度报告临时补图：按专辑/歌手名多源搜索最匹配图片，返回 640px JPEG data URL。
/// 只读写临时缓存，不写数据库、不改音频文件；找不到返回 None。
#[tauri::command]
pub async fn annual_image_lookup(
    kind: String,
    album: Option<String>,
    artist: Option<String>,
    title: Option<String>,
) -> Result<Option<String>, String> {
    let kind = kind.trim().to_ascii_lowercase();
    if kind != "cover" && kind != "artist" {
        return Err("未知图片类型".into());
    }
    let album = album.unwrap_or_default();
    let artist = artist.unwrap_or_default();
    let title = title.unwrap_or_default();
    tauri::async_runtime::spawn_blocking(move || {
        annual_image_lookup_blocking(&kind, &album, &artist, &title)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn annual_image_lookup_blocking(
    kind: &str,
    album: &str,
    artist: &str,
    title: &str,
) -> Result<Option<String>, String> {
    use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
    if album.trim().is_empty() && artist.trim().is_empty() && title.trim().is_empty() {
        return Ok(None);
    }
    let cache_dir = std::env::temp_dir().join("axmusic").join("annual-art");
    let cache_path = cache_dir.join(format!(
        "{kind}-{}.jpg",
        annual_image_cache_key(kind, album, artist, title)
    ));
    let bytes = match std::fs::read(&cache_path) {
        Ok(b) if !b.is_empty() => b,
        _ => {
            let fetched = if kind == "artist" {
                crate::scraper::annual_art::artist_image(artist)
            } else {
                crate::scraper::annual_art::cover_image(album, artist, title)
            };
            let Some(raw) = fetched else { return Ok(None) };
            let Some(jpg) = jpeg_thumb(&raw, 640) else {
                return Ok(None);
            };
            std::fs::create_dir_all(&cache_dir).ok();
            crate::paths::write_atomic(&cache_path, &jpg).ok();
            jpg
        }
    };
    Ok(Some(format!(
        "data:image/jpeg;base64,{}",
        B64.encode(bytes)
    )))
}

fn annual_image_cache_key(kind: &str, album: &str, artist: &str, title: &str) -> String {
    use std::hash::{Hash as _, Hasher as _};
    // 有专辑名时只认专辑（同专辑多首共用一次补图）；没有专辑才退回曲名
    let (album_key, title_key) = if album.trim().is_empty() {
        (String::new(), crate::text_norm::title_match_key(title))
    } else {
        (crate::text_norm::match_key(album), String::new())
    };
    let mut h = std::collections::hash_map::DefaultHasher::new();
    format!(
        "{}|{}|{}|{}",
        kind,
        album_key,
        crate::text_norm::match_key(artist),
        title_key
    )
    .hash(&mut h);
    format!("{:016x}", h.finish())
}

fn jpeg_thumb(bytes: &[u8], max_edge: u32) -> Option<Vec<u8>> {
    let img = image::load_from_memory(bytes).ok()?;
    let thumb = img.thumbnail(max_edge, max_edge);
    let mut buf = std::io::Cursor::new(Vec::new());
    thumb
        .write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(
            &mut buf, 85,
        ))
        .ok()?;
    Some(buf.into_inner())
}

/// 保存前端生成的 PNG（年度报告导出）：只接受 .png 路径，避免变成任意文件写入口。
#[tauri::command]
pub async fn save_png_file(path: String, data: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || -> Result<String, String> {
        use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
        let p = PathBuf::from(&path);
        let is_png = p
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("png"))
            .unwrap_or(false);
        if !is_png {
            return Err("只支持保存 PNG 图片".into());
        }
        let bytes = B64
            .decode(data.as_bytes())
            .map_err(|_| "图片数据无效".to_string())?;
        if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Err("图片数据不是有效的 PNG".into());
        }
        if let Some(parent) = p.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {e}"))?;
            }
        }
        std::fs::write(&p, bytes).map_err(|e| format!("写入失败: {e}"))?;
        Ok(p.to_string_lossy().to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Larger cover for the now-playing page (cached beside thumbs at 640px).
fn cover_image_blocking(
    path: &Path,
    thumbs_dir: Option<&Path>,
    max_edge: u32,
) -> Result<Option<String>, String> {
    use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
    use lofty::file::TaggedFileExt as _;
    use lofty::picture::PictureType;
    use lofty::probe::Probe;

    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let key = {
        use std::hash::{Hash as _, Hasher as _};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        format!("{}|{}|{}|{}", path.to_string_lossy(), mtime, meta.len(), max_edge)
            .hash(&mut h);
        format!("{:016x}", h.finish())
    };

    let cache_path = thumbs_dir.map(|dir| dir.join(format!("{key}.jpg")));
    if let Some(dir) = thumbs_dir {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }

    let cached = cache_path.as_ref().and_then(|p| std::fs::read(p).ok());
    let bytes = match cached {
        Some(b) => b,
        None => {
            let tagged = Probe::open(path)
                .and_then(|p| p.read())
                .map_err(|e| e.to_string())?;
            let Some(tag) = tagged.primary_tag().or_else(|| tagged.first_tag()) else {
                return Ok(None);
            };
            let pic = tag
                .pictures()
                .iter()
                .find(|p| p.pic_type() == PictureType::CoverFront)
                .or_else(|| tag.pictures().first());
            let Some(pic) = pic else { return Ok(None) };

            // webp/gif 等未启用格式解码失败 → 占位图（已知限制）
            let Some(b) = jpeg_thumb(pic.data(), max_edge) else {
                return Ok(None);
            };
            if let Some(p) = &cache_path {
                // 原子写：截断的缓存缩略图会被长期复用（裂图）
                crate::paths::write_atomic(p, &b).ok();
            }
            b
        }
    };

    Ok(Some(format!("data:image/jpeg;base64,{}", B64.encode(bytes))))
}

/// 正在播放页元数据：标签 + 大图封面 + 内嵌/外挂歌词。
#[tauri::command]
pub async fn track_media_info(path: String) -> Result<serde_json::Value, String> {
    let thumbs_dir = state_thumbs_dir_hint();
    tauri::async_runtime::spawn_blocking(move || {
        let p = Path::new(&path);
        let (title, artist, album, album_artist, year) = {
            use lofty::file::TaggedFileExt as _;
            use lofty::prelude::{Accessor, ItemKey};
            use lofty::probe::Probe;
            let tagged = Probe::open(p).and_then(|x| x.read()).map_err(|e| e.to_string())?;
            let tag = tagged.primary_tag().or_else(|| tagged.first_tag());
            match tag {
                Some(tag) => {
                    let get = |k: ItemKey| {
                        tag.get_string(k).map(|s| s.to_string()).unwrap_or_default()
                    };
                    (
                        tag.title().map(|s| s.to_string()).unwrap_or_default(),
                        tag.artist().map(|s| s.to_string()).unwrap_or_default(),
                        tag.album().map(|s| s.to_string()).unwrap_or_default(),
                        get(ItemKey::AlbumArtist),
                        tag.date().map(|d| d.year.to_string()).unwrap_or_default(),
                    )
                }
                None => (
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                ),
            }
        };
        let filename = p
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| path.clone());
        let cover = cover_image_blocking(p, thumbs_dir.as_deref(), 640)?;
        let embedded = crate::lyrics::read_embedded(p).ok().flatten();
        let artist_opt = if artist.is_empty() { None } else { Some(artist.as_str()) };
        let title_opt = if title.is_empty() { None } else { Some(title.as_str()) };
        let sidecar = crate::lyrics::read_sidecar(p, artist_opt, title_opt)
            .ok()
            .filter(|s| !s.trim().is_empty());
        Ok(serde_json::json!({
            "path": path,
            "filename": filename,
            "title": title,
            "artist": artist,
            "album": album,
            "album_artist": album_artist,
            "year": year,
            "has_lyrics": embedded.is_some(),
            "cover_data": cover,
            "embedded": embedded,
            "sidecar": sidecar,
        }))
    })
    .await
    .map_err(|e| e.to_string())?
}

fn state_thumbs_dir_hint() -> Option<PathBuf> {
    // 正在播放可能播库外文件：不依赖 AppState，缓存到临时目录即可。
    Some(std::env::temp_dir().join("axmusic").join("covers"))
}

/// Incremental scan. Progress events: `scan://progress`, `scan://done`.
#[tauri::command]
pub async fn refresh_scan(app: AppHandle, state: State<'_, AppState>) -> Result<ScanResult, String> {
    let root = state
        .settings
        .lock()
        .map_err(|e| e.to_string())?
        .library_root
        .clone()
        .ok_or("尚未初始化库目录")?;

    {
        let mut flag = state.scanning.lock().map_err(|e| e.to_string())?;
        if *flag {
            return Err("扫描已在进行中".into());
        }
        *flag = true;
    }

    let root_path = PathBuf::from(&root);
    let db_path = crate::paths::library_db_path(&root_path);
    let result = std::thread::spawn({
        let app = app.clone();
        move || -> anyhow::Result<ScanResult> {
            let db = LibraryDb::open(&db_path)?;
            let stats = scanner::scan_library(&db, &root_path, |p| {
                let _ = app.emit(
                    "scan://progress",
                    serde_json::json!({
                        "scanned": p.scanned,
                        "totalFiles": p.total_files,
                        "added": p.added,
                        "updated": p.updated,
                        "errors": p.errors,
                        "current": p.current,
                    }),
                );
            })?;
            Ok(ScanResult {
                total: stats.total,
                added: stats.added,
                updated: stats.updated,
                errors: stats.errors,
            })
        }
    })
    .join()
    .map_err(|_| "扫描线程异常结束".to_string())?;

    {
        let mut flag = state.scanning.lock().map_err(|e| e.to_string())?;
        *flag = false;
    }

    match result {
        Ok(r) => {
            let _ = app.emit("scan://done", &r);
            Ok(r)
        }
        Err(e) => Err(format!("{e:#}")),
    }
}

/// Whether a file path already lives inside the library root.
/// 纳入库管理 is for 库外 files only (playback side).
#[tauri::command]
pub fn is_in_library(state: State<'_, AppState>, path: String) -> Result<bool, String> {
    let root = state
        .settings
        .lock()
        .map_err(|e| e.to_string())?
        .library_root
        .clone();
    let Some(root) = root else {
        return Ok(false);
    };
    // 组件级比较：字符串前缀会把 `D:\Music` 误判进 `D:\Music2`
    Ok(crate::paths::path_under_root(&path, &root))
}

/// 纳入库管理：copy file into library (lossless-archive template) + register.
#[tauri::command]
pub fn include_in_library(
    state: State<'_, AppState>,
    path: String,
) -> Result<IncludeResult, String> {
    let src = PathBuf::from(&path);
    if !src.is_file() {
        return Err("文件不存在".into());
    }

    // settings 先取先放：不持锁做磁盘 IO，也不与 db 锁嵌套
    let root = state
        .settings
        .lock()
        .map_err(|e| e.to_string())?
        .library_root
        .clone()
        .ok_or("尚未初始化库目录")?;
    let root = PathBuf::from(root);

    /// 登记一行进 tracks 表（唯一持 db 锁的地方，纯 SQL 无 IO）
    fn register(state: &State<'_, AppState>, row: &TrackRow, path: &Path) -> Result<(), String> {
        let meta = std::fs::metadata(path).ok();
        let file_size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let mtime = meta
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let db = state.db.lock().map_err(|e| e.to_string())?;
        let db = db.as_ref().ok_or("尚未初始化库目录")?;
        db.upsert_track(row, file_size, mtime).map_err(|e| e.to_string())
    }

    // Same-file shortcut：已在库内 → 仅重新登记
    if crate::paths::path_under_root(&src.to_string_lossy(), &root.to_string_lossy()) {
        let mut row = scanner::read_track(&src).map_err(|e| e.to_string())?;
        row.path = src.to_string_lossy().to_string();
        register(&state, &row, &src)?;
        return Ok(IncludeResult {
            copied_to: row.path.clone(),
            track: row,
        });
    }

    let mut row = scanner::read_track(&src).map_err(|e| e.to_string())?;
    let dest = build_library_dest(&root, &row, &src);

    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    if dest.exists() {
        return Err(format!(
            "目标已存在，未覆盖: {}",
            dest.display()
        ));
    }
    std::fs::copy(&src, &dest).map_err(|e| format!("复制失败: {e}"))?;

    row.path = dest.to_string_lossy().to_string();
    row.filename = dest
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    register(&state, &row, &dest)?;

    Ok(IncludeResult {
        copied_to: row.path.clone(),
        track: row,
    })
}

/// 归档目标：`archived/{artist}/{artist} - {title}{version}.{ext}`（见 docs/歌曲归档.md）
fn build_library_dest(root: &Path, row: &TrackRow, src: &Path) -> PathBuf {
    let title = if row.title.trim().is_empty() {
        src.file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default()
    } else {
        row.title.clone()
    };
    // 用源文件名提取版本括号；标题空时 expected_* 内部也会回退主名
    crate::archive::expected_song_path_from(root, &row.artist, &title, src)
}

// ── player ────────────────────────────────────────────────────────

#[tauri::command]
pub fn get_player_state(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<PlayerSnapshot, String> {
    let mut player = state.player.lock().map_err(|e| e.to_string())?;
    // auto-advance tick
    let advanced = player.tick();
    let snap = player.snapshot();
    drop(player);
    // 自然播完：先按 natural 收口（repeat-one 同 path 也要拆成两次听歌）
    if advanced.is_some() {
        finish_listen(&state, EndReason::Natural);
        play_session::save_from_snapshot(&snap);
    }
    observe_listen(&state, &snap);
    // 播完停住等场景托盘/任务栏文案跟上（内部状态没变时是无操作）
    crate::play_ui::sync_play_ui(&app, snap.status == crate::player::PlayStatus::Playing);
    Ok(snap)
}

/// 歌词区背景动效订阅开关：开 = 回调侧开始分接 PCM、viz 线程开始推 `viz://spectrum`；
/// 关 = 全链路静默（CPU 归零）。
#[tauri::command]
pub fn viz_set_active(state: State<'_, AppState>, active: bool) -> Result<(), String> {
    let player = state.player.lock().map_err(|e| e.to_string())?;
    player.engine.set_viz_active(active);
    Ok(())
}

#[tauri::command]
pub fn play_file(
    app: AppHandle,
    state: State<'_, AppState>,
    path: String,
) -> Result<PlayerSnapshot, String> {
    finish_listen(&state, EndReason::Skip);
    let mut player = state.player.lock().map_err(|e| e.to_string())?;
    let info = player
        .play_path(Path::new(&path))
        .map_err(|e| e.to_string())?;
    let mut snap = player.snapshot();
    // 以本次点击为准（worker 打开解码前 snapshot 可能仍指向上一首）
    snap.track = Some(info);
    snap.status = crate::player::PlayStatus::Playing;
    drop(player);
    emit_player_state(&app, &snap);
    Ok(snap)
}

#[tauri::command]
pub fn play_queue(
    app: AppHandle,
    state: State<'_, AppState>,
    items: Vec<QueueItem>,
    start: usize,
) -> Result<PlayerSnapshot, String> {
    finish_listen(&state, EndReason::Skip);
    let mut player = state.player.lock().map_err(|e| e.to_string())?;
    let info = player
        .play_queue(items, start)
        .map_err(|e| e.to_string())?;
    let mut snap = player.snapshot();
    // 以本次点击为准，避免界面显示新歌、出声还是上一首
    snap.track = Some(info);
    snap.status = crate::player::PlayStatus::Playing;
    drop(player);
    emit_player_state(&app, &snap);
    Ok(snap)
}

/// 追加到当前播放队列（排队等播放，不替换当前队列、不打断正在播的曲目）。
/// 同 path 已在队列中的跳过，避免重复添加。
#[tauri::command]
pub fn player_enqueue(
    app: AppHandle,
    state: State<'_, AppState>,
    items: Vec<QueueItem>,
) -> Result<PlayerSnapshot, String> {
    let mut player = state.player.lock().map_err(|e| e.to_string())?;
    player.enqueue(items);
    let snap = player.snapshot();
    emit_player_state(&app, &snap);
    Ok(snap)
}

/// 移出播放队列第 index 首。移的是当前曲：有下一首则续播，否则停。
#[tauri::command]
pub fn player_remove_at(
    app: AppHandle,
    state: State<'_, AppState>,
    index: usize,
) -> Result<PlayerSnapshot, String> {
    let mut player = state.player.lock().map_err(|e| e.to_string())?;
    player.remove_at(index).map_err(|e| e.to_string())?;
    let snap = player.snapshot();
    emit_player_state(&app, &snap);
    Ok(snap)
}

#[tauri::command]
pub fn player_play(app: AppHandle, state: State<'_, AppState>) -> Result<PlayerSnapshot, String> {
    let mut player = state.player.lock().map_err(|e| e.to_string())?;
    player.engine.play_inner();
    let snap = player.snapshot();
    emit_player_state(&app, &snap);
    Ok(snap)
}

#[tauri::command]
pub fn player_pause(app: AppHandle, state: State<'_, AppState>) -> Result<PlayerSnapshot, String> {
    let mut player = state.player.lock().map_err(|e| e.to_string())?;
    player.engine.pause_inner();
    let snap = player.snapshot();
    emit_player_state(&app, &snap);
    Ok(snap)
}

#[tauri::command]
pub fn player_toggle(app: AppHandle, state: State<'_, AppState>) -> Result<PlayerSnapshot, String> {
    let mut player = state.player.lock().map_err(|e| e.to_string())?;
    player.engine.play_pause();
    let snap = player.snapshot();
    emit_player_state(&app, &snap);
    Ok(snap)
}

#[tauri::command]
pub fn player_next(app: AppHandle, state: State<'_, AppState>) -> Result<PlayerSnapshot, String> {
    finish_listen(&state, EndReason::Skip);
    let mut player = state.player.lock().map_err(|e| e.to_string())?;
    let _ = player.next().map_err(|e| e.to_string())?;
    let snap = player.snapshot();
    drop(player);
    emit_player_state(&app, &snap);
    Ok(snap)
}

#[tauri::command]
pub fn player_prev(app: AppHandle, state: State<'_, AppState>) -> Result<PlayerSnapshot, String> {
    finish_listen(&state, EndReason::Skip);
    let mut player = state.player.lock().map_err(|e| e.to_string())?;
    let _ = player.prev().map_err(|e| e.to_string())?;
    let snap = player.snapshot();
    drop(player);
    emit_player_state(&app, &snap);
    Ok(snap)
}

#[tauri::command]
pub fn player_seek(
    app: AppHandle,
    state: State<'_, AppState>,
    ms: u64,
) -> Result<PlayerSnapshot, String> {
    let mut player = state.player.lock().map_err(|e| e.to_string())?;
    player.engine.seek_to(ms).map_err(|e| e.to_string())?;
    let snap = player.snapshot();
    emit_player_state(&app, &snap);
    Ok(snap)
}

#[tauri::command]
pub fn player_set_volume(
    app: AppHandle,
    state: State<'_, AppState>,
    volume: f32,
) -> Result<PlayerSnapshot, String> {
    let v = volume.clamp(0.0, 1.0);
    // 锁序约定：不嵌套持锁——player 用毕即放，再碰 settings，杜绝锁序反转
    let snap = {
        let mut player = state.player.lock().map_err(|e| e.to_string())?;
        player.engine.set_volume_f32(v);
        player.snapshot()
    };
    let _ = app.emit("player://state", &snap);

    // 落盘降噪：300ms 拖尾防抖（拖滑杆期间每次 input 都会调进来）
    {
        let mut vp = state.volume_persist.lock().map_err(|e| e.to_string())?;
        vp.pending = v;
        if !vp.timer_running {
            vp.timer_running = true;
            let app2 = app.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(300));
                let state = app2.state::<AppState>();
                let v = {
                    let Ok(mut vp) = state.volume_persist.lock() else {
                        return;
                    };
                    vp.timer_running = false;
                    if (vp.pending - vp.saved).abs() <= f32::EPSILON {
                        return;
                    }
                    vp.saved = vp.pending;
                    vp.pending
                };
                let Ok(mut s) = state.settings.lock() else {
                    return;
                };
                s.volume = v;
                match settings::save(&s) {
                    Ok(()) => {
                        let snapshot = s.clone();
                        drop(s);
                        let _ = app2.emit("settings://changed", &snapshot);
                    }
                    Err(e) => eprintln!("[AxMusic] 音量落盘失败: {e}"),
                }
            });
        }
    }
    Ok(snap)
}

/// settings::RepeatMode → player::RepeatMode
fn to_player_repeat(r: crate::settings::RepeatMode) -> crate::player::RepeatMode {
    match r {
        crate::settings::RepeatMode::Off => crate::player::RepeatMode::Off,
        crate::settings::RepeatMode::All => crate::player::RepeatMode::All,
        crate::settings::RepeatMode::One => crate::player::RepeatMode::One,
    }
}

/// 切换随机播放，同时写入 settings.json
#[tauri::command]
pub fn player_set_shuffle(
    app: AppHandle,
    state: State<'_, AppState>,
    shuffle: bool,
) -> Result<PlayerSnapshot, String> {
    let snap = {
        let mut player = state.player.lock().map_err(|e| e.to_string())?;
        player.set_shuffle(shuffle);
        player.snapshot()
    };
    let _ = app.emit("player://state", &snap);
    {
        let mut s = state.settings.lock().map_err(|e| e.to_string())?;
        s.shuffle = shuffle;
        let _ = settings::save(&s);
        let snapshot = s.clone();
        drop(s);
        let _ = app.emit("settings://changed", &snapshot);
    }
    Ok(snap)
}

/// 切换循环模式（关 / 列表 / 单曲），同时写入 settings.json
#[tauri::command]
pub fn player_set_repeat(
    app: AppHandle,
    state: State<'_, AppState>,
    repeat: crate::settings::RepeatMode,
) -> Result<PlayerSnapshot, String> {
    let snap = {
        let mut player = state.player.lock().map_err(|e| e.to_string())?;
        player.set_repeat(to_player_repeat(repeat));
        player.snapshot()
    };
    let _ = app.emit("player://state", &snap);
    {
        let mut s = state.settings.lock().map_err(|e| e.to_string())?;
        s.repeat = repeat;
        let _ = settings::save(&s);
        let snapshot = s.clone();
        drop(s);
        let _ = app.emit("settings://changed", &snapshot);
    }
    Ok(snap)
}

// ── browse helpers ────────────────────────────────────────────────

/// 文件夹浏览：子目录项
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FolderDir {
    pub name: String,
    pub path: String,
}

/// 文件夹浏览：音频文件（含简要标签，供列表/歌单）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FolderFile {
    pub path: String,
    pub name: String,
    pub title: String,
    pub artist: String,
    pub duration_ms: u64,
}

/// 单层目录列表（树节点展开 + 右侧文件）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FolderListing {
    pub path: String,
    pub parent: Option<String>,
    pub dirs: Vec<FolderDir>,
    pub files: Vec<FolderFile>,
}

/// 递归列音频时的上限，避免超大目录卡 IPC
const FOLDER_RECURSIVE_LIMIT: usize = 5000;

fn is_skipped_dir_name(name: &str) -> bool {
    name.starts_with('$')
        || name.eq_ignore_ascii_case("System Volume Information")
        || name.eq_ignore_ascii_case("Config.Msi")
        || name == ".git"
        || name == "node_modules"
}

fn path_to_string(p: &Path) -> String {
    p.to_string_lossy().to_string()
}

fn is_audio_path(p: &Path) -> bool {
    p.extension()
        .and_then(|x| x.to_str())
        .map(|s| scanner::AUDIO_EXTS.contains(&s.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// 列表用快速项：只读文件名，不打开音频（大目录必须如此）。
fn folder_file_fast(p: &Path) -> FolderFile {
    let name = p
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let title = p
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| name.clone());
    FolderFile {
        path: path_to_string(p),
        name,
        title,
        artist: String::new(),
        duration_ms: 0,
    }
}

fn list_audio_files_in_dir(dir: &Path) -> Vec<FolderFile> {
    list_audio_files_in_dir_limited(dir, usize::MAX)
}

/// 收集目录一层音频；`limit` 到达即停，避免超大目录全量 stat/分配
fn list_audio_files_in_dir_limited(dir: &Path, limit: usize) -> Vec<FolderFile> {
    let mut files = Vec::new();
    if limit == 0 {
        return files;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return files;
    };
    let mut entries: Vec<_> = rd.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        if files.len() >= limit {
            break;
        }
        let p = e.path();
        if p.is_file() && is_audio_path(&p) {
            files.push(folder_file_fast(&p));
        }
    }
    files
}

/// 拖放解析上限：避免超大文件夹拖进来时标签读取卡住 IPC
const DROP_RESOLVE_LIMIT: usize = 500;
/// 超过该数量跳过标签补全（文件名当标题），保证响应
const DROP_META_LIMIT: usize = 200;

/// 系统拖放入口：把文件/文件夹路径解析成可播放条目。
/// 文件夹只取本层音频（不递归子目录）；同 path 去重，保持拖放顺序。
#[tauri::command]
pub async fn resolve_drop_paths(paths: Vec<String>) -> Result<Vec<FolderFile>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        use std::collections::HashSet;

        let mut files: Vec<FolderFile> = Vec::new();
        // Windows 路径不区分大小写，去重 key 归一化（原始 f.path 保留展示）
        let mut seen: HashSet<String> = HashSet::new();
        for path in &paths {
            if files.len() >= DROP_RESOLVE_LIMIT {
                break;
            }
            let p = PathBuf::from(path);
            let remaining = DROP_RESOLVE_LIMIT.saturating_sub(files.len());
            let collected = if p.is_dir() {
                list_audio_files_in_dir_limited(&p, remaining)
            } else if p.is_file() && is_audio_path(&p) {
                vec![folder_file_fast(&p)]
            } else {
                Vec::new()
            };
            for f in collected {
                if seen.insert(f.path.to_lowercase()) {
                    files.push(f);
                }
            }
        }
        if files.is_empty() {
            return Ok(files);
        }
        // 标题/时长补全（有缓存；过大集合跳过，文件名兜底）
        if files.len() <= DROP_META_LIMIT {
            let meta_paths: Vec<String> = files.iter().map(|f| f.path.clone()).collect();
            match crate::folder_meta::read_and_cache(&meta_paths) {
                Ok(metas) => {
                    let map: std::collections::HashMap<String, crate::folder_meta::FolderMeta> =
                        metas.into_iter().map(|m| (m.path.clone(), m)).collect();
                    for f in &mut files {
                        if let Some(m) = map.get(&f.path) {
                            if !m.title.is_empty() {
                                f.title = m.title.clone();
                            }
                            f.artist = m.artist.clone();
                            f.duration_ms = m.duration_ms;
                        }
                    }
                }
                Err(e) => eprintln!("[AxMusic] 拖放标签补全跳过: {e}"),
            }
        }
        Ok(files)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn list_dirs_in_dir(dir: &Path) -> Vec<FolderDir> {
    let mut dirs = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return dirs;
    };
    let mut entries: Vec<_> = rd.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let p = e.path();
        if !p.is_dir() {
            continue;
        }
        let name = e.file_name().to_string_lossy().to_string();
        if is_skipped_dir_name(&name) {
            continue;
        }
        dirs.push(FolderDir {
            name,
            path: path_to_string(&p),
        });
    }
    dirs
}

fn list_dir_tree_sync(path: String, with_files: bool) -> Result<FolderListing, String> {
    let dir = PathBuf::from(&path);
    if !dir.is_dir() {
        return Err("不是文件夹".into());
    }
    Ok(FolderListing {
        path: path_to_string(&dir),
        parent: dir.parent().map(path_to_string),
        dirs: list_dirs_in_dir(&dir),
        files: if with_files {
            list_audio_files_in_dir(&dir)
        } else {
            Vec::new()
        },
    })
}

/// Fallback browse: list audio files in a folder (any path). Used by placeholder/album open.
#[tauri::command]
pub async fn list_dir_audio(path: String) -> Result<Vec<TrackInfo>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let dir = PathBuf::from(path);
        if !dir.is_dir() {
            return Err("不是文件夹".into());
        }
        Ok(list_audio_files_in_dir(&dir)
            .into_iter()
            .map(|f| TrackInfo {
                path: f.path,
                title: f.title,
                duration_ms: f.duration_ms,
                sample_rate: 0,
                channels: 2,
            })
            .collect())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 单层目录：子文件夹 + 本层音频（列表不读标签，大目录不卡）。
/// `with_files=false` 仅供树展开（只要子目录）。
#[tauri::command]
pub async fn list_dir_tree(path: String, with_files: bool) -> Result<FolderListing, String> {
    tauri::async_runtime::spawn_blocking(move || list_dir_tree_sync(path, with_files))
        .await
        .map_err(|e| e.to_string())?
}

/// 批量查标签缓存（仅 mtime/size 仍有效的项）。
#[tauri::command]
pub async fn folder_meta_lookup(paths: Vec<String>) -> Result<Vec<crate::folder_meta::FolderMeta>, String> {
    tauri::async_runtime::spawn_blocking(move || crate::folder_meta::lookup(&paths).map_err(|e| e.to_string()))
        .await
        .map_err(|e| e.to_string())?
}

/// 批量读标签并写入缓存（有效缓存直接复用）。
#[tauri::command]
pub async fn folder_meta_read(paths: Vec<String>) -> Result<Vec<crate::folder_meta::FolderMeta>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::folder_meta::read_and_cache(&paths).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 递归收集目录下全部音频（按路径排序，带上限，不读标签）。
#[tauri::command]
pub async fn list_dir_audio_recursive(path: String) -> Result<Vec<FolderFile>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let dir = PathBuf::from(&path);
        if !dir.is_dir() {
            return Err("不是文件夹".into());
        }
        let mut files = Vec::new();
        for entry in walkdir::WalkDir::new(&dir)
            .follow_links(false)
            .into_iter()
            .filter_map(|e| e.ok())
        {
            if !entry.file_type().is_file() {
                continue;
            }
            let p = entry.path();
            if !is_audio_path(p) {
                continue;
            }
            let skipped = entry.path().components().any(|c| match c {
                std::path::Component::Normal(s) => is_skipped_dir_name(&s.to_string_lossy()),
                _ => false,
            });
            if skipped {
                continue;
            }
            files.push(folder_file_fast(p));
            if files.len() >= FOLDER_RECURSIVE_LIMIT {
                break;
            }
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(files)
    })
    .await
    .map_err(|e| e.to_string())?
}


// ── lyrics (LRCLIB + 网易云 + QQ音乐) ─────────────────────────────

use crate::lyrics::{self, LyricsCandidate, LyricsContent};

/// 歌词子窗口冷启动目标：路径/曲名不进 URL（历史/崩溃转储可见），
/// 主窗口创建前写入，子窗口挂载后取走。
static PENDING_LYRICS_TARGET: Mutex<Option<serde_json::Value>> = Mutex::new(None);

#[tauri::command]
pub fn set_pending_lyrics_target(target: serde_json::Value) {
    if let Ok(mut g) = PENDING_LYRICS_TARGET.lock() {
        *g = Some(target);
    }
}

#[tauri::command]
pub fn take_pending_lyrics_target() -> Option<serde_json::Value> {
    PENDING_LYRICS_TARGET.lock().ok().and_then(|mut g| g.take())
}

/// 歌词操作目标：库内 `track_id`（再查 path）或直接 `path`（满窗播放的库外文件）。
/// 库外返回 `(None, path)`，不碰 DB。
/// 只接受音频扩展名的真实文件路径，拒绝 `..` 穿越与非音频目标。
fn resolve_lyrics_target(
    state: &State<'_, AppState>,
    track_id: Option<i64>,
    path: Option<String>,
) -> Result<(Option<i64>, PathBuf), String> {
    if let Some(id) = track_id.filter(|&id| id > 0) {
        let guard = require_db(state)?;
        let db = db_ref(&guard)?;
        let row = db
            .get_track_by_id(id)
            .map_err(|e| e.to_string())?
            .ok_or("曲目不存在")?;
        let p = PathBuf::from(&row.path);
        if !is_audio_path(&p) {
            return Err("曲目路径不是音频文件".into());
        }
        return Ok((Some(id), p));
    }
    let p = path
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or("缺少曲目路径")?;
    let p = PathBuf::from(&p);
    // 拒绝 `..`/`.` 段，避免 IPC 传入穿越路径把 .lrc 写到任意目录
    if p.components().any(|c| {
        matches!(
            c,
            std::path::Component::ParentDir | std::path::Component::CurDir
        )
    }) {
        return Err("曲目路径不合法".into());
    }
    if !is_audio_path(&p) {
        return Err("曲目路径不是音频文件".into());
    }
    if !p.is_file() {
        return Err("文件不存在".into());
    }
    Ok((None, p))
}

/// 解析歌词目标的 artist/title（用于规范化命名查找）。
/// 库内查 DB；库外返回 (None, None)。
fn resolve_lyrics_meta(
    state: &State<'_, AppState>,
    track_id: Option<i64>,
) -> (Option<String>, Option<String>) {
    let Some(id) = track_id.filter(|&id| id > 0) else {
        return (None, None);
    };
    let Ok(guard) = state.db.lock() else {
        return (None, None);
    };
    let Some(db) = guard.as_ref() else {
        return (None, None);
    };
    let Ok(Some(row)) = db.get_track_by_id(id) else {
        return (None, None);
    };
    (
        Some(row.artist).filter(|s| !s.is_empty()),
        Some(row.title).filter(|s| !s.is_empty()),
    )
}

/// 按绝对路径查库内曲目；无库/未入库返回 null（满窗搜索歌词前解析 id）。
#[tauri::command]
pub fn get_track_by_path(
    state: State<'_, AppState>,
    path: String,
) -> Result<Option<TrackRow>, String> {
    let Ok(guard) = state.db.lock() else {
        return Ok(None);
    };
    let Some(db) = guard.as_ref() else {
        return Ok(None);
    };
    db.get_track_by_path(&path).map_err(|e| e.to_string())
}

/// Fan out a lyrics search to ALL sources concurrently.
/// Returns immediately; each source pushes its batch via `lyrics://batch`
/// ({searchId, trackId, source, items}) and a final `lyrics://done` ({searchId, trackId})
/// fires when all sources have reported. `search_id` 由前端生成用于过滤过期批次
/// （库外文件 trackId 恒为 0，不能靠它区分窗口/搜索）。库外文件 trackId 恒为 0。
#[tauri::command]
pub async fn lyrics_search(
    app: AppHandle,
    state: State<'_, AppState>,
    search_id: i64,
    track_id: Option<i64>,
    path: Option<String>,
    artist: Option<String>,
    title: Option<String>,
) -> Result<(), String> {
    let (tid, _path) = resolve_lyrics_target(&state, track_id, path)?;
    let event_id = tid.unwrap_or(0);

    let (db_title, db_artist, db_album) = if let Some(id) = tid {
        let guard = require_db(&state)?;
        let db = db_ref(&guard)?;
        let track = db
            .get_track_by_id(id)
            .map_err(|e| e.to_string())?
            .ok_or("曲目不存在")?;
        (track.title, track.artist, track.album)
    } else {
        (String::new(), String::new(), String::new())
    };

    // 前端搜索面板允许用户改歌手/歌名；传入非空值时覆盖文件标签值
    let title = title
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or(db_title);
    let artist = artist
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or(db_artist);
    let album = db_album;
    if title.is_empty() && artist.is_empty() {
        return Err("歌手和歌名至少填一个".into());
    }
    let track_id = event_id;
    let enabled = {
        let guard = state.settings.lock().map_err(|e| e.to_string())?;
        guard.lyrics_sources.clone()
    };

    std::thread::spawn(move || {
        use std::sync::mpsc;
        let (tx, rx) = mpsc::channel::<(&'static str, Result<Vec<LyricsCandidate>, String>)>();
        let mut in_flight = 0usize;

        macro_rules! spawn_source {
            ($name:expr, $call:expr) => {{
                let tx = tx.clone();
                let (t, a, al) = (title.clone(), artist.clone(), album.clone());
                std::thread::spawn(move || {
                    let r = $call(&t, &a, &al).map_err(|e| e.to_string());
                    let _ = tx.send(($name, r));
                });
                in_flight += 1;
            }};
        }

        if enabled.lrclib {
            spawn_source!(lyrics::SOURCE_LRCLIB, lyrics::lrclib::search);
        }
        if enabled.netease {
            spawn_source!(lyrics::SOURCE_NETEASE, lyrics::netease::search);
        }
        if enabled.qq {
            spawn_source!(lyrics::SOURCE_QQ, lyrics::qqmusic::search);
        }
        drop(tx);

        for _ in 0..in_flight {
            if let Ok((source, result)) = rx.recv() {
                match result {
                    Ok(items) => {
                        let _ = app.emit(
                            "lyrics://batch",
                            serde_json::json!({
                                "searchId": search_id,
                                "trackId": track_id,
                                "source": source,
                                "items": items,
                            }),
                        );
                    }
                    Err(e) => {
                        let _ = app.emit(
                            "lyrics://batch",
                            serde_json::json!({
                                "searchId": search_id,
                                "trackId": track_id,
                                "source": source,
                                "items": [],
                                "error": e,
                            }),
                        );
                    }
                }
            }
        }
        let _ = app.emit(
            "lyrics://done",
            serde_json::json!({ "searchId": search_id, "trackId": track_id }),
        );
    });

    Ok(())
}

/// Fetch full lyrics text for a candidate (source-prefixed id).
#[tauri::command]
pub async fn lyrics_fetch(id: String) -> Result<LyricsContent, String> {
    tauri::async_runtime::spawn_blocking(move || lyrics::fetch(&id).map_err(|e| e.to_string()))
        .await
        .map_err(|e| e.to_string())?
}

/// Re-read one track's file state into DB (shared by lyrics/tag write ops).
/// 磁盘 IO（lofty 解析 + metadata）在 db 锁外做，锁内只有一条 upsert。
fn rescan_track_row(state: &State<'_, AppState>, path: &Path) {
    let scanned = scanner::read_track(path).ok().map(|mut row| {
        let meta = std::fs::metadata(path).ok();
        let file_size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let mtime = meta
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        row.path = path.to_string_lossy().to_string();
        (row, file_size, mtime)
    });
    let Some((row, file_size, mtime)) = scanned else {
        return;
    };
    if let Ok(guard) = state.db.lock() {
        if let Some(db) = guard.as_ref() {
            let _ = db.upsert_track(&row, file_size, mtime);
        }
    }
}

/// Save lyrics for a track. mode: "sidecar"（默认，外挂 .lrc）| "embed"（内嵌到标签）.
/// 库外文件只写文件，不入库。
#[tauri::command]
pub async fn lyrics_save(
    app: AppHandle,
    state: State<'_, AppState>,
    track_id: Option<i64>,
    path: Option<String>,
    lrc_id: String,
    mode: String,
) -> Result<String, String> {
    let (tid, path_buf) = resolve_lyrics_target(&state, track_id, path)?;

    let content = lyrics_fetch(lrc_id).await?;
    let text = lyrics::best_text(&content)
        .ok_or("该候选没有歌词内容")?
        .to_string();

    let desc = if mode == "embed" {
        crate::tagger::write_track(
            &path_buf,
            &[crate::scraper::FieldChange {
                field: "lyrics".into(),
                old: String::new(),
                new: text,
            }],
            None,
            "",
            "",
        )
        .map_err(|e| e.to_string())?;
        "已内嵌到文件标签".to_string()
    } else {
        // 用户显式保存候选 = 替换更好的歌词，允许覆盖已有 .lrc
        let (a, t) = resolve_lyrics_meta(&state, track_id);
        let dest = lyrics::write_sidecar(
            &path_buf,
            &text,
            true,
            a.as_deref(),
            t.as_deref(),
        )
        .map_err(|e| e.to_string())?;
        format!("已写入外挂歌词 {}", dest.display())
    };

    if let Some(id) = tid {
        rescan_track_row(&state, &path_buf);
        let _ = app.emit("library://changed", id);
    }
    emit_lyrics_saved(&app, tid, &path_buf);
    Ok(desc)
}

/// 歌词写入成功后广播（主窗口歌词格/管理表/满窗据此刷新）。
/// 由 Rust 发出比子窗口 JS emit 可靠——保存后立刻关窗也不丢事件。
fn emit_lyrics_saved(app: &AppHandle, tid: Option<i64>, path: &Path) {
    let _ = app.emit(
        "lyrics://saved",
        serde_json::json!({
            "id": tid.unwrap_or(0),
            "path": path.to_string_lossy(),
            "title": "",
            "artist": "",
            "filename": "",
        }),
    );
}

/// Export embedded lyrics → sidecar .lrc（内嵌转外挂）.
#[tauri::command]
pub fn lyrics_export_sidecar(
    app: AppHandle,
    state: State<'_, AppState>,
    track_id: Option<i64>,
    path: Option<String>,
    overwrite: bool,
) -> Result<String, String> {
    let (tid, path_buf) = resolve_lyrics_target(&state, track_id, path)?;
    let text = lyrics::read_embedded(&path_buf)
        .map_err(|e| e.to_string())?
        .ok_or("文件里没有内嵌歌词")?;
    let (a, t) = resolve_lyrics_meta(&state, track_id);
    let dest = lyrics::write_sidecar(&path_buf, &text, overwrite, a.as_deref(), t.as_deref())
        .map_err(|e| e.to_string())?;
    if let Some(id) = tid {
        rescan_track_row(&state, &path_buf);
        let _ = app.emit("library://changed", id);
    }
    emit_lyrics_saved(&app, tid, &path_buf);
    Ok(format!("已导出到 {}", dest.display()))
}

/// Embed sidecar .lrc → file tag（外挂转内嵌）.
#[tauri::command]
pub fn lyrics_embed_sidecar(
    app: AppHandle,
    state: State<'_, AppState>,
    track_id: Option<i64>,
    path: Option<String>,
) -> Result<String, String> {
    let (tid, path_buf) = resolve_lyrics_target(&state, track_id, path)?;
    let (a, t) = resolve_lyrics_meta(&state, track_id);
    let text = lyrics::read_sidecar(&path_buf, a.as_deref(), t.as_deref())
        .map_err(|e| e.to_string())?;

    crate::tagger::write_track(
        &path_buf,
        &[crate::scraper::FieldChange {
            field: "lyrics".into(),
            old: String::new(),
            new: text,
        }],
        None,
        "",
        "",
    )
    .map_err(|e| e.to_string())?;

    if let Some(id) = tid {
        rescan_track_row(&state, &path_buf);
        let _ = app.emit("library://changed", id);
    }
    emit_lyrics_saved(&app, tid, &path_buf);
    Ok("已内嵌到文件标签（外挂 .lrc 保留未删）".into())
}

/// 批量「标准化内嵌歌词」结果。
#[derive(Debug, Default, Serialize)]
pub struct LyricsEmbedBatchResult {
    /// 实际处理的曲目数（去重后仍存在于库中的）
    pub total: usize,
    /// 原先没有内嵌 → 从外挂 .lrc 新写入
    pub embedded: usize,
    /// 已有内嵌但格式不规范（换行/时间戳/键名等）→ 按规范重写
    pub rewritten: usize,
    /// 已有内嵌且已规范，跳过
    pub skipped_standard: usize,
    /// 已规范但纯文本无时间轴（车机可能不显示），且没有可升级的同步外挂
    pub skipped_plain: usize,
    /// 既无内嵌也无外挂
    pub skipped_no_source: usize,
    /// 歌词源为空
    pub skipped_empty: usize,
    pub failed: usize,
    /// 失败明细（最多 20 条）
    pub errors: Vec<String>,
}

fn push_embed_error(errors: &mut Vec<String>, path: &Path, msg: &str) {
    if errors.len() < 20 {
        let name = path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| path.to_string_lossy().to_string());
        errors.push(format!("{name}：{msg}"));
    }
}

/// 批量把所选曲目的内嵌歌词标准化写入（管理页多选 →「转内嵌」）。
/// 逐首检查现状：已规范跳过；不规范把现有歌词按规范重写（清掉旧键、统一
/// LF/时间戳/键名，MP3 写 USLT）；没有内嵌但有外挂 .lrc 的写入内嵌。
/// 外挂 .lrc 保留不删；写后回读校验，校验不过记失败（不再盲标 has_lyrics）。
/// 写文件在独立线程 + 独立 DB 连接中完成（不占主锁），逐批发
/// `lyrics://embed-progress` { done, total }；全部结束后发一次 `lyrics://saved`
/// 让管理表/歌词视图刷新（不逐首广播，避免事件风暴）。
#[tauri::command]
pub async fn lyrics_embed_sidecar_batch(
    app: AppHandle,
    state: State<'_, AppState>,
    track_ids: Vec<i64>,
) -> Result<LyricsEmbedBatchResult, String> {
    let root = require_library_root(&state)?;
    // 锁内只取目标（路径/歌手/歌名），磁盘 IO 全部放到锁外
    let targets: Vec<(i64, String, String, String)> = {
        let guard = require_db(&state)?;
        let db = db_ref(&guard)?;
        let mut seen = std::collections::HashSet::new();
        let mut v = Vec::new();
        for id in track_ids {
            if id <= 0 || !seen.insert(id) {
                continue;
            }
            let Ok(Some(row)) = db.get_track_by_id(id) else {
                continue;
            };
            if !is_audio_path(Path::new(&row.path)) {
                continue;
            }
            v.push((id, row.path, row.artist, row.title));
        }
        v
    };
    if targets.is_empty() {
        return Err("所选曲目没有可内嵌的目标".into());
    }

    let total = targets.len();
    let db_path = crate::paths::library_db_path(Path::new(&root));
    let app_bg = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || -> LyricsEmbedBatchResult {
        // 独立连接：批量写标签期间不长时间占住主 DB 锁（WAL 并发 + busy_timeout）
        let db = LibraryDb::open(&db_path).ok();
        let mut out = LyricsEmbedBatchResult {
            total,
            ..Default::default()
        };
        for (i, (id, path, artist, title)) in targets.into_iter().enumerate() {
            let p = PathBuf::from(&path);
            let a = (!artist.is_empty()).then_some(artist.as_str());
            let t = (!title.is_empty()).then_some(title.as_str());

            let embedded = lyrics::embedded_lyrics(&p).ok().flatten();
            let sidecar = if lyrics::lrc_exists(&p, a, t) {
                match lyrics::read_sidecar(&p, a, t) {
                    Ok(s) if s.trim().is_empty() => None,
                    Ok(s) => Some(s),
                    Err(e) => {
                        out.failed += 1;
                        push_embed_error(&mut out.errors, &p, &format!("{e:#}"));
                        continue;
                    }
                }
            } else {
                None
            };

            // 选写入源：内嵌优先；内嵌是纯文本而外挂带时间戳时用外挂升级
            let source = match &embedded {
                Some(em) => {
                    let embedded_synced = lyrics::lrc_has_timestamps(&em.text);
                    let sidecar_synced =
                        sidecar.as_deref().filter(|s| lyrics::lrc_has_timestamps(s));
                    // 已规范且没有「纯文本换同步」的升级机会 → 跳过
                    if em.standard && (embedded_synced || sidecar_synced.is_none()) {
                        if embedded_synced {
                            out.skipped_standard += 1;
                        } else {
                            out.skipped_plain += 1;
                        }
                        continue;
                    }
                    match sidecar_synced {
                        Some(s) if !embedded_synced => s.to_string(),
                        _ => em.text.clone(),
                    }
                }
                None => match &sidecar {
                    Some(s) => s.clone(),
                    None => {
                        out.skipped_no_source += 1;
                        continue;
                    }
                },
            };

            let text = lyrics::normalize_lrc(&source);
            if text.trim().is_empty() {
                out.skipped_empty += 1;
                continue;
            }
            match crate::tagger::write_track(
                &p,
                &[crate::scraper::FieldChange {
                    field: "lyrics".into(),
                    old: String::new(),
                    new: text.clone(),
                }],
                None,
                "",
                "",
            ) {
                Ok(()) => {
                    // 回读校验：防止再次出现「标记成功但文件里没有」的假成功
                    let verified = lyrics::read_embedded(&p)
                        .ok()
                        .flatten()
                        .map(|written| written == text)
                        .unwrap_or(false);
                    if !verified {
                        out.failed += 1;
                        push_embed_error(&mut out.errors, &p, "写后校验失败：回读不到刚写入的歌词");
                        continue;
                    }
                    if embedded.is_some() {
                        out.rewritten += 1;
                    } else {
                        out.embedded += 1;
                    }
                    if let Some(db) = db.as_ref() {
                        let meta = std::fs::metadata(&p).ok();
                        let size = meta.as_ref().map(|m| m.len() as i64).unwrap_or(0);
                        let mtime = meta
                            .and_then(|m| m.modified().ok())
                            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                            .map(|d| d.as_secs() as i64)
                            .unwrap_or(0);
                        let _ = db.mark_lyrics_embedded(id, size, mtime);
                    }
                }
                Err(e) => {
                    out.failed += 1;
                    push_embed_error(&mut out.errors, &p, &format!("{e:#}"));
                }
            }
            let done = i + 1;
            if done % 5 == 0 || done == total {
                let _ = app_bg.emit(
                    "lyrics://embed-progress",
                    serde_json::json!({ "done": done, "total": total }),
                );
            }
        }
        out
    })
    .await
    .map_err(|e| format!("内嵌任务异常结束: {e}"))?;

    // 一次刷新所有歌词视图（管理表 / 满窗 / 迷你条）
    let _ = app.emit(
        "lyrics://saved",
        serde_json::json!({ "id": 0, "path": "", "title": "", "artist": "", "filename": "" }),
    );
    Ok(result)
}

/// 批量创建歌曲快捷方式结果。
#[derive(Debug, Serialize)]
pub struct ShortcutBatchResult {
    pub dir: String,
    pub created: usize,
    /// 已存在指向同一歌曲的快捷方式，跳过
    pub skipped: usize,
    pub failed: usize,
    /// 失败明细（最多 20 条）
    pub errors: Vec<String>,
}

/// 批量创建歌曲快捷方式（.lnk）到指定目录（管理页多选 →「快捷方式」）。
/// 只写几百字节的快捷方式文件，不读取/复制音频内容；目标为绝对路径（NAS/UNC 也可）。
/// 已存在指向同一歌曲的快捷方式跳过；同名不同歌曲自动加序号，不覆盖已有文件。
#[tauri::command]
pub async fn create_track_shortcuts(
    state: State<'_, AppState>,
    track_ids: Vec<i64>,
    target_dir: String,
) -> Result<ShortcutBatchResult, String> {
    let dir = PathBuf::from(target_dir.trim());
    if !dir.is_dir() {
        return Err("目标目录不存在，请重新选择".into());
    }
    // 锁内只取目标（路径/描述），创建文件在锁外
    let items: Vec<crate::shortcuts::ShortcutItem> = {
        let guard = require_db(&state)?;
        let db = db_ref(&guard)?;
        let mut seen = std::collections::HashSet::new();
        let mut v = Vec::new();
        for id in track_ids {
            if id <= 0 || !seen.insert(id) {
                continue;
            }
            let Ok(Some(row)) = db.get_track_by_id(id) else {
                continue;
            };
            let path = PathBuf::from(&row.path);
            if !is_audio_path(&path) {
                continue;
            }
            let base = path
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            let artist = row.artist.trim();
            let title = row.title.trim();
            let description = match (artist.is_empty(), title.is_empty()) {
                (true, true) => base.clone(),
                (true, false) => title.to_string(),
                (false, true) => artist.to_string(),
                (false, false) => format!("{artist} - {title}"),
            };
            v.push(crate::shortcuts::ShortcutItem {
                target: path,
                base,
                description,
            });
        }
        v
    };
    if items.is_empty() {
        return Err("所选曲目没有可创建快捷方式的目标".into());
    }
    let dir_bg = dir.clone();
    let outcome = tauri::async_runtime::spawn_blocking(move || {
        crate::shortcuts::create_many(&dir_bg, &items)
    })
    .await
    .map_err(|e| format!("创建快捷方式任务异常结束: {e}"))??;
    Ok(ShortcutBatchResult {
        dir: dir.to_string_lossy().to_string(),
        created: outcome.created,
        skipped: outcome.skipped,
        failed: outcome.failed,
        errors: outcome.errors,
    })
}

/// Read current lyrics for preview: embedded first, else sidecar.
#[tauri::command]
pub fn lyrics_current(
    state: State<'_, AppState>,
    track_id: Option<i64>,
    path: Option<String>,
) -> Result<serde_json::Value, String> {
    let (_tid, path_buf) = resolve_lyrics_target(&state, track_id, path)?;
    let (a, t) = resolve_lyrics_meta(&state, track_id);
    let embedded = lyrics::read_embedded(&path_buf).ok().flatten();
    let sidecar = lyrics::read_sidecar(&path_buf, a.as_deref(), t.as_deref()).ok();
    Ok(serde_json::json!({
        "embedded": embedded,
        "sidecar": sidecar,
    }))
}

// ── archive (归档状态) ──────────────────────────────────────────────

/// 批量检查归档状态。返回 map: track_id → ArchiveStatus。
/// **归档要求仅已关联 catalog 的曲目**（未关联恒为 ok）；
/// 繁体提示 `trad_chars` 与关联无关，所有曲目都查。
#[tauri::command]
pub fn archive_check_batch(
    state: State<'_, AppState>,
    track_ids: Vec<i64>,
) -> Result<std::collections::HashMap<i64, crate::archive::ArchiveStatus>, String> {
    use std::collections::HashMap;
    let root = require_library_root(&state)?;
    let root = PathBuf::from(root);
    let guard = state.db.lock().map_err(|e| e.to_string())?;
    let db = db_ref(&guard)?;
    let mut map = HashMap::new();
    for id in track_ids {
        let Ok(Some(row)) = db.get_track_by_id(id) else { continue };
        map.insert(id, crate::archive::check_track(&root, &row));
    }
    Ok(map)
}

/// 歌曲路径变更后：改 DB + 改歌单 + 按新路径重扫。
fn apply_song_path_change(
    state: &State<'_, AppState>,
    app: &AppHandle,
    root: &Path,
    track_id: i64,
    old_path: &Path,
    new_song_path: &str,
) -> Result<(), String> {
    let new_path = PathBuf::from(new_song_path);
    if path_eq_str(old_path, &new_path) {
        return Ok(());
    }
    let filename = new_path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    {
        let guard = state.db.lock().map_err(|e| e.to_string())?;
        let db = db_ref(&guard)?;
        db.update_track_path(track_id, new_song_path, &filename)
            .map_err(|e| e.to_string())?;
    }
    let _ = crate::playlists::rewrite_path_in_playlists(root, old_path, &new_path);
    // 播放队列/当前曲同步改写（worker 本地队列一并），否则上一首/下一首打在旧路径上
    if let Ok(player) = state.player.lock() {
        player.rewrite_queue_path(&old_path.to_string_lossy(), new_song_path);
    }
    persist_play_session(state);
    rescan_track_row(state, &new_path);
    let _ = app.emit("library://changed", track_id);
    Ok(())
}

fn path_eq_str(a: &Path, b: &Path) -> bool {
    a.to_string_lossy()
        .eq_ignore_ascii_case(&b.to_string_lossy())
}

// ── 队列失效条目兜底找回（播放线程调用） ────────────────────────────

/// 自愈专用 DB 连接缓存（按库路径）：播放线程只读查表，
/// 不碰 state.db / state.player 全局锁，杜绝锁序纠缠。
static HEAL_DB: Mutex<Option<(String, LibraryDb)>> = Mutex::new(None);

/// 播放队列失效条目的兜底找回：文件被归档/移动后，按 歌手/歌名/时长/原文件名
/// 在工作库里找仍存活的新路径；命中则顺手改写歌单里的旧条目并返回新路径。
/// 找不到（无库/无匹配）返回 None —— 播放侧跳过该曲并标失效，播放不依赖库。
pub fn heal_queue_item(item: &QueueItem) -> Option<String> {
    let root = crate::paths::library_root()?;
    let db_path = crate::paths::library_db_path(&root);
    let key = db_path.to_string_lossy().to_string();
    let mut guard = HEAL_DB.lock().ok()?;
    if guard.as_ref().map(|(k, _)| *k != key).unwrap_or(true) {
        *guard = Some((key, LibraryDb::open(&db_path).ok()?));
    }
    let db = &guard.as_ref()?.1;
    let hit = db
        .find_track_for_playlist_rematch(&item.path, &item.artist, &item.title, item.duration_ms)
        .ok()
        .flatten()
        .filter(|t| Path::new(&t.path).is_file())?;
    let new_path = hit.path;
    // 歌单条目一并改写（best-effort）：下次打开歌单不再显示缺失
    let _ = crate::playlists::rewrite_path_in_playlists(
        &root,
        Path::new(&item.path),
        Path::new(&new_path),
    );
    Some(new_path)
}

/// 只修一条归档意见：kind = song_location | song_name | song_strip_version | lyrics_location | lyrics_name | trad_chars。
/// trad_chars = 标签字段写回简体 + 文件名/歌词名就地转简体。
#[tauri::command]
pub fn archive_normalize_issue(
    app: AppHandle,
    state: State<'_, AppState>,
    track_id: i64,
    kind: String,
) -> Result<String, String> {
    let root = require_library_root(&state)?;
    let root = PathBuf::from(root);
    let row = {
        let guard = state.db.lock().map_err(|e| e.to_string())?;
        let db = db_ref(&guard)?;
        db.get_track_by_id(track_id)
            .map_err(|e| e.to_string())?
            .ok_or("曲目不存在")?
    };
    let old_path = PathBuf::from(&row.path);
    let result =
        crate::archive::normalize_issue(&root, &row, &kind).map_err(|e| e.to_string())?;

    if let Some(song_path) = result.song_path.as_deref() {
        apply_song_path_change(&state, &app, &root, track_id, &old_path, song_path)?;
    } else {
        // 仅歌词变化：按原路径重扫 has_lrc
        rescan_track_row(&state, &old_path);
        let _ = app.emit("library://changed", track_id);
    }
    if let Some(lrc) = result.lrc_path.as_deref() {
        emit_lyrics_saved(&app, Some(track_id), Path::new(lrc));
    }
    Ok(result.message)
}

/// 规范化单曲归档：歌曲 → `archived/{歌手}/`，歌词 → `lrc/`（含版本括号）。
/// 更新 tracks.path 并改写歌单相对路径。
#[tauri::command]
pub fn archive_normalize(
    app: AppHandle,
    state: State<'_, AppState>,
    track_id: i64,
) -> Result<String, String> {
    let root = require_library_root(&state)?;
    let root = PathBuf::from(root);
    let row = {
        let guard = state.db.lock().map_err(|e| e.to_string())?;
        let db = db_ref(&guard)?;
        db.get_track_by_id(track_id)
            .map_err(|e| e.to_string())?
            .ok_or("曲目不存在")?
    };
    let old_path = PathBuf::from(&row.path);
    let result = crate::archive::normalize_track(&root, &row).map_err(|e| e.to_string())?;
    apply_song_path_change(&state, &app, &root, track_id, &old_path, &result.song_path)?;
    if let Some(lrc) = result.lrc_path.as_deref() {
        emit_lyrics_saved(&app, Some(track_id), Path::new(lrc));
    }
    Ok(result.message)
}

/// 切换歌手级「按专辑归档」开关：同歌手（简繁/大小写/标点等价）全部曲目一起切换，
/// 只改归档目标路径规则（多一层 `{年份} - {专辑}`），不移动磁盘文件；之后由「整理」移动。
#[tauri::command]
pub fn archive_set_by_album(
    app: AppHandle,
    state: State<'_, AppState>,
    track_id: i64,
    by_album: bool,
) -> Result<(), String> {
    {
        let guard = state.db.lock().map_err(|e| e.to_string())?;
        let db = db_ref(&guard)?;
        db.set_archive_by_album(track_id, by_album)
            .map_err(|e| e.to_string())?;
    }
    let _ = app.emit("library://changed", track_id);
    Ok(())
}

/// 库根杂项扫描：白名单外的直接子项（见 docs/歌曲归档.md）。
#[tauri::command]
pub fn library_root_scan(state: State<'_, AppState>) -> Result<crate::archive::LibraryRootScan, String> {
    let root = require_library_root(&state)?;
    crate::archive::scan_library_root(Path::new(&root)).map_err(|e| e.to_string())
}

/// 库根杂项整理：全部挪进 `Unarchived/`（重名失败保留）。
#[tauri::command]
pub fn library_root_organize(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<crate::archive::OrganizeResult, String> {
    let root = require_library_root(&state)?;
    let result = crate::archive::organize_library_root(Path::new(&root)).map_err(|e| e.to_string())?;
    let _ = app.emit("library://changed", ());
    Ok(result)
}

/// 识别其他 AxMusic 库并生成对比预览（管理页「导入其他库」）。
/// 识别失败返回 Err（不是 AxMusic 库 / 与当前库相同 / 打不开数据库）。
/// 重 IO（全量对比 + 逐文件 stat）：`command(async)` 移出主线程；独立 DB 连接，不占 state.db 锁。
#[tauri::command(async)]
pub fn library_import_preview(
    state: State<'_, AppState>,
    path: String,
) -> Result<crate::import::ImportPreview, String> {
    let current = require_library_root(&state)?;
    let db_path = crate::paths::library_db_path(Path::new(&current));
    let db = LibraryDb::open(&db_path).map_err(|e| format!("{e:#}"))?;
    // 短锁查两边去重口径（与导入一致）
    let listen = state.listen.lock().map_err(|e| e.to_string())?;
    crate::import::preview(Path::new(&path), Path::new(&current), &db, &*listen)
        .map_err(|e| format!("{e:#}"))
}

/// 按勾选范围执行导入。默认全不选；catalog 导入后会自动字段匹配未刮削曲目。
/// 与 refresh_scan 共用 `state.scanning` 互斥（导入会大量写库/拷文件，不能与扫描并发）。
#[tauri::command(async)]
pub fn library_import_run(
    app: AppHandle,
    state: State<'_, AppState>,
    path: String,
    selection: crate::import::ImportSelection,
) -> Result<crate::import::ImportResult, String> {
    let current = require_library_root(&state)?;
    {
        let mut flag = state.scanning.lock().map_err(|e| e.to_string())?;
        if *flag {
            return Err("扫描/导入已在进行中".into());
        }
        *flag = true;
    }
    let result = (|| -> Result<crate::import::ImportResult, String> {
        // 重 IO + 大量写库：独立连接，不长期持有 state.db 锁
        let db_path = crate::paths::library_db_path(Path::new(&current));
        let db = LibraryDb::open(&db_path).map_err(|e| format!("{e:#}"))?;

        // 听歌史：短锁合并（任一库已有即跳过），避免整场导入堵住播放落库
        let mut listen_added = 0i64;
        let mut listen_skipped = 0i64;
        let mut listen_errors: Vec<String> = Vec::new();
        if selection.listen {
            match crate::import::merge_listen_history(
                &*state.listen.lock().map_err(|e| e.to_string())?,
                Path::new(&path),
            ) {
                Ok((added, skipped)) => {
                    listen_added = added;
                    listen_skipped = skipped;
                }
                Err(e) => listen_errors.push(format!("听歌记录合并失败: {e:#}")),
            }
        }

        let mut rest = crate::import::run(
            Path::new(&path),
            Path::new(&current),
            &db,
            &selection,
        )
        .map_err(|e| format!("{e:#}"))?;
        rest.listen_added = listen_added;
        rest.listen_skipped = listen_skipped;
        rest.errors.append(&mut listen_errors);
        Ok(rest)
    })();
    {
        let mut flag = state.scanning.lock().map_err(|e| e.to_string())?;
        *flag = false;
    }
    // 无论成败都广播：中途失败时封面/catalog 可能已提交部分变更
    let _ = app.emit("library://changed", ());
    result
}

// ���� scrape (MusicBrainz / Cover Art Archive) ������������������������������������������

use crate::scraper::{
    self, ApplyPlan, CatalogTrackDraft, FieldChange, ScrapeCandidate, TrackAlbum, TrackPlan,
};

/// 专辑刮削搜索：四源（MB / iTunes / 网易云 / QQ）并发。
/// 立即返回；各源结果经 `scrape://batch`（{searchId, source, items, error?}）流式推送，
/// 全部结束后发 `scrape://done`（{searchId}）。`search_id` 由前端生成用于过滤过期批次。
#[tauri::command]
pub async fn scrape_search_album(
    app: AppHandle,
    search_id: i64,
    album: String,
    artist: String,
) -> Result<(), String> {
    scrape_search_fanout(app, search_id, "album", album, artist);
    Ok(())
}

/// 单曲刮削搜索：同上，按曲名。
#[tauri::command]
pub async fn scrape_search_track(
    app: AppHandle,
    search_id: i64,
    title: String,
    artist: String,
) -> Result<(), String> {
    scrape_search_fanout(app, search_id, "track", title, artist);
    Ok(())
}

/// 单曲所属专辑列表（挑专辑用）。MB 可能多条（原专/单曲/精选…），其它源通常一条。
#[tauri::command]
pub async fn scrape_track_albums(
    source: String,
    track_id: String,
) -> Result<Vec<TrackAlbum>, String> {
    // 阻塞网络调用放工作线程，避免卡 UI
    tauri::async_runtime::spawn_blocking(move || {
        scraper::fetch_track_albums_by_source(&source, &track_id).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

fn scrape_search_fanout(
    app: AppHandle,
    search_id: i64,
    mode: &'static str,
    query: String,
    artist: String,
) {
    std::thread::spawn(move || {
        use std::sync::mpsc;
        let (tx, rx) = mpsc::channel::<(&'static str, Result<Vec<ScrapeCandidate>, String>)>();
        let mut in_flight = 0usize;

        macro_rules! spawn_source {
            ($name:expr, $call:expr) => {{
                let tx = tx.clone();
                let (q, a) = (query.clone(), artist.clone());
                std::thread::spawn(move || {
                    let r = $call(&q, &a).map_err(|e| e.to_string());
                    let _ = tx.send(($name, r));
                });
                in_flight += 1;
            }};
        }

        if mode == "album" {
            spawn_source!(scraper::SRC_MB, scraper::search_releases);
            spawn_source!(scraper::SRC_ITUNES, scraper::itunes::search_albums);
            spawn_source!(scraper::SRC_NETEASE, scraper::netease::search_albums);
            spawn_source!(scraper::SRC_QQ, scraper::qqmusic::search_albums);
        } else {
            spawn_source!(scraper::SRC_MB, scraper::search_recordings);
            spawn_source!(scraper::SRC_ITUNES, scraper::itunes::search_tracks);
            spawn_source!(scraper::SRC_NETEASE, scraper::netease::search_tracks);
            spawn_source!(scraper::SRC_QQ, scraper::qqmusic::search_tracks);
        }
        drop(tx);

        for _ in 0..in_flight {
            if let Ok((source, result)) = rx.recv() {
                match result {
                    Ok(items) => {
                        let _ = app.emit(
                            "scrape://batch",
                            serde_json::json!({
                                "searchId": search_id,
                                "source": source,
                                "items": items,
                            }),
                        );
                    }
                    Err(e) => {
                        let _ = app.emit(
                            "scrape://batch",
                            serde_json::json!({
                                "searchId": search_id,
                                "source": source,
                                "items": [],
                                "error": e,
                            }),
                        );
                    }
                }
            }
        }
        let _ = app.emit("scrape://done", serde_json::json!({ "searchId": search_id }));
    });
}

/// Build field-diff plan: local track_ids vs chosen release/recording.
/// `source` = 候选来源（musicbrainz/itunes/netease/qq）；`release_mbid` 为该源原始 id。
/// `mode` = "album" | "track"；`force_track_no` = 用户手动指定的专辑轨号（自动匹配失败兜底）。
#[tauri::command]
pub async fn scrape_build_plan(
    state: State<'_, AppState>,
    source: String,
    release_mbid: String,
    track_ids: Vec<i64>,
    mode: String,
    force_track_no: Option<i64>,
) -> Result<ApplyPlan, String> {
    let mut locals = Vec::new();
    {
        let mut guard = state.db.lock().map_err(|e| e.to_string())?;
        let Some(db) = guard.as_mut() else {
            return Err("尚未初始化库目录".into());
        };
        for id in &track_ids {
            if let Some(t) = db.get_track_by_id(*id).map_err(|e| e.to_string())? {
                locals.push(t);
            }
        }
    }

        // blocking network on purpose (rate-limited)
    tauri::async_runtime::spawn_blocking(move || {
        build_plan_inner(source, release_mbid, locals, mode, force_track_no).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

fn build_plan_inner(
    source: String,
    release_mbid: String,
    locals: Vec<TrackRow>,
    mode: String,
    force_track_no: Option<i64>,
) -> anyhow::Result<ApplyPlan> {
    use crate::scraper::fetch_release_by_source;

    fn field(field: &str, old: &str, new: &str) -> FieldChange {
        FieldChange {
            field: field.into(),
            old: old.into(),
            new: new.into(),
        }
    }

    let mut unmatched = Vec::new();
    let mut tracks_plans = Vec::new();
    let is_mb = source == scraper::SRC_MB;

    if mode == "track" {
        let rec = scraper::fetch_track_by_source(&source, &release_mbid)?;
        for t in locals {
            let mut changes = vec![
                field("title", &t.title, &rec.title),
                field("artist", &t.artist, &rec.artist),
            ];
            // 空值不进计划：FieldChange 空值 = 删除语义，云端无值时不能提议清空标签
            if !rec.album.trim().is_empty() {
                changes.push(field("album", &t.album, &rec.album));
            }
            if !rec.year.trim().is_empty() {
                changes.push(field("year", &t.year, &rec.year));
            }
            // MBID 只认 MusicBrainz 来源；其它源的 id 不写进 MB 字段
            if is_mb {
                changes.push(field("musicbrainz_recording", "", &rec.id));
            }
            tracks_plans.push(TrackPlan {
                track_id: t.id,
                path: t.path.clone(),
                display: t.title.clone(),
                matched_title: rec.title.clone(),
                changes,
            });
        }
        return Ok(ApplyPlan {
            candidate_id: rec.id.clone(),
            release_id: rec.id.clone(),
            source,
            candidate_label: format!("{} — {}", rec.artist, rec.title),
            tracks: tracks_plans,
            catalog_tracks: vec![CatalogTrackDraft {
                mbid: if is_mb { rec.id.clone() } else { String::new() },
                release_mbid: String::new(),
                title: rec.title.clone(),
                artist: rec.artist.clone(),
                album: rec.album.clone(),
                album_artist: String::new(),
                year: rec.year.clone(),
                track_no: None,
                disc_no: None,
                release_type: String::new(),
            }],
            unmatched,
        });
    }

    // album mode
    let detail = fetch_release_by_source(&source, &release_mbid)?;
    let (pairs, unmatched_titles) = match_album_tracks(&locals, &detail.tracks, force_track_no);
    unmatched.extend(unmatched_titles);

    for (li, ri) in pairs {
        let local = &locals[li];
        let remote = &detail.tracks[ri];
        // Always list every field (old → new) so the user can review before apply.
        let mut changes = vec![
            field("title", &local.title, &remote.title),
            field("artist", &local.artist, &remote.artist),
            field("album", &local.album, &detail.title),
            field("album_artist", &local.album_artist, &detail.album_artist),
            field("year", &local.year, &detail.year),
            field("release_type", &local.release_type, &detail.release_type),
            field(
                "track_no",
                &local.track_no.map(|n| n.to_string()).unwrap_or_default(),
                &remote.position.to_string(),
            ),
        ];
        // MBID 只认 MusicBrainz 来源；其它源的 id 不混进 MB 字段
        if is_mb {
            changes.push(field("musicbrainz_recording", "", &remote.recording_id));
            changes.push(field("musicbrainz_release", "", &detail.release_id));
        }

        tracks_plans.push(TrackPlan {
            track_id: local.id,
            path: local.path.clone(),
            display: local.title.clone(),
            matched_title: remote.title.clone(),
            changes,
        });
    }

    // Subset backup: adopting an album stores the WHOLE release tracklist into
    // local catalog, so other local tracks can field-match against it later.
    let catalog_tracks: Vec<CatalogTrackDraft> = detail
        .tracks
        .iter()
        .map(|t| CatalogTrackDraft {
            mbid: if is_mb { t.recording_id.clone() } else { String::new() },
            release_mbid: detail.release_id.clone(),
            title: t.title.clone(),
            artist: t.artist.clone(),
            album: detail.title.clone(),
            album_artist: detail.album_artist.clone(),
            year: detail.year.clone(),
            track_no: Some(t.position),
            // 碟号如实存（单碟 = Some(1)，None 仅表示源无此信息），
            // 多碟配对与 (release, disc, track) 去重都依赖它区分各碟
            disc_no: if t.disc > 0 { Some(t.disc) } else { None },
            release_type: detail.release_type.clone(),
        })
        .collect();

    Ok(ApplyPlan {
        candidate_id: detail.release_id.clone(),
        release_id: detail.release_id,
        source,
        candidate_label: format!("{} — {}", detail.artist, detail.title),
        tracks: tracks_plans,
        catalog_tracks,
        unmatched,
    })
}

/// 专辑模式曲目配对（纯函数，便于测试）。优先级：
/// 0. 用户手动指定轨号（自动匹配失败的兜底，跳过相似度判定）；
/// 1. 已有录音 MBID 直配（文档：MBID 匹配优先；不受译名差异影响）；
/// 2. 曲名相似度（简繁/全角/大小写等价）+ 轨号一致加权 0.5，阈值 0.35。
/// 返回 (配对(本地序号, 远端序号), 未匹配曲名)。
fn match_album_tracks(
    locals: &[TrackRow],
    remote: &[crate::scraper::ReleaseTrack],
    force_track_no: Option<i64>,
) -> (Vec<(usize, usize)>, Vec<String>) {
    use crate::scraper::musicbrainz::title_similarity;

    let mut used = vec![false; remote.len()];
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    let mut unmatched = Vec::new();

    for (li, local) in locals.iter().enumerate() {
        if let Some(no) = force_track_no {
            if let Some((ri, _)) = remote
                .iter()
                .enumerate()
                .find(|(ri, r)| !used[*ri] && r.position == no)
            {
                used[ri] = true;
                pairs.push((li, ri));
                continue;
            }
        }
        if !local.mb_recording_mbid.is_empty() {
            if let Some((ri, _)) = remote
                .iter()
                .enumerate()
                .find(|(ri, r)| !used[*ri] && r.recording_id == local.mb_recording_mbid)
            {
                used[ri] = true;
                pairs.push((li, ri));
                continue;
            }
        }
        let mut best: Option<(usize, f64)> = None;
        for (ri, r) in remote.iter().enumerate() {
            if used[ri] {
                continue;
            }
            let mut score = title_similarity(&local.title, &r.title);
            // 轨号加权：多碟发行同一 track_no 每碟各出现一次，
            // 本地有碟号时要求碟号一致才给分（本地无碟号则放行，与旧行为一致）
            let disc_ok = match local.disc_no {
                Some(d) => d == r.disc,
                None => true,
            };
            if local.track_no == Some(r.position) && disc_ok {
                score += 0.5;
            }
            if best.map(|(_, s)| score > s).unwrap_or(true) {
                best = Some((ri, score));
            }
        }
        match best {
            Some((ri, score)) if score >= 0.35 => {
                used[ri] = true;
                pairs.push((li, ri));
            }
            _ => unmatched.push(local.title.clone()),
        }
    }
    (pairs, unmatched)
}

/// Save scrape result into local catalog — does NOT touch audio files. Text only;
/// covers are fetched separately via `catalog_fetch_cover`.
/// Stores the WHOLE adopted release tracklist (subset backup); each locally matched
/// track is explicitly linked to its catalog row by recording MBID.
#[tauri::command]
pub async fn catalog_save(
    state: State<'_, AppState>,
    plan: ApplyPlan,
) -> Result<Vec<i64>, String> {
    let mut ids = Vec::new();
    {
        let guard = state.db.lock().map_err(|e| e.to_string())?;
        let Some(db) = guard.as_ref() else {
            return Err("尚未初始化库目录".into());
        };
        // 整张专辑落库 + 绑定 + 自动匹配进同一事务：崩溃不留半张专辑的半状态
        let tx = db.transaction().map_err(|e| e.to_string())?;

        // 1. store every catalog track of the adopted release/recording
        let mut id_by_mbid: std::collections::HashMap<String, i64> =
            std::collections::HashMap::new();
        for ct in &plan.catalog_tracks {
            let row = crate::library::CatalogRow {
                id: 0,
                source: plan.source.clone(),
                kind: "track".into(),
                mbid: ct.mbid.clone(),
                release_mbid: ct.release_mbid.clone(),
                title: ct.title.clone(),
                artist: ct.artist.clone(),
                album: ct.album.clone(),
                album_artist: ct.album_artist.clone(),
                year: ct.year.clone(),
                track_no: ct.track_no,
                disc_no: ct.disc_no,
                release_type: ct.release_type.clone(),
                cover_path: None,
                created_at: String::new(),
            };
            let id = db.insert_catalog(&row).map_err(|e| e.to_string())?;
            ids.push(id);
            if !ct.mbid.is_empty() {
                id_by_mbid.insert(ct.mbid.clone(), id);
            }
        }

        // 2. explicitly link the locally-matched tracks (recording MBID ↔ catalog row)
        for tp in &plan.tracks {
            let rec = tp
                .changes
                .iter()
                .find(|c| c.field == "musicbrainz_recording")
                .map(|c| c.new.clone())
                .unwrap_or_default();
            if let Some(cat_id) = id_by_mbid.get(&rec) {
                db.link_track_catalog(tp.track_id, *cat_id)
                    .map_err(|e| e.to_string())?;
            }
        }

        // 3. field-match the rest of the library against what's now in catalog
        let _ = db.auto_match_unlinked();

        tx.commit().map_err(|e| e.to_string())?;
    }
    Ok(ids)
}

/// Compare local file tags vs linked catalog row (empty fields if no link).
/// 若本次比较触发了字段匹配并写入 catalog_id，`linked_now` 为 true（前端应刷新列表）。
/// `matches` 为全部候选（MBID/字段），前端可切换后按指定 catalog 写入字段。
#[tauri::command]
pub fn catalog_compare(
    state: State<'_, AppState>,
    track_id: i64,
) -> Result<serde_json::Value, String> {
    let (track, catalog, matches, linked_now) = {
        let guard = require_db(&state)?;
        let db = db_ref(&guard)?;
        let before = db
            .get_track_by_id(track_id)
            .map_err(|e| e.to_string())?
            .ok_or("曲目不存在")?;
        let was_linked = before.catalog_id.is_some_and(|c| c > 0);
        let catalog = db
            .find_catalog_for_track(track_id)
            .map_err(|e| e.to_string())?;
        // 全部候选（含已关联那条），供对比面板切换
        let mut matches = db
            .find_catalog_candidates(&before)
            .map_err(|e| e.to_string())?;
        if let Some(cat) = &catalog {
            if !matches.iter().any(|m| m.id == cat.id) {
                matches.insert(0, cat.clone());
            }
        }
        // 重新取行：find_catalog_for_track 可能刚写入 catalog_id
        let track = db
            .get_track_by_id(track_id)
            .map_err(|e| e.to_string())?
            .ok_or("曲目不存在")?;
        let linked_now = !was_linked && track.catalog_id.is_some_and(|c| c > 0);
        (track, catalog, matches, linked_now)
    };
    // db 锁已放：封面读盘 / settings 取根都在锁外
    let changes = if let Some(cat) = &catalog {
        vec![
            crate::scraper::FieldChange {
                field: "title".into(),
                old: track.title.clone(),
                new: cat.title.clone(),
            },
            crate::scraper::FieldChange {
                field: "artist".into(),
                old: track.artist.clone(),
                new: cat.artist.clone(),
            },
            crate::scraper::FieldChange {
                field: "album".into(),
                old: track.album.clone(),
                new: cat.album.clone(),
            },
            crate::scraper::FieldChange {
                field: "album_artist".into(),
                old: track.album_artist.clone(),
                new: cat.album_artist.clone(),
            },
            crate::scraper::FieldChange {
                field: "year".into(),
                old: track.year.clone(),
                new: cat.year.clone(),
            },
            crate::scraper::FieldChange {
                field: "release_type".into(),
                old: track.release_type.clone(),
                new: cat.release_type.clone(),
            },
            crate::scraper::FieldChange {
                field: "track_no".into(),
                old: track
                    .track_no
                    .map(|n| n.to_string())
                    .unwrap_or_default(),
                new: cat
                    .track_no
                    .map(|n| n.to_string())
                    .unwrap_or_default(),
            },
            crate::scraper::FieldChange {
                field: "musicbrainz_recording".into(),
                old: track.mb_recording_mbid.clone(),
                new: cat.mbid.clone(),
            },
        ]
    } else {
        Vec::new()
    };

    Ok(serde_json::json!({
        "track": track,
        "catalog": catalog,
        "matches": matches,
        "changes": changes,
        "cover_data": cover_data_of(catalog.as_ref(), track_id, &state),
        "linked_now": linked_now,
    }))
}

/// 库封面 → data URL：优先 catalog.cover_path，退回 `covers/track-{id}.jpg`（未刮削也能显示）。
fn cover_data_of(
    catalog: Option<&crate::library::CatalogRow>,
    track_id: i64,
    state: &State<'_, AppState>,
) -> Option<String> {
    use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
    if let Some(path) = catalog.and_then(|c| c.cover_path.as_ref()) {
        if let Ok(bytes) = std::fs::read(path) {
            return Some(format!("data:image/jpeg;base64,{}", B64.encode(bytes)));
        }
    }
    let root = state
        .settings
        .lock()
        .ok()?
        .library_root
        .clone()?;
    let fallback = PathBuf::from(root)
        .join("covers")
        .join(format!("track-{track_id}.jpg"));
    let bytes = std::fs::read(fallback).ok()?;
    Some(format!("data:image/jpeg;base64,{}", B64.encode(bytes)))
}

/// 多源搜索封面候选（CAA / iTunes / 网易云 / QQ音乐，并发），返回缩略图+大图 URL。
/// 查询词优先取关联 catalog 的专辑/歌手，退回文件标签。
#[tauri::command]
pub async fn cover_search(
    state: State<'_, AppState>,
    track_id: i64,
) -> Result<Vec<crate::scraper::CoverCandidate>, String> {
    let (release_mbid, album, artist) = {
        let guard = require_db(&state)?;
        let db = db_ref(&guard)?;
        let track = db
            .get_track_by_id(track_id)
            .map_err(|e| e.to_string())?
            .ok_or("曲目不存在")?;
        let cat = db.find_catalog_for_track(track_id).map_err(|e| e.to_string())?;
        match cat {
            Some(c) => {
                let album = if !c.album.is_empty() { c.album } else { track.album.clone() };
                let artist = if !c.artist.is_empty() {
                    c.artist
                } else if !track.artist.is_empty() {
                    track.artist.clone()
                } else {
                    track.album_artist.clone()
                };
                // CAA 只认 MB 发行 id；其它源的 id 发过去只会 404，置空跳过
                let mbid = if c.source == crate::scraper::SRC_MB { c.release_mbid } else { String::new() };
                (mbid, album, artist)
            }
            None => (track.mb_release_mbid.clone(), track.album.clone(), track.artist.clone()),
        }
    };

    tauri::async_runtime::spawn_blocking(move || {
        crate::scraper::search_covers(&release_mbid, &album, &artist)
    })
    .await
    .map_err(|e| e.to_string())
}

/// 采纳封面候选：下载大图 → `<库>/covers/` → 更新 catalog 封面引用。不改音频文件。
/// 返回封面 data URL（对比面板直接显示）。
#[tauri::command]
pub async fn cover_apply(
    state: State<'_, AppState>,
    track_id: i64,
    url: String,
) -> Result<String, String> {
    // settings 先取先放（不与 db 锁嵌套）
    let library_root = {
        let root = state
            .settings
            .lock()
            .map_err(|e| e.to_string())?
            .library_root
            .clone()
            .ok_or("尚未初始化库目录")?;
        PathBuf::from(root)
    };
    let (catalog_id, release_mbid, source) = {
        let guard = require_db(&state)?;
        let db = db_ref(&guard)?;
        let cat = db.find_catalog_for_track(track_id).map_err(|e| e.to_string())?;
        (
            cat.as_ref().map(|c| c.id),
            cat.as_ref().map(|c| c.release_mbid.clone()).unwrap_or_default(),
            cat.map(|c| c.source).unwrap_or_default(),
        )
    };

    // MB 沿用 `{mbid}.jpg`（兼容存量封面文件）；其它源 id 可能跨源撞名，加源前缀。
    // 文件名只留安全字符，防止 id 携带路径分隔符写出 covers/ 外。
    let safe = |s: &str| -> String {
        let cleaned: String = s
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        cleaned.chars().take(80).collect()
    };
    let filename = if !release_mbid.is_empty() {
        if source.is_empty() || source == crate::scraper::SRC_MB {
            format!("{}.jpg", safe(&release_mbid))
        } else {
            format!("{}-{}.jpg", safe(&source), safe(&release_mbid))
        }
    } else if let Some(id) = catalog_id {
        format!("cat-{id}.jpg")
    } else {
        format!("track-{track_id}.jpg")
    };

    let (bytes, path_str) = tauri::async_runtime::spawn_blocking(move || {
        let bytes = crate::scraper::download_image(&url).map_err(|e| e.to_string())?;
        let dir = library_root.join("covers");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let path = dir.join(filename);
        // 原子写：catalog.cover_path 引用此文件，写一半即永久裂图
        crate::paths::write_atomic(&path, &bytes).map_err(|e| e.to_string())?;
        Ok::<_, String>((bytes, path.to_string_lossy().to_string()))
    })
    .await
    .map_err(|e| e.to_string())??;

    {
        let guard = require_db(&state)?;
        let db = db_ref(&guard)?;
        if let Some(id) = catalog_id {
            db.set_catalog_cover_by_id(id, &path_str)
                .map_err(|e| e.to_string())?;
        }
        if !release_mbid.is_empty() {
            db.set_catalog_cover(&source, &release_mbid, &path_str)
                .map_err(|e| e.to_string())?;
        }
    }

    use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
    Ok(format!("data:image/jpeg;base64,{}", B64.encode(bytes)))
}

/// 删除一条 catalog 刮削记录：引用它的曲目解除关联；不改音频文件。
/// 返回解除关联的曲目数。
#[tauri::command]
pub fn catalog_delete(state: State<'_, AppState>, catalog_id: i64) -> Result<usize, String> {
    let guard = require_db(&state)?;
    let db = db_ref(&guard)?;
    db.delete_catalog(catalog_id).map_err(|e| e.to_string())
}

/// 删除整张专辑的本地刮削记录（同一 source + release 的全部行），并解除曲目关联。
/// 单曲刮削没有发行 id，不能整张删除。
#[tauri::command]
pub fn catalog_delete_release(
    state: State<'_, AppState>,
    catalog_id: i64,
) -> Result<crate::library::CatalogDeleteResult, String> {
    let guard = require_db(&state)?;
    let db = db_ref(&guard)?;
    db.delete_catalog_release(catalog_id)
        .map_err(|e| e.to_string())
}

/// Try to link a track to an existing catalog row (mbid / title+artist+album).
#[tauri::command]
pub fn catalog_match_one(
    state: State<'_, AppState>,
    track_id: i64,
) -> Result<Option<i64>, String> {
    let guard = require_db(&state)?;
    let db = db_ref(&guard)?;
    let track = db
        .get_track_by_id(track_id)
        .map_err(|e| e.to_string())?
        .ok_or("曲目不存在")?;
    let cat = db
        .find_catalog_fuzzy(&track)
        .map_err(|e| e.to_string())?;
    if let Some(c) = cat {
        db.link_track_catalog(track_id, c.id).map_err(|e| e.to_string())?;
        return Ok(Some(c.id));
    }
    Ok(None)
}

/// 重新匹配：忽略当前关联，按文件字段（MBID 优先，再 title+artist+album / title+artist）
/// 重新找本地 catalog。命中 → 改绑到新条目；匹配不到 → 解除关联（回到待刮削），
/// 错误关联不再残留。匹配顺序与 find_catalog_fuzzy 一致。
#[tauri::command]
pub fn catalog_rematch(
    state: State<'_, AppState>,
    track_id: i64,
) -> Result<Option<i64>, String> {
    let guard = require_db(&state)?;
    let db = db_ref(&guard)?;
    let track = db
        .get_track_by_id(track_id)
        .map_err(|e| e.to_string())?
        .ok_or("曲目不存在")?;
    match db.find_catalog_fuzzy(&track).map_err(|e| e.to_string())? {
        Some(c) => {
            db.link_track_catalog(track_id, c.id)
                .map_err(|e| e.to_string())?;
            Ok(Some(c.id))
        }
        None => {
            db.unlink_track_catalog(track_id)
                .map_err(|e| e.to_string())?;
            Ok(None)
        }
    }
}

/// Batch field-match all unlinked tracks against local catalog.
#[tauri::command]
pub fn catalog_match_all(state: State<'_, AppState>) -> Result<usize, String> {
    let guard = require_db(&state)?;
    let db = db_ref(&guard)?;
    db.auto_match_unlinked().map_err(|e| e.to_string())
}

/// Write user-edited tag fields into the audio file, refresh the tracks row,
/// then try field-match against local catalog (fixing title/artist may unlock a link).
/// 手工编辑语义：空值 = 显式删除该标签（对比面板的「清空」）；catalog 写回路径的空值铁律在
/// catalog_apply_to_track 上游保证，不经过这里。
#[tauri::command]
pub fn track_write_tags(
    state: State<'_, AppState>,
    track_id: i64,
    changes: Vec<FieldChange>,
) -> Result<i64, String> {
    let path = {
        let guard = require_db(&state)?;
        let db = db_ref(&guard)?;
        let track = db
            .get_track_by_id(track_id)
            .map_err(|e| e.to_string())?
            .ok_or("曲目不存在")?;
        track.path.clone()
    };

    if changes.is_empty() {
        return Ok(track_id);
    }
    let path_buf = PathBuf::from(&path);
    // 手工编辑语义：空值 = 显式删除该字段（catalog 写回路径的空值过滤在 catalog_apply_to_track）
    crate::tagger::write_track(&path_buf, &changes, None, "", "").map_err(|e| e.to_string())?;

    rescan_track_row(&state, Path::new(&path));
    {
        let guard = state.db.lock().map_err(|e| e.to_string())?;
        let Some(db) = guard.as_ref() else {
            return Err("尚未初始化库目录".into());
        };
        // 修正字段后立刻尝试关联 catalog
        if let Ok(Some(row)) = db.get_track_by_id(track_id) {
            if row.catalog_id.is_none() || row.catalog_id == Some(0) {
                if let Ok(Some(c)) = db.find_catalog_fuzzy(&row) {
                    let _ = db.link_track_catalog(track_id, c.id);
                }
            }
        }
    }
    Ok(track_id)
}

/// 单曲扫描估算 ReplayGain（解码量响度，不写文件）
/// 重 IO：`command(async)` 移出主线程
#[tauri::command(async)]
pub fn replaygain_analyze(
    state: State<'_, AppState>,
    track_id: i64,
) -> Result<crate::player::replaygain::ReplayGainScan, String> {
    let path = {
        let guard = require_db(&state)?;
        let db = db_ref(&guard)?;
        db.get_track_by_id(track_id)
            .map_err(|e| e.to_string())?
            .ok_or("曲目不存在")?
            .path
    };
    crate::player::replaygain::scan_track(Path::new(&path)).map_err(|e| format!("{e:#}"))
}

/// 只读文件里已有的 ReplayGain/R128 标签（不解码，管理右栏常显用）
/// 切歌会频繁调用：`command(async)` 避免主线程解析标签
#[tauri::command(async)]
pub fn replaygain_tags(
    state: State<'_, AppState>,
    track_id: i64,
) -> Result<crate::player::replaygain::GainTags, String> {
    let path = {
        let guard = require_db(&state)?;
        let db = db_ref(&guard)?;
        db.get_track_by_id(track_id)
            .map_err(|e| e.to_string())?
            .ok_or("曲目不存在")?
            .path
    };
    Ok(crate::player::replaygain::read_gain_tags(Path::new(&path)))
}

/// 将扫描得到的曲目增益/峰值写入音频标签（临时副本 + 原子替换）
/// 整文件 copy+写回：`command(async)` 移出主线程
#[tauri::command(async)]
pub fn replaygain_write(
    state: State<'_, AppState>,
    track_id: i64,
    track_gain_db: f32,
    track_peak: Option<f32>,
) -> Result<(), String> {
    if !track_gain_db.is_finite() {
        return Err("增益值非法".into());
    }
    if let Some(p) = track_peak {
        if !p.is_finite() || p < 0.0 {
            return Err("峰值值非法".into());
        }
    }
    let path = {
        let guard = require_db(&state)?;
        let db = db_ref(&guard)?;
        db.get_track_by_id(track_id)
            .map_err(|e| e.to_string())?
            .ok_or("曲目不存在")?
            .path
    };
    let path = Path::new(&path);
    // 与 write_track_gain 同一钳制，保证标签与缓存一致
    let gain = crate::player::replaygain::clamp_gain_db_for_write(track_gain_db);
    let peak = track_peak.filter(|p| p.is_finite() && *p > 0.0);
    crate::player::replaygain::write_track_gain(path, gain, peak)
        .map_err(|e| format!("{e:#}"))?;
    // 写完同步估算缓存（mtime 与刚写入的文件一致，强制覆盖在途旧扫描）
    crate::player::replaygain::analysis_cache_put(
        path,
        gain,
        peak,
        crate::player::replaygain::file_mtime_for_cache(path),
    );
    Ok(())
}

/// Write selected catalog fields into the audio file (tags + optional cover from covers/).
/// Only fields listed in `fields` are written; empty catalog values never overwrite tags.
/// `write_cover` 在未关联 catalog 时也可用（读 `covers/track-{id}.jpg`）。
/// `catalog_id` 可选：指定从哪条匹配写入（多候选切换）；缺省用当前关联。
#[tauri::command]
pub fn catalog_apply_to_track(
    state: State<'_, AppState>,
    track_id: i64,
    fields: Vec<String>,
    write_cover: bool,
    catalog_id: Option<i64>,
) -> Result<i64, String> {
    // settings 先取先放（不与 db 锁嵌套）
    let root = {
        state
            .settings
            .lock()
            .map_err(|e| e.to_string())?
            .library_root
            .clone()
            .ok_or("尚未初始化库目录")?
    };
    let (path, catalog) = {
        let guard = require_db(&state)?;
        let db = db_ref(&guard)?;
        let track = db
            .get_track_by_id(track_id)
            .map_err(|e| e.to_string())?
            .ok_or("曲目不存在")?;
        let cat = match catalog_id {
            Some(id) if id > 0 => db.get_catalog(id).map_err(|e| e.to_string())?,
            _ => db.find_catalog_for_track(track_id).map_err(|e| e.to_string())?,
        };
        if cat.is_none() && !fields.is_empty() {
            return Err("未关联 catalog，请先刮削或自动匹配".into());
        }
        (track.path.clone(), cat)
    };

    let wanted = |f: &str| fields.iter().any(|x| x == f);
    let mut changes: Vec<crate::scraper::FieldChange> = Vec::new();
    if let Some(catalog) = &catalog {
        let mut push = |field: &str, new: &str| {
            // Only selected fields with a non-empty catalog value are written —
            // an empty value must never wipe an existing tag.
            if wanted(field) && !new.trim().is_empty() {
                changes.push(crate::scraper::FieldChange {
                    field: field.into(),
                    old: String::new(),
                    new: new.into(),
                });
            }
        };

        push("title", &catalog.title);
        push("artist", &catalog.artist);
        push("album", &catalog.album);
        push("album_artist", &catalog.album_artist);
        push("year", &catalog.year);
        push("release_type", &catalog.release_type);
        push("musicbrainz_recording", &catalog.mbid);
        push("musicbrainz_release", &catalog.release_mbid);
        if let Some(n) = catalog.track_no {
            push("track_no", &n.to_string());
        }
    }

    if changes.is_empty() && !write_cover {
        return Ok(track_id);
    }

    let path = PathBuf::from(&path);

    let cover: Option<Vec<u8>> = if write_cover {
        catalog
            .as_ref()
            .and_then(|c| c.cover_path.as_ref().and_then(|p| std::fs::read(p).ok()))
            .or_else(|| {
                let rel = catalog.as_ref().map(|c| c.release_mbid.as_str()).unwrap_or("");
                if rel.is_empty() {
                    None
                } else {
                    std::fs::read(Path::new(&root).join("covers").join(format!("{rel}.jpg"))).ok()
                }
            })
            .or_else(|| {
                // 未刮削：读刮封面时落盘的 covers/track-{id}.jpg
                std::fs::read(Path::new(&root).join("covers").join(format!("track-{track_id}.jpg")))
                    .ok()
            })
    } else {
        None
    };

    crate::tagger::write_track(&path, &changes, cover.as_deref(), "", "")
        .map_err(|e| e.to_string())?;

    // refresh row（IO 在 db 锁外）
    rescan_track_row(&state, &path);
    Ok(track_id)
}

// ── playlists (m3u8) ────────────────────────────────────────────────

fn require_library_root(state: &State<'_, AppState>) -> Result<String, String> {
    state
        .settings
        .lock()
        .map_err(|e| e.to_string())?
        .library_root
        .clone()
        .ok_or_else(|| "尚未初始化库目录".to_string())
}

/// 歌单详情（带 DB 富化；无 DB 也能出列表，仅展示字段退化）。
/// 失效条目先库内兜底重匹配，命中写回自愈；匹配不到才算缺失。
fn playlist_detail_of(root: &str, name: &str, state: &State<'_, AppState>) -> Result<PlaylistDetail, String> {
    let guard = state.db.lock().map_err(|e| e.to_string())?;
    playlists::detail_with_rematch(Path::new(root), name, guard.as_ref()).map(|(d, _)| d)
}

/// 列出 `<库>/playlists/*.m3u8`（「喜爱」系统歌单始终置顶）。
#[tauri::command]
pub fn playlist_list(state: State<'_, AppState>) -> Result<Vec<PlaylistSummary>, String> {
    let root = require_library_root(&state)?;
    playlists::list_playlists(Path::new(&root))
}

/// 喜爱歌单路径列表（绝对路径），供前端心形状态对照。
/// 读取时失效条目会库内兜底重匹配并写回，心形才能跟归档后的新路径对齐。
#[tauri::command]
pub fn favorite_paths(state: State<'_, AppState>) -> Result<Vec<String>, String> {
    let root = require_library_root(&state)?;
    let guard = state.db.lock().map_err(|e| e.to_string())?;
    playlists::favorite_paths(Path::new(&root), guard.as_ref())
}

/// 切换单曲喜爱状态；返回切换后是否已喜爱及喜爱总数。
#[tauri::command]
pub fn favorite_toggle(
    state: State<'_, AppState>,
    item: PlaylistAddItem,
) -> Result<FavoriteToggleResult, String> {
    let root = require_library_root(&state)?;
    playlists::favorite_toggle(Path::new(&root), &item)
}

/// 切换喜爱歌手；返回切换后是否已喜爱。歌手页按此置顶。
#[tauri::command]
pub fn favorite_artist_toggle(state: State<'_, AppState>, artist: String) -> Result<bool, String> {
    let guard = require_db(&state)?;
    let db = db_ref(&guard)?;
    db.toggle_favorite_artist(&artist)
        .map_err(|e| e.to_string())
}

// ── 听歌历史 ────────────────────────────────────────────────────────

/// 听歌总览（`since` Unix 毫秒下界，缺省 = 全部）。
#[tauri::command]
pub fn listen_summary(
    state: State<'_, AppState>,
    since: Option<i64>,
) -> Result<ListenSummary, String> {
    let db = state.listen.lock().map_err(|e| e.to_string())?;
    db.summary(since).map_err(|e| e.to_string())
}

/// 常听榜代表路径兜底：快照路径已失效（归档/改名）时按库内重匹配找回。
fn heal_top_item_paths(state: &AppState, items: &mut [TopListenItem]) {
    let needs_heal = items
        .iter()
        .any(|it| !it.path.is_empty() && !Path::new(&it.path).is_file());
    if !needs_heal {
        return;
    }
    let Ok(guard) = state.db.lock() else { return };
    let Some(lib) = guard.as_ref() else { return };
    for it in items.iter_mut() {
        if it.path.is_empty() || Path::new(&it.path).is_file() {
            continue;
        }
        if let Ok(Some(row)) = lib.find_track_for_playlist_rematch(
            &it.path,
            &it.artist,
            &it.title,
            it.track_duration_ms.max(0) as u64,
        ) {
            it.path = row.path;
        }
    }
}

/// 常听榜：kind = track | album | artist
#[tauri::command]
pub fn listen_top(
    state: State<'_, AppState>,
    kind: String,
    limit: Option<i64>,
    since: Option<i64>,
) -> Result<Vec<TopListenItem>, String> {
    let mut items = {
        // 先放 listen 锁再拿 db 锁（重匹配可能整表扫，勿持 listen 锁做）
        let db = state.listen.lock().map_err(|e| e.to_string())?;
        db.top(&kind, limit.unwrap_or(20).clamp(1, 200), since)
            .map_err(|e| e.to_string())?
    };
    heal_top_item_paths(&state, &mut items);
    Ok(items)
}

/// 最近播放。
#[tauri::command]
pub fn listen_recent(
    state: State<'_, AppState>,
    limit: Option<i64>,
    since: Option<i64>,
) -> Result<Vec<ListenEvent>, String> {
    let db = state.listen.lock().map_err(|e| e.to_string())?;
    db.recent(limit.unwrap_or(50).clamp(1, 500), since)
        .map_err(|e| e.to_string())
}

/// 按日听歌量（本地日切）。
#[tauri::command]
pub fn listen_daily(
    state: State<'_, AppState>,
    since: Option<i64>,
) -> Result<Vec<DailyListen>, String> {
    let db = state.listen.lock().map_err(|e| e.to_string())?;
    db.daily(since).map_err(|e| e.to_string())
}

/// 时段分布（0–23，本地小时；与筛选同一时间范围）。
#[tauri::command]
pub fn listen_hour_hist(
    state: State<'_, AppState>,
    since: Option<i64>,
) -> Result<Vec<i64>, String> {
    let db = state.listen.lock().map_err(|e| e.to_string())?;
    db.hour_hist(since).map_err(|e| e.to_string())
}

/// 年度报告聚合：`since`/`until` 为 Unix 毫秒（前端按本地年界计算，含下界不含上界）。
#[tauri::command]
pub fn listen_annual_report(
    state: State<'_, AppState>,
    since: i64,
    until: i64,
) -> Result<AnnualReport, String> {
    if until <= since {
        return Err("时间范围无效".into());
    }
    let mut report = {
        let db = state.listen.lock().map_err(|e| e.to_string())?;
        db.annual(since, until, 5, 5, 3)
            .map_err(|e| e.to_string())?
    };
    heal_top_item_paths(&state, &mut report.top_tracks);
    heal_top_item_paths(&state, &mut report.top_artists);
    Ok(report)
}

/// 有听歌记录的年份（降序）。
#[tauri::command]
pub fn listen_years(state: State<'_, AppState>) -> Result<Vec<ListenYear>, String> {
    let db = state.listen.lock().map_err(|e| e.to_string())?;
    db.years().map_err(|e| e.to_string())
}

/// 新建歌单并一次写入条目（items 可空 = 空歌单）。
#[tauri::command]
pub fn playlist_create(
    state: State<'_, AppState>,
    name: String,
    items: Vec<PlaylistAddItem>,
) -> Result<PlaylistDetail, String> {
    let root = require_library_root(&state)?;
    playlists::create(Path::new(&root), &name, &items)?;
    playlist_detail_of(&root, &playlists::validate_name(&name)?, &state)
}

#[tauri::command]
pub fn playlist_rename(
    state: State<'_, AppState>,
    name: String,
    new_name: String,
) -> Result<PlaylistSummary, String> {
    let root = require_library_root(&state)?;
    playlists::rename(Path::new(&root), &name, &new_name)?;
    let name = playlists::validate_name(&new_name)?;
    let parsed = playlists::read_playlist(Path::new(&root), &name)?;
    Ok(PlaylistSummary {
        name,
        track_count: parsed.len(),
        total_ms: parsed.iter().map(|x| x.duration_ms).sum(),
        is_favorites: false,
    })
}

#[tauri::command]
pub fn playlist_delete(state: State<'_, AppState>, name: String) -> Result<(), String> {
    let root = require_library_root(&state)?;
    playlists::delete(Path::new(&root), &name)
}

#[tauri::command]
pub fn playlist_get(state: State<'_, AppState>, name: String) -> Result<PlaylistDetail, String> {
    let root = require_library_root(&state)?;
    playlist_detail_of(&root, &name, &state)
}

/// 追加条目（按绝对路径去重跳过）。
#[tauri::command]
pub fn playlist_add_tracks(
    state: State<'_, AppState>,
    name: String,
    items: Vec<PlaylistAddItem>,
) -> Result<PlaylistDetail, String> {
    let root = require_library_root(&state)?;
    playlists::add_tracks(Path::new(&root), &name, &items)?;
    playlist_detail_of(&root, &name, &state)
}

/// 移除条目（按 rel_path 定位：连续点击时两次调用看到的列表可能不同步，下标会移错行）。
#[tauri::command]
pub fn playlist_remove_track(
    state: State<'_, AppState>,
    name: String,
    rel_path: String,
) -> Result<PlaylistDetail, String> {
    let root = require_library_root(&state)?;
    playlists::remove_entry(Path::new(&root), &name, &rel_path)?;
    playlist_detail_of(&root, &name, &state)
}

/// 条目上移/下移一格（delta = ±1，按 rel_path 定位）。
#[tauri::command]
pub fn playlist_move_track(
    state: State<'_, AppState>,
    name: String,
    rel_path: String,
    delta: i64,
) -> Result<PlaylistDetail, String> {
    let root = require_library_root(&state)?;
    playlists::move_entry(Path::new(&root), &name, &rel_path, delta)?;
    playlist_detail_of(&root, &name, &state)
}

/// 批量清理失效条目（磁盘上已不存在），一次读写；返回清理后的歌单详情。
/// 先库内兜底重匹配：能找回的改路径保留，找不回的才删。
#[tauri::command]
pub fn playlist_clean_missing(
    state: State<'_, AppState>,
    name: String,
) -> Result<PlaylistDetail, String> {
    let root = require_library_root(&state)?;
    {
        let guard = state.db.lock().map_err(|e| e.to_string())?;
        playlists::clean_missing(Path::new(&root), &name, guard.as_ref())?;
    }
    playlist_detail_of(&root, &name, &state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scraper::musicbrainz::ReleaseTrack;

    fn local(title: &str, track_no: Option<i64>, mbid: &str) -> TrackRow {
        TrackRow {
            id: 1,
            path: format!("/music/{title}.flac"),
            filename: format!("{title}.flac"),
            title: title.into(),
            artist: "周杰伦".into(),
            album: "叶惠美".into(),
            album_artist: String::new(),
            year: String::new(),
            track_no,
            disc_no: None,
            duration_ms: 0,
            format: "flac".into(),
            sample_rate: None,
            bit_rate: None,
            has_cover: false,
            has_lyrics: false,
            has_lrc: false,
            has_year: false,
            has_mb_id: false,
            tag_status: "unmatched".into(),
            missing: String::new(),
            release_type: String::new(),
            mb_recording_mbid: mbid.into(),
            mb_release_mbid: String::new(),
            catalog_id: None,
            mtime: 0,
            file_size: 0,
            catalog_title: None,
            catalog_artist: None,
            catalog_album: None,
            catalog_year: None,
            catalog_track_no: None,
            archive_by_album: false,
        }
    }

    fn rt(position: i64, title: &str, recording_id: &str) -> ReleaseTrack {
        ReleaseTrack {
            position,
            disc: 1,
            title: title.into(),
            artist: "周杰倫".into(),
            recording_id: recording_id.into(),
        }
    }

    /// 多碟远端：碟号 + 碟内轨号
    fn rt_disc(disc: i64, position: i64, title: &str) -> ReleaseTrack {
        ReleaseTrack {
            position,
            disc,
            title: title.into(),
            artist: "周杰倫".into(),
            recording_id: String::new(),
        }
    }

    #[test]
    fn exact_title_matches() {
        let locals = [local("晴天", None, "")];
        let remote = vec![rt(1, "以父之名", "r1"), rt(2, "晴天", "r2")];
        let (pairs, unmatched) = match_album_tracks(&locals, &remote, None);
        assert_eq!(pairs, vec![(0, 1)]);
        assert!(unmatched.is_empty());
    }

    #[test]
    fn traditional_simplified_title_matches_without_track_no() {
        // 简体本地 vs 繁体远端、无轨号：match_key 简繁等价 → 直接命中
        let locals = [local("东风破", None, "")];
        let remote = vec![rt(1, "以父之名", "r1"), rt(2, "東風破", "r2")];
        let (pairs, unmatched) = match_album_tracks(&locals, &remote, None);
        assert_eq!(pairs, vec![(0, 1)]);
        assert!(unmatched.is_empty());
    }

    #[test]
    fn track_no_bonus_bridges_script_mismatch() {
        // 同一对简繁标题带轨号：0 + 0.5 ≥ 0.35 命中
        let locals = [local("东风破", Some(2), "")];
        let remote = vec![rt(1, "以父之名", "r1"), rt(2, "東風破", "r2")];
        let (pairs, _) = match_album_tracks(&locals, &remote, None);
        assert_eq!(pairs, vec![(0, 1)]);
    }

    #[test]
    fn mbid_wins_over_title_language() {
        let locals = [local("Qing Tian", None, "rec-42")];
        let remote = vec![rt(1, "以父之名", "r1"), rt(2, "晴天", "rec-42")];
        let (pairs, _) = match_album_tracks(&locals, &remote, None);
        assert_eq!(pairs, vec![(0, 1)]);
    }

    #[test]
    fn force_track_no_picks_exact() {
        let locals = [local("东风破", None, "")];
        let remote = vec![rt(1, "以父之名", "r1"), rt(2, "東風破", "r2")];
        let (pairs, unmatched) = match_album_tracks(&locals, &remote, Some(2));
        assert_eq!(pairs, vec![(0, 1)]);
        assert!(unmatched.is_empty());
    }

    #[test]
    fn force_track_no_missing_falls_through() {
        // 指定轨号不存在时不误配，继续走相似度
        let locals = [local("晴天", None, "")];
        let remote = vec![rt(1, "晴天", "r1")];
        let (pairs, _) = match_album_tracks(&locals, &remote, Some(9));
        assert_eq!(pairs, vec![(0, 0)]);
    }

    #[test]
    fn multi_disc_track_no_disambiguated_by_disc() {
        // 两碟同名同轨号：本地碟 2 的轨 1 必须配到碟 2 的行
        let mut l = local("", Some(1), "");
        l.disc_no = Some(2);
        let locals = [l];
        let remote = vec![rt_disc(1, 1, "碟一"), rt_disc(2, 1, "碟二")];
        let (pairs, _) = match_album_tracks(&locals, &remote, None);
        assert_eq!(pairs, vec![(0, 1)]);
    }

    #[test]
    fn multi_disc_local_without_disc_still_matches() {
        // 本地无碟号：轨号加权放行（同旧行为），两个候选里挑标题更像的
        let locals = [local("碟一", Some(1), "")];
        let remote = vec![rt_disc(1, 1, "碟一"), rt_disc(2, 1, "碟二")];
        let (pairs, _) = match_album_tracks(&locals, &remote, None);
        assert_eq!(pairs, vec![(0, 0)]);
    }
}
