import { listen } from "@tauri-apps/api/event";
import { useEffect } from "react";

import { CloseDialog } from "./components/CloseDialog";
import { DropOpenLayer } from "./components/DropOpenLayer";
import { MiniMode } from "./components/MiniMode";
import { MiniPlayer } from "./components/MiniPlayer";
import { RightDock } from "./components/RightDock";
import { Sidebar } from "./components/Sidebar";
import { AlbumWallPage } from "./features/browse/AlbumWallPage";
import { ArtistsPage } from "./features/browse/ArtistsPage";
import { FoldersPage } from "./features/browse/FoldersPage";
import { SongsPage } from "./features/browse/SongsPage";
import { HistoryPage } from "./features/history/HistoryPage";
import { ManagePage } from "./features/manage/ManagePage";
import { LyricsWindow } from "./features/manage/LyricsWindow";
import { NowPlayingPage } from "./features/player/NowPlayingPage";
import { TaskbarLyricsWindow } from "./features/player/TaskbarLyricsWindow";
import { PlaylistsPage } from "./features/playlists/PlaylistsPage";
import { SettingsPage } from "./features/settings/SettingsPage";
import { VizSettingsWindow } from "./features/visualizer/VizSettingsWindow";
import { useApp } from "./state/useApp";
import { useFavorites } from "./state/useFavorites";
import { DialogHost } from "./lib/dialog";
import { api } from "./lib/api";
import type { AppSettings } from "./lib/types";

function windowKind(): string | null {
  return new URLSearchParams(window.location.search).get("win");
}

/** 本身已有右边栏的页面：播放列表只替换槽位内容，不再从右挤入 */
const QUEUE_SLOT_ROUTES = new Set(["manage", "settings"]);

export default function App() {
  const route = useApp((s) => s.route);
  const fullPlayer = useApp((s) => s.fullPlayer);
  const miniMode = useApp((s) => s.miniMode);
  const queuePanelOpen = useApp((s) => s.queuePanelOpen);
  const lyricsPanelOpen = useApp((s) => s.lyricsPanelOpen);
  const sideOpen = queuePanelOpen || lyricsPanelOpen;
  /** 浏览页挤内容；管理/设置由本页右栏占位，不挤 */
  const squeeze = sideOpen && !QUEUE_SLOT_ROUTES.has(route);

  // 归档/重扫可能改路径：刷喜爱对照键（后端读取时会兜底重匹配自愈）
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    void listen("library://changed", () => {
      void useFavorites.getState().reload();
    }).then((f) => {
      unlisten = f;
    });
    return () => unlisten?.();
  }, []);

  // 主窗口初始化任务栏歌词开关状态（独立窗口由设置决定，不在子窗口里查）
  useEffect(() => {
    if (windowKind() !== null) return;
    void api
      .getSettings()
      .then((s) => useApp.getState().setTaskbarLyrics(s.taskbar_lyrics ?? false))
      .catch(() => undefined);
  }, []);

  // 任务栏歌词窗口里点封面退出模式：同步主窗口按钮状态
  useEffect(() => {
    if (windowKind() !== null) return;
    let unlisten: (() => void) | undefined;
    void listen<AppSettings>("settings://changed", (e) => {
      useApp.getState().setTaskbarLyrics(e.payload.taskbar_lyrics ?? false);
    }).then((f) => {
      unlisten = f;
    });
    return () => unlisten?.();
  }, []);

  // 独立子窗口：不渲染主壳
  const win = windowKind();
  if (win === "lyrics") {
    return <LyricsWindow />;
  }
  if (win === "viz-settings") {
    return <VizSettingsWindow />;
  }
  if (win === "taskbar") {
    return <TaskbarLyricsWindow />;
  }

  // mini 模式：同窗缩成玻璃小卡，只留播放壳（关闭询问/通用弹窗仍可用）
  if (miniMode) {
    return (
      <>
        <MiniMode />
        <CloseDialog />
        <DialogHost />
      </>
    );
  }

  return (
    <div className="app-shell">
      <Sidebar />
      <div className={`main-col${squeeze ? " queue-squeeze" : ""}`}>
        {route === "songs" && <SongsPage />}
        {route === "albums" && <AlbumWallPage />}
        {route === "manage" && <ManagePage />}
        {route === "artists" && <ArtistsPage />}
        {route === "folders" && <FoldersPage />}
        {route === "playlists" && <PlaylistsPage />}
        {route === "history" && <HistoryPage />}
        {route === "settings" && <SettingsPage />}
        {/* 常驻挂载：切页不卸载歌词/队列，避免重载飞入 */}
        {sideOpen && <RightDock />}
      </div>
      <MiniPlayer />
      {fullPlayer && <NowPlayingPage />}
      <CloseDialog />
      <DialogHost />
      <DropOpenLayer />
    </div>
  );
}
