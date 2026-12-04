import { listen } from "@tauri-apps/api/event";
import { isNil, notNil } from "../../lib/nil";
import { friendlyErr } from "../../lib/errors";
import { open } from "@tauri-apps/plugin-dialog";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { FileInput, FolderPlus, FolderSearch, FolderSymlink, Heart, ListPlus, ListRestart, Loader2, Play, Search } from "lucide-react";

import { api, trackRowToAddItem, trackRowToQueueItem } from "../../lib/api";
import { fieldHit } from "../../lib/textNorm";
import type { ArchiveStatus, LibraryRoot, LibraryStats, PlaylistAddItem, ScanProgress, ScanResult, TrackRow, TrackSortField } from "../../lib/types";
import { onLyricsSaved, openLyricsWindow } from "../../lib/lyricsWindow";
import { confirmText, promptText } from "../../lib/dialog";
import { playAllQueue, useApp } from "../../state/useApp";
import { favKey, useFavorites } from "../../state/useFavorites";
import { TopBar } from "../../components/TopBar";
import { TrackTable } from "./TrackTable";
import { ComparePanel } from "./ComparePanel";
import { StatsPanel } from "./StatsPanel";
import { ScrapeWizard } from "./ScrapeWizard";
import { PlaylistPicker } from "../playlists/PlaylistPicker";
import "./ManagePage.css";

const TRACKS_LIMIT = 2000;

