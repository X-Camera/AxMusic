import { create } from "zustand";

import { api } from "../lib/api";
import { friendlyErr } from "../lib/errors";
import type { PlayerSnapshot, QueueItem, RepeatMode, RouteId, TrackInfo } from "../lib/types";

interface AppState {
  route: RouteId;
  setRoute: (r: RouteId) => void;
  /** 待打开的歌手名（统计页头像点击 → 歌手页定位） */
  pendingArtist: string | null;
  /** 跳到歌手页并打开指定歌手 */
  requestOpenArtist: (name: string) => void;
  clearPendingArtist: () => void;
  /** 满窗播放模式（封面点开 / 缩回关闭） */
  fullPlayer: boolean;
  setFullPlayer: (v: boolean) => void;
  /** mini 模式（主窗缩成桌面角玻璃小卡 / 回到默认） */
  miniMode: boolean;
  setMiniMode: (v: boolean) => void;
  /** 任务栏歌词开关（独立窗口，状态来自设置） */
  taskbarLyrics: boolean;
  setTaskbarLyrics: (v: boolean) => void;
  /** 播放列表右边栏（迷你条按钮切换；管理/设置点左区自动收起） */
  queuePanelOpen: boolean;
  setQueuePanelOpen: (v: boolean) => void;
  toggleQueuePanel: () => void;
  /** 主页歌词右边栏（与播放列表同逻辑；同开时上下等分） */
  lyricsPanelOpen: boolean;
  setLyricsPanelOpen: (v: boolean) => void;
  toggleLyricsPanel: () => void;
  player: PlayerSnapshot | null;
  refreshing: boolean;
  /** 引擎上报的播放错误（快照取出即清，这里自增序号保证同文案也能再弹） */
  playerError: { msg: string; seq: number } | null;
  clearPlayerError: () => void;
  setPlayer: (p: PlayerSnapshot | null) => void;
  refreshPlayer: () => Promise<void>;
  playPath: (path: string) => Promise<void>;
  playQueue: (items: QueueItem[], start: number) => Promise<void>;
  /** 追加到当前播放队列（排队等播放，不打断当前曲；同 path 去重） */
  enqueue: (items: QueueItem[]) => Promise<void>;
  /** 移出队列第 index 首；若是当前曲则续播下一首或停 */
  removeQueueAt: (index: number) => Promise<void>;
  toggle: () => Promise<void>;
  next: () => Promise<void>;
  prev: () => Promise<void>;
  seek: (ms: number) => Promise<void>;
  setVolume: (v: number) => Promise<void>;
  setShuffle: (on: boolean) => Promise<void>;
  setRepeat: (r: RepeatMode) => Promise<void>;
}

const emptyReplayGain = () => ({
  active: false,
  applied_gain_db: 0,
  source: "none" as const,
  track_gain_db: null,
  album_gain_db: null,
  track_peak: null,
  album_peak: null,
  peak_limited: false,
  requested_gain_db: 0,
});

const emptyPlayer = (): PlayerSnapshot => ({
  status: "Stopped",
  position_ms: 0,
  duration_ms: 0,
  volume: 0.8,
  track: null,
  queue: [],
  queue_index: null,
  shuffle: false,
  repeat: "off",
  replaygain: emptyReplayGain(),
  error: null,
});

/** 播放器操作序号：轮询结果不得覆盖更新的点播/控制操作 */
let playerRev = 0;
/** 在途控制写入数：写入过程中轮询直接跳过，避免旧快照回写 */
let writesInFlight = 0;

/** 错误透传成 toast（快照取出即清，与轮询同一通道；同文案可再弹） */
function pushPlayerError(msg: string) {
  useApp.setState((s) => ({ playerError: { msg, seq: (s.playerError?.seq ?? 0) + 1 } }));
}

/** 快照携带的引擎错误：点播/切歌的返回快照同样要弹，不只是轮询 */
function surfaceSnapshotError(p: PlayerSnapshot | null) {
  if (p?.error) pushPlayerError(p.error);
}

