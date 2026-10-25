import { listen } from "@tauri-apps/api/event";
import { isNil, notNil } from "../../lib/nil";
import { friendlyErr } from "../../lib/errors";
import { open } from "@tauri-apps/plugin-dialog";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { FolderPlus, FolderSearch, ListPlus, ListRestart, Loader2, Play, Search } from "lucide-react";

import { api, trackRowToAddItem, trackRowToQueueItem } from "../../lib/api";
import { fieldHit } from "../../lib/textNorm";
import type { ArchiveStatus, LibraryRoot, LibraryStats, PlaylistAddItem, ScanProgress, ScanResult, TrackRow, TrackSortField } from "../../lib/types";
import { onLyricsSaved, openLyricsWindow } from "../../lib/lyricsWindow";
import { promptText } from "../../lib/dialog";
import { playAllQueue, useApp } from "../../state/useApp";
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

  // 歌词子窗口保存后刷新列表
  useEffect(() => onLyricsSaved(() => void reloadTracks()), [reloadTracks]);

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
    if (!q) return tracks;
    return tracks.filter(
      (t) =>
        fieldHit(t.title, q) ||
        fieldHit(t.artist, q) ||
        fieldHit(t.album, q) ||
        fieldHit(t.filename, q) ||
        fieldHit(t.path, q),
    );
  }, [tracks, query]);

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

  /** 表格空态：故障 / 搜索无结果 / 真空库 三种分开 */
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
    if (tracks.length > 0) {
      return (
        <div className="empty-state">
          <p className="muted">没有匹配「{query}」的曲目</p>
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
            <button className="btn" onClick={() => void onChangeRoot()}>
              更换库根
            </button>
            <button className="btn btn-primary" disabled={scanning} onClick={() => void onRefresh()}>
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