export function ManagePage() {
  const playQueue = useApp((s) => s.playQueue);
  const queuePanelOpen = useApp((s) => s.queuePanelOpen);
  const lyricsPanelOpen = useApp((s) => s.lyricsPanelOpen);
  const setQueuePanelOpen = useApp((s) => s.setQueuePanelOpen);
  const setLyricsPanelOpen = useApp((s) => s.setLyricsPanelOpen);
  const sideOpen = queuePanelOpen || lyricsPanelOpen;
  const [root, setRoot] = useState<LibraryRoot | null | undefined>(undefined);
  const [tracks, setTracks] = useState<TrackRow[]>([]);
  const [missingOnly, setMissingOnly] = useState(false);
  const [unlinkedOnly, setUnlinkedOnly] = useState(false);
  const [favoriteOnly, setFavoriteOnly] = useState(false);
  const [query, setQuery] = useState("");
  /** 列表排序：默认曲名升序；点列头切换 */
  const [sortField, setSortField] = useState<TrackSortField>("title");
  const [sortDir, setSortDir] = useState<"asc" | "desc">("asc");
  const [scanning, setScanning] = useState(false);
  const [progress, setProgress] = useState<ScanProgress | null>(null);
  const [lastScan, setLastScan] = useState<ScanResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [selected, setSelected] = useState<Set<number>>(new Set());
  const [toast, setToast] = useState<string | null>(null);
  /** 批量「外挂 → 内嵌」进行中 */
  const [embedding, setEmbedding] = useState(false);
  const [embedProgress, setEmbedProgress] = useState<{ done: number; total: number } | null>(null);
  /** 批量创建快捷方式进行中 */
  const [shortcutting, setShortcutting] = useState(false);
  /** 喜爱对照键（过滤「仅喜爱」用；随切换心形实时变化） */
  const favKeys = useFavorites((s) => s.keys);
  const [scrapeTrack, setScrapeTrack] = useState<TrackRow | null>(null);
  const [pickerItems, setPickerItems] = useState<PlaylistAddItem[] | null>(null);
  const [compareId, setCompareId] = useState<number | null>(null);
  const [compareVersion, setCompareVersion] = useState(0);
  const [stats, setStats] = useState<LibraryStats | null>(null);
  const [archiveMap, setArchiveMap] = useState<Record<number, ArchiveStatus> | null>(null);
  const tableScrollRef = useRef<HTMLDivElement>(null);
  /** 曲目列表请求代次：扫描/筛选/写回并发刷新时丢弃过期响应 */
  const tracksSeqRef = useRef(0);

  const reloadRoot = useCallback(async () => {
    try {
      setRoot(await api.getLibraryRoot());
    } catch {
      setRoot(null);
    }
  }, []);

  const reloadTracks = useCallback(async () => {
    const seq = ++tracksSeqRef.current;
    try {
      // 统计与列表同刷：扫描/写回/刮削/补歌词后都会走到这里
      const [list, st] = await Promise.all([
        api.getTracks({
          missing_only: missingOnly,
          unlinked_only: unlinkedOnly,
          limit: TRACKS_LIMIT,
          sort: sortField,
          sort_dir: sortDir,
        }),
        api.getLibraryStats(),
      ]);
      if (seq !== tracksSeqRef.current) return;
      setTracks(list);
      setStats(st);
      setError(null);
      // 归档状态：全部曲目都查（繁体提示与关联无关；归档要求仍只对已关联曲目）
      const ids = list.map((t) => t.id);
      if (ids.length > 0) {
        const map = await api.archiveCheckBatch(ids).catch(() => null);
        if (seq === tracksSeqRef.current) setArchiveMap(map);
      } else {
        setArchiveMap(null);
      }
    } catch (e) {
      if (seq !== tracksSeqRef.current) return;
      // 失败保留旧列表（避免瞬时故障把表格清空），错误条单独提示
      setError(friendlyErr(e));
    }
  }, [missingOnly, unlinkedOnly, sortField, sortDir]);

  /** 点列头：同列切换升降序，换列则升序（纯事件处理，勿在 updater 里再 setState） */
  const toggleSort = useCallback(
    (field: TrackSortField) => {
      if (field === sortField) {
        setSortDir((d) => (d === "asc" ? "desc" : "asc"));
      } else {
        setSortField(field);
        setSortDir("asc");
      }
    },
    [sortField],
  );

  // 歌词子窗口保存后刷新列表（批量转内嵌结束后也发同一事件，只刷一次）
  useEffect(() => onLyricsSaved(() => void reloadTracks()), [reloadTracks]);

  // 喜爱对照键：过滤「仅喜爱」与心形共用同一份数据
  useEffect(() => {
    void useFavorites.getState().ensure();
  }, []);

  // 批量转内嵌进度（逐批发事件，避免大选择时无反馈）
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    void listen<{ done: number; total: number }>("lyrics://embed-progress", (e) => {
      if (!cancelled) setEmbedProgress(e.payload);
    }).then((f) => {
      if (cancelled) f();
      else unlisten = f;
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  useEffect(() => {
    void reloadRoot();
  }, [reloadRoot]);

  useEffect(() => {
    if (root) void reloadTracks();
  }, [root, reloadTracks]);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    (async () => {
      try {
        const u1 = await listen<ScanProgress>("scan://progress", (e) => {
          if (!cancelled) setProgress(e.payload);
        });
        const u2 = await listen<ScanResult>("scan://done", () => {
          if (!cancelled) void reloadTracks();
        });
        unlisten = () => {
          u1();
          u2();
        };
      } catch {
        /* events optional */
      }
    })();
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [reloadTracks]);

  const filtered = useMemo(() => {
    const q = query.trim();
    return tracks.filter((t) => {
      // 喜爱按路径对照（正斜杠 + 小写），与任意歌曲列表的心形同口径
      if (favoriteOnly && !favKeys.has(favKey(t.path))) return false;
      if (!q) return true;
      return (
        fieldHit(t.title, q) ||
        fieldHit(t.artist, q) ||
        fieldHit(t.album, q) ||
        fieldHit(t.filename, q) ||
        fieldHit(t.path, q)
      );
    });
  }, [tracks, query, favoriteOnly, favKeys]);

  /** 边栏底部操作对象：优先多选，否则当前激活行 */
  const actionTracks = useMemo(() => {
    if (selected.size > 0) return filtered.filter((t) => selected.has(t.id));
    if (notNil(compareId)) {
      const row = filtered.find((t) => t.id === compareId);
      return row ? [row] : [];
    }
    return [];
  }, [filtered, selected, compareId]);

  /** 当前激活的单曲（边栏刮削按钮） */
  const activeTrack = useMemo(
    () => (notNil(compareId) ? (filtered.find((t) => t.id === compareId) ?? null) : null),
    [filtered, compareId],
  );

  /** 批量转内嵌对象：所有所选曲目（后端逐首检查内嵌格式，已规范的自动跳过） */
  const embedCandidates = actionTracks;

  async function onInit(mode: "new" | "existing") {
    setError(null);
    try {
      if (mode === "new") {
        const parent = await open({ directory: true, multiple: false, title: "选择父目录" });
        if (!parent || Array.isArray(parent)) return;
        const name = await promptText("新建库文件夹名称", "AxMusic Library");
        if (!name) return;
        await api.initLibrary({ mode: "new", parent, name });
      } else {
        const path = await open({ directory: true, multiple: false, title: "选择已有目录作为库根" });
        if (!path || Array.isArray(path)) return;
        await api.initLibrary({ mode: "existing", path });
      }
      await reloadRoot();
    } catch (e) {
      setError(friendlyErr(e));
    }
  }

  async function onChangeRoot() {
    setError(null);
    const path = await open({ directory: true, multiple: false, title: "更换库根目录" });
    if (!path || Array.isArray(path)) return;
    try {
      await api.initLibrary({ mode: "existing", path });
      await reloadRoot();
      setSelected(new Set());
    } catch (e) {
      setError(friendlyErr(e));
    }
  }

  async function onRefresh() {
    setError(null);
    setScanning(true);
    setProgress(null);
    setLastScan(null);
    try {
      const r = await api.refreshScan();
      setLastScan(r);
      await reloadTracks();
      setSelected(new Set());
    } catch (e) {
      setError(friendlyErr(e));
    } finally {
      setScanning(false);
    }
  }

  async function onPlayAction() {
    if (actionTracks.length === 0) return;
    const items = actionTracks.map(trackRowToQueueItem);
    await playAllQueue(items);
  }

  function onPlaylistAction() {
    if (actionTracks.length === 0) return;
    setPickerItems(actionTracks.map(trackRowToAddItem));
  }

  /** 批量：为所选歌曲在指定目录创建快捷方式（便于整目录上传手机） */
  async function onShortcutAction() {
    if (shortcutting || actionTracks.length === 0) return;
    const settings = await api.getSettings().catch(() => null);
    const dir = await open({
      directory: true,
      multiple: false,
      title: "选择快捷方式保存目录",
      defaultPath: settings?.shortcut_dir ?? undefined,
    });
    if (!dir || Array.isArray(dir)) return;
    setShortcutting(true);
    setError(null);
    setToast(null);
    try {
      const r = await api.createTrackShortcuts(
        actionTracks.map((t) => t.id),
        dir,
      );
      // 记住目标目录，下次对话框默认打开
      void api.updateSettings({ shortcut_dir: dir }).catch(() => undefined);
      const parts = [`已创建 ${r.created} 个快捷方式`];
      if (r.skipped > 0) parts.push(`已存在跳过 ${r.skipped} 首`);
      if (r.failed > 0) parts.push(`失败 ${r.failed} 首`);
      setToast(parts.join(" · ") + (r.errors.length > 0 ? `。${r.errors[0]}` : ""));
    } catch (e) {
      setError(friendlyErr(e));
    } finally {
      setShortcutting(false);
    }
  }

  /** 批量：检查并标准化内嵌歌词（已规范跳过，不规范重写，无内嵌则从外挂写入） */
  async function onEmbedLyricsAction() {
    if (embedding || embedCandidates.length === 0) return;
    const ok = await confirmText(
      "标准化内嵌歌词",
      `将检查所选 ${embedCandidates.length} 首曲目的内嵌歌词：已规范的跳过；格式不规范（换行/时间戳/键名等）的按标准格式重写；没有内嵌但有外挂 .lrc 的写入内嵌。外挂文件保留不删。`,
    );
    if (!ok) return;
    setEmbedding(true);
    setEmbedProgress({ done: 0, total: embedCandidates.length });
    setError(null);
    setToast(null);
    try {
      const r = await api.lyricsEmbedSidecarBatch(embedCandidates.map((t) => t.id));
      const parts: string[] = [];
      if (r.embedded > 0) parts.push(`新内嵌 ${r.embedded} 首`);
      if (r.rewritten > 0) parts.push(`重写规范 ${r.rewritten} 首`);
      if (r.skipped_standard > 0) parts.push(`已规范跳过 ${r.skipped_standard} 首`);
      if (r.skipped_plain > 0) parts.push(`纯文本无时间轴 ${r.skipped_plain} 首`);
      if (r.skipped_no_source > 0) parts.push(`无歌词源 ${r.skipped_no_source} 首`);
      if (r.skipped_empty > 0) parts.push(`空歌词跳过 ${r.skipped_empty} 首`);
      if (r.failed > 0) parts.push(`失败 ${r.failed} 首`);
      setToast(
        (parts.join(" · ") || "所选曲目无需处理") +
          (r.errors.length > 0 ? `。${r.errors[0]}` : ""),
      );
    } catch (e) {
      setError(friendlyErr(e));
    } finally {
      setEmbedding(false);
      setEmbedProgress(null);
    }
  }

  // ── wizard ─────────────────────────────────────────────────────
  if (root === undefined) {
    return (
      <>
        <TopBar title="管理" />
        <div className={`page-scroll${sideOpen ? " queue-squeeze-self" : ""}`}>
          <div className="empty-state">加载中…</div>
        </div>
      </>
    );
  }

  if (root === null) {
    return (
      <>
        <TopBar title="管理" />
        <div className={`page-scroll${sideOpen ? " queue-squeeze-self" : ""}`}>
          <h2 className="display">设置库目录</h2>
          <p className="muted" style={{ maxWidth: 520, marginTop: -8 }}>
            洗库只面向库目录。新建一个文件夹，或选择已有音乐文件夹作为库根并初始化。之后手动放入音频，再「刷新扫描」。
          </p>
          <div className="wizard-actions">
            <button className="btn btn-primary wizard-btn" onClick={() => void onInit("new")}>
              <FolderPlus size={16} />
              新建目录
            </button>
            <button className="btn wizard-btn" onClick={() => void onInit("existing")}>
              <FolderSearch size={16} />
              选择已有目录
            </button>
          </div>
          {error && <div className="error-line">{error}</div>}
        </div>
      </>
    );
  }

  /** 表格空态：故障 / 筛选或搜索无结果 / 真空库 三种分开 */
  function renderEmptyPane() {
    if (error) {
      return (
        <div className="empty-state">
          <p className="muted">加载曲目失败：{error}</p>
          <button className="btn" onClick={() => void reloadTracks()}>
            重试
          </button>
        </div>
      );
    }
    if (tracks.length > 0 || (stats && stats.total_tracks > 0)) {
      const q = query.trim();
      const msg = q
        ? `没有匹配「${q}」的曲目`
        : favoriteOnly && !missingOnly && !unlinkedOnly
          ? "还没有标为喜爱的曲目（点行内心形即可标记）"
          : "没有符合当前筛选的曲目";
      return (
        <div className="empty-state">
          <p className="muted">{msg}</p>
        </div>
      );
    }
    return (
      <div className="empty-state">
        <p className="muted">
          库中还没有曲目。把 FLAC/MP3 手动放入库根，再点「刷新扫描」。
        </p>
        <button className="btn btn-primary" disabled={scanning} onClick={() => void onRefresh()}>
          刷新扫描
        </button>
      </div>
    );
  }

  // ── archive table ──────────────────────────────────────────────
  return (
    <>
      <TopBar
        title="管理"
        actions={
          <>
            <div className="manage-root mono tertiary" title={root.path}>
              库根：{root.path}
            </div>
            <button className="btn" disabled={embedding} onClick={() => void onChangeRoot()}>
              更换库根
            </button>
            <button
              className="btn btn-primary"
              disabled={scanning || embedding}
              onClick={() => void onRefresh()}
            >
              {scanning ? <Loader2 size={15} className="spin" /> : <ListRestart size={15} />}
              {scanning ? "扫描中…" : "刷新扫描"}
            </button>
          </>
        }
      />

      <div className="manage-body">
        <div
          className="manage-main"
          onPointerDown={() => {
            // 点左侧区域：收起播放列表/歌词，恢复本页右边栏
            if (sideOpen) {
              setQueuePanelOpen(false);
              setLyricsPanelOpen(false);
            }
          }}
        >
          <div className="manage-toolbar">
            <div className="manage-search">
              <Search size={14} className="tertiary" />
              <input
                placeholder="搜索曲目、歌手、专辑"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
              />
            </div>
            <div className="manage-chips">
              <button
                className={`chip${favoriteOnly ? " active" : ""}`}
                onClick={() => setFavoriteOnly((v) => !v)}
                title="只显示标了喜爱的歌曲（行内心形）"
              >
                <Heart
                  size={12}
                  fill={favoriteOnly ? "currentColor" : "none"}
                  strokeWidth={favoriteOnly ? 0 : 1.75}
                />
                仅喜爱
              </button>
              <button
                className={`chip${missingOnly ? " active" : ""}`}
                onClick={() => setMissingOnly((v) => !v)}
              >
                仅缺字段
              </button>
              <button
                className={`chip${unlinkedOnly ? " active" : ""}`}
                onClick={() => setUnlinkedOnly((v) => !v)}
                title="只看未关联 catalog 的曲目（待刮削）"
              >
                未关联
              </button>
              <span className="tertiary">
                共 {filtered.length} 首
                {stats && stats.total_tracks > tracks.length
                  ? ` · 仅显示前 ${tracks.length} 首（库共 ${stats.total_tracks} 首）`
                  : ""}
                {progress && scanning ? ` · ${progress.scanned}/${progress.totalFiles}` : ""}
                {embedProgress && embedding
                  ? ` · 转内嵌 ${embedProgress.done}/${embedProgress.total}`
                  : ""}
                {lastScan
                  ? ` · 新增 ${lastScan.added} 更新 ${lastScan.updated} 失败 ${lastScan.errors}`
                  : ""}
              </span>
            </div>
          </div>

          {(scanning || progress) && (
            <div className="scan-bar">
              <div
                className="scan-fill"
                style={{
                  width: `${progress ? (progress.scanned / Math.max(progress.totalFiles, 1)) * 100 : 8}%`,
                }}
              />
            </div>
          )}

          {embedding && embedProgress && (
            <div className="scan-bar">
              <div
                className="scan-fill"
                style={{
                  width: `${(embedProgress.done / Math.max(embedProgress.total, 1)) * 100}%`,
                }}
              />
            </div>
          )}

          {error && <div className="error-line manage-error">{error}</div>}
          {toast && (
            <div className="toast-line" onClick={() => setToast(null)}>
              {toast}
            </div>
          )}

          <div
            className="page-scroll manage-table-pane"
            ref={tableScrollRef}
            onClick={(e) => {
              // 点空白处取消选中（行内点击的 target 会落在 tr.row 内）
              if (isNil((e.target as HTMLElement).closest("tr.row"))) setCompareId(null);
            }}
          >
            {filtered.length === 0 ? (
              renderEmptyPane()
            ) : (
              <TrackTable
                rows={filtered}
                selected={selected}
                activeId={compareId}
                archiveMap={archiveMap}
                scrollRef={tableScrollRef}
                sortField={sortField}
                sortDir={sortDir}
                onSort={toggleSort}
                onSelectedChange={setSelected}
                onPlay={(row) => void playQueue([trackRowToQueueItem(row)], 0)}
                onActivate={(row) =>
                  // 再点已激活行 → 退出对比，右栏回到库统计
                  setCompareId((cur) => (cur === row.id ? null : row.id))
                }
              />
            )}
          </div>
        </div>

        {/* 播放列表/歌词激活时右栏让位（App 常驻 dock 覆盖），本栏只留占位宽度 */}
        <div className="manage-side">
          {!sideOpen && (
            <>
              <div className="manage-side-scroll">
                {notNil(compareId) ? (
                  <ComparePanel
                    key={`${compareId}-${compareVersion}`}
                    trackId={compareId}
                    onWritten={(msg) => {
                      setCompareVersion((v) => v + 1);
                      void reloadTracks();
                      if (msg) setToast(msg);
                    }}
                    onArchiveModeChanged={() => void reloadTracks()}
                    onSearchLyrics={() => {
                      const t = tracks.find((x) => x.id === compareId);
                      if (!t) return;
                      void openLyricsWindow({
                        id: t.id,
                        path: t.path,
                        title: t.title || t.filename,
                        artist: t.artist,
                        filename: t.filename,
                      });
                    }}
                    onScrape={() => {
                      if (activeTrack) setScrapeTrack(activeTrack);
                    }}
                  />
                ) : (
                  <StatsPanel stats={stats} onImported={() => void reloadTracks()} />
                )}
              </div>
              <div className="side-actions">
                <button
                  className="btn btn-primary"
                  disabled={actionTracks.length === 0}
                  title={actionTracks.length > 1 ? `播放所选 ${actionTracks.length} 首` : "播放"}
                  onClick={() => void onPlayAction()}
                >
                  <Play size={15} /> 播放
                </button>
                <button
                  className="btn"
                  disabled={actionTracks.length === 0}
                  title="加入歌单"
                  onClick={() => onPlaylistAction()}
                >
                  <ListPlus size={15} /> 歌单
                </button>
                <button
                  className="btn"
                  disabled={embedCandidates.length === 0 || embedding || scanning}
                  title={
                    embedding
                      ? `正在处理 ${embedProgress?.done ?? 0}/${embedProgress?.total ?? embedCandidates.length}`
                      : embedCandidates.length === 0
                        ? "先选中歌曲，再检查/规范化内嵌歌词"
                        : `检查所选 ${embedCandidates.length} 首的内嵌歌词：已规范跳过，不规范按标准格式重写，无内嵌则写入外挂 .lrc`
                  }
                  onClick={() => void onEmbedLyricsAction()}
                >
                  {embedding ? <Loader2 size={15} className="spin" /> : <FileInput size={15} />}
                  转内嵌
                </button>
                <button
                  className="btn"
                  disabled={actionTracks.length === 0 || shortcutting}
                  title={
                    shortcutting
                      ? "正在创建快捷方式…"
                      : actionTracks.length === 0
                        ? "先选中歌曲，再创建快捷方式到指定目录"
                        : `为所选 ${actionTracks.length} 首歌曲在指定目录创建快捷方式（便于批量上传手机）`
                  }
                  onClick={() => void onShortcutAction()}
                >
                  {shortcutting ? (
                    <Loader2 size={15} className="spin" />
                  ) : (
                    <FolderSymlink size={15} />
                  )}
                  快捷方式
                </button>
              </div>
            </>
          )}
        </div>
      </div>

      {scrapeTrack && (
        <ScrapeWizard
          track={scrapeTrack}
          onClose={() => setScrapeTrack(null)}
          onApplied={() => {
            void reloadTracks();
            setCompareVersion((v) => v + 1);
          }}
        />
      )}

      {pickerItems && (
        <PlaylistPicker
          items={pickerItems}
          onClose={() => setPickerItems(null)}
          onAdded={(name) => {
            setToast(`已加入「${name}」`);
            setPickerItems(null);
          }}
        />
      )}

    </>
  );
}