function beginWrite(): number {
  writesInFlight += 1;
  playerRev += 1;
  return playerRev;
}

function endWrite() {
  writesInFlight = Math.max(0, writesInFlight - 1);
}

function queueItemToTrack(item: QueueItem): TrackInfo {
  return {
    path: item.path,
    title: item.title,
    duration_ms: item.duration_ms,
    // 0 = 未知（QueueItem 不携带音频参数），UI 不得渲染成 0 kHz / 2 声道
    sample_rate: 0,
    channels: 0,
  };
}

export const useApp = create<AppState>((set, get) => ({
  route: "albums",
  setRoute: (route) => set({ route }),
  pendingArtist: null,
  requestOpenArtist: (name) => set({ pendingArtist: name, route: "artists" }),
  clearPendingArtist: () => set({ pendingArtist: null }),
  fullPlayer: false,
  setFullPlayer: (fullPlayer) => set({ fullPlayer }),
  miniMode: false,
  setMiniMode: (miniMode) => set({ miniMode }),
  taskbarLyrics: false,
  setTaskbarLyrics: (taskbarLyrics) => set({ taskbarLyrics }),
  queuePanelOpen: false,
  setQueuePanelOpen: (queuePanelOpen) => set({ queuePanelOpen }),
  toggleQueuePanel: () => set((s) => ({ queuePanelOpen: !s.queuePanelOpen })),
  lyricsPanelOpen: false,
  setLyricsPanelOpen: (lyricsPanelOpen) => set({ lyricsPanelOpen }),
  toggleLyricsPanel: () => set((s) => ({ lyricsPanelOpen: !s.lyricsPanelOpen })),
  player: null,
  refreshing: false,
  playerError: null,
  clearPlayerError: () => set({ playerError: null }),
  setPlayer: (p) => set({ player: p }),
  refreshPlayer: async () => {
    if (get().refreshing || writesInFlight > 0) return;
    set({ refreshing: true });
    const rev = playerRev;
    try {
      const p = await api.getPlayerState();
      // 错误透传独立于快照回写守卫：哪怕本次快照被丢弃，错误也不能丢
      if (p.error) {
        set((s) => ({ playerError: { msg: p.error!, seq: (s.playerError?.seq ?? 0) + 1 } }));
      }
      if (rev === playerRev && writesInFlight === 0) set({ player: p });
    } catch {
      /* keep last */
    } finally {
      set({ refreshing: false });
    }
  },
  playPath: async (path) => {
    const rev = beginWrite();
    try {
      const p = await api.playFile(path);
      surfaceSnapshotError(p);
      if (rev === playerRev) set({ player: p });
    } catch (e) {
      // 调用失败别静默（void 调用点接不到 rejection）
      pushPlayerError(friendlyErr(e));
    } finally {
      endWrite();
    }
  },
  playQueue: async (items, start) => {
    const rev = beginWrite();
    try {
      const item = items[start];
      if (item) {
        // 先乐观对准本次点击，避免轮询旧快照把界面拨回上一首
        const prev = get().player;
        set({
          player: {
            status: "Playing",
            position_ms: 0,
            duration_ms: item.duration_ms,
            volume: prev?.volume ?? 0.8,
            track: queueItemToTrack(item),
            queue: items,
            queue_index: start,
            shuffle: prev?.shuffle ?? false,
            repeat: prev?.repeat ?? "off",
            // 乐观帧先不带增益，等后端快照回填（避免旧曲标识残留）
            replaygain: emptyReplayGain(),
            error: null,
          },
        });
      }
      const p = await api.playQueue(items, start);
      surfaceSnapshotError(p);
      if (rev === playerRev) set({ player: p });
    } catch (e) {
      // 队列全失效等失败别静默（void 调用点接不到 rejection）
      pushPlayerError(friendlyErr(e));
    } finally {
      endWrite();
    }
  },
  enqueue: async (items) => {
    const rev = beginWrite();
    try {
      const prev = get().player;
      if (prev) {
        const paths = new Set(prev.queue.map((q) => q.path));
        const add = items.filter((i) => !paths.has(i.path));
        if (add.length > 0) {
          set({ player: { ...prev, queue: [...prev.queue, ...add] } });
        }
      }
      const p = await api.playerEnqueue(items);
      surfaceSnapshotError(p);
      if (rev === playerRev) set({ player: p });
    } finally {
      endWrite();
    }
  },
  removeQueueAt: async (index) => {
    const rev = beginWrite();
    try {
      const p = await api.playerRemoveAt(index);
      surfaceSnapshotError(p);
      if (rev === playerRev) set({ player: p });
    } finally {
      endWrite();
    }
  },
  toggle: async () => {
    const rev = beginWrite();
    try {
      const p = await api.playerToggle();
      surfaceSnapshotError(p);
      if (rev === playerRev) set({ player: p });
    } finally {
      endWrite();
    }
  },
  next: async () => {
    const rev = beginWrite();
    try {
      const p = await api.playerNext();
      surfaceSnapshotError(p);
      if (rev === playerRev) set({ player: p });
    } finally {
      endWrite();
    }
  },
  prev: async () => {
    const rev = beginWrite();
    try {
      const p = await api.playerPrev();
      surfaceSnapshotError(p);
      if (rev === playerRev) set({ player: p });
    } finally {
      endWrite();
    }
  },
  seek: async (ms) => {
    const rev = beginWrite();
    // 乐观对准目标进度；失败/越界以服务端为准回退
    const prev = get().player;
    const prevPos = prev?.position_ms ?? 0;
    if (prev) set({ player: { ...prev, position_ms: ms } });
    try {
      const p = await api.playerSeek(ms);
      surfaceSnapshotError(p);
      // 以服务端快照为准（越界会被钳制），不强行回显目标
      if (rev === playerRev) set({ player: p });
    } catch {
      // 只回退进度字段，避免冲掉并发控制的其它结果
      if (rev === playerRev) {
        set((s) => (s.player ? { player: { ...s.player, position_ms: prevPos } } : s));
      }
    } finally {
      endWrite();
    }
  },
  setVolume: async (v) => {
    const rev = beginWrite();
    try {
      const p = await api.playerSetVolume(v);
      surfaceSnapshotError(p);
      if (rev === playerRev) set({ player: p ?? { ...emptyPlayer(), volume: v } });
    } finally {
      endWrite();
    }
  },
  setShuffle: async (on) => {
    const rev = beginWrite();
    try {
      const p = await api.playerSetShuffle(on);
      surfaceSnapshotError(p);
      if (rev === playerRev) {
        set({
          player: p ?? {
            ...(get().player ?? emptyPlayer()),
            shuffle: on,
          },
        });
      }
    } finally {
      endWrite();
    }
  },
  setRepeat: async (r) => {
    const rev = beginWrite();
    try {
      const p = await api.playerSetRepeat(r);
      surfaceSnapshotError(p);
      if (rev === playerRev) {
        set({
          player: p ?? {
            ...(get().player ?? emptyPlayer()),
            repeat: r,
          },
        });
      }
    } finally {
      endWrite();
    }
  },
}));

/**
 * 播放全部：整列表替换队列起播。
 * 随机开启时首曲随机挑一首（否则总是第一首，像随机没生效）；未开启仍从第一首按序播。
 * 点单曲 / 点队列行等「指定某首起播」的入口请走 playQueue(items, index)，不受此影响。
 */
export async function playAllQueue(items: QueueItem[]): Promise<void> {
  if (items.length === 0) return;
  const st = useApp.getState();
  // 冷启动快照未就绪时兜底问一次引擎，避免 shuffle 状态缺失导致又总是第一首
  let shuffleOn = !!st.player?.shuffle;
  if (!st.player) {
    try {
      shuffleOn = (await api.getPlayerState()).shuffle;
    } catch {
      /* 查询失败按未随机处理 */
    }
  }
  const start =
    shuffleOn && items.length > 1 ? Math.floor(Math.random() * items.length) : 0;
  await st.playQueue(items, start);
}
