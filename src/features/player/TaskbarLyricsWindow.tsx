import { Pause, Play, SkipBack, SkipForward } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";

import { findLrcIndex, pickLyrics } from "./lrc";
import { api } from "../../lib/api";
import { BrandMark } from "../../components/BrandMark";
import { onLyricsSaved } from "../../lib/lyricsWindow";
import { clockNow, clockSyncFromSnapshot, createPlayClock } from "../../lib/playClock";
import type { LyricsCurrent } from "../../lib/types";
import { useApp } from "../../state/useApp";

import "./TaskbarLyricsWindow.css";

/** 缩放后内容宽度里给封面/内边距/按钮预留的逻辑像素 */
const PILL_PAD = 136;
const MIN_PILL = 420;
const MAX_PILL = 760;

/**
 * 任务栏歌词窗口（独立 WebView，由 Rust 嵌进任务栏）。
 * 当前行 + 下一行预览；悬停出播放控制；点击回到主窗口。
 */
export function TaskbarLyricsWindow() {
  const player = useApp((s) => s.player);
  const refreshPlayer = useApp((s) => s.refreshPlayer);
  const toggle = useApp((s) => s.toggle);
  const next = useApp((s) => s.next);
  const prev = useApp((s) => s.prev);

  const track = player?.track ?? null;
  const path = track?.path ?? "";
  const playing = player?.status === "Playing";
  const hasTrack = !!track;

  const [lyricState, setLyricState] = useState<{
    path: string;
    info: LyricsCurrent | null;
  }>({ path: "", info: null });
  const lyricInfo = lyricState.path === path ? lyricState.info : null;
  const lyrics = useMemo(() => {
    if (!lyricInfo) return { lines: [], plain: [], synced: false };
    return pickLyrics(lyricInfo.embedded, lyricInfo.sidecar, "sidecar");
  }, [lyricInfo]);

  const [lineIdx, setLineIdx] = useState(-1);
  const [cover, setCover] = useState<string | null>(null);
  const clockRef = useRef(createPlayClock());
  const lastPathRef = useRef("");
  const measureRef = useRef<HTMLDivElement>(null);
  const lastWidthRef = useRef(0);

  // 播放状态轮询（窗口独立，主壳的轮询不覆盖到这里）
  useEffect(() => {
    void refreshPlayer();
    const timer = window.setInterval(() => {
      if (!document.hidden) void refreshPlayer();
    }, 500);
    return () => window.clearInterval(timer);
  }, [refreshPlayer]);

  // 歌词载入：切歌先清空，避免旧句残影
  useEffect(() => {
    let cancelled = false;
    setLyricState({ path: "", info: null });
    setLineIdx(-1);
    if (!path) return;
    void api
      .lyricsCurrent(null, path)
      .then((info) => {
        if (!cancelled) setLyricState({ path, info });
      })
      .catch(() => {
        if (!cancelled) setLyricState({ path, info: null });
      });
    return () => {
      cancelled = true;
    };
  }, [path]);

  // 封面：切歌先清空，避免上一首封面残留
  useEffect(() => {
    let cancelled = false;
    setCover(null);
    if (!path) return;
    void api
      .trackCoverThumb(path)
      .then((url) => {
        if (!cancelled) setCover(url);
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, [path]);

  // 搜索歌词子窗口保存后刷新
  useEffect(() => {
    if (!path) return;
    return onLyricsSaved((t) => {
      if (t.path && t.path !== path) return;
      void api
        .lyricsCurrent(null, path)
        .then((info) => setLyricState({ path, info }))
        .catch(() => undefined);
    });
  }, [path]);

  // 播放时钟：轮询快照对时，rAF 外推当前行（与满窗/迷你模式同一套）
  useEffect(() => {
    const force = path !== lastPathRef.current;
    lastPathRef.current = path;
    clockSyncFromSnapshot(clockRef.current, player?.position_ms ?? 0, playing, { force });
  }, [player?.position_ms, playing, path]);

  useEffect(() => {
    let raf = 0;
    let last = -2;
    const paint = () => {
      raf = requestAnimationFrame(paint);
      const idx = lyrics.synced ? findLrcIndex(lyrics.lines, clockNow(clockRef.current)) : -1;
      if (idx !== last) {
        last = idx;
        setLineIdx(idx);
      }
    };
    raf = requestAnimationFrame(paint);
    return () => cancelAnimationFrame(raf);
  }, [lyrics]);

  const noLyrics =
    !!path && lyricState.path === path && lyrics.lines.length === 0;
  const title = track?.title || "未在播放";

  // LRC 里空文本行是间奏标记：当前行保留上一句，下一行跳过空行取下一句
  const { currentText, nextText } = useMemo(() => {
    if (!lyrics.synced || lyrics.lines.length === 0) {
      return {
        currentText: hasTrack ? title : "未在播放",
        nextText: noLyrics ? "暂无歌词" : "",
      };
    }
    let cur = lineIdx;
    while (cur >= 0 && !lyrics.lines[cur].text.trim()) cur -= 1;
    let nxt = lineIdx + 1;
    while (nxt < lyrics.lines.length && !lyrics.lines[nxt].text.trim()) nxt += 1;
    return {
      currentText: cur >= 0 ? lyrics.lines[cur].text : hasTrack ? title : "未在播放",
      nextText: lyrics.lines[nxt]?.text ?? "",
    };
  }, [lyrics, lineIdx, hasTrack, noLyrics, title]);

  // 按两行文本的自然宽度申请窗口宽度（物理像素），房间只占内容需要的那一段
  useEffect(() => {
    const el = measureRef.current;
    if (!el) return;
    const textWidth = Math.ceil(el.getBoundingClientRect().width);
    const cssWidth = Math.min(
      MAX_PILL,
      Math.max(MIN_PILL, textWidth + PILL_PAD),
    );
    const physical = Math.round(cssWidth * window.devicePixelRatio);
    if (physical !== lastWidthRef.current) {
      lastWidthRef.current = physical;
      void api.taskbarLyricsResize(physical).catch(() => undefined);
    }
  }, [currentText, nextText]);

  function runControl(fn: () => Promise<void>) {
    return (e: React.MouseEvent) => {
      e.stopPropagation();
      void fn().catch(() => undefined);
    };
  }

  return (
    <div
      className="taskbar-lyrics-root"
      onMouseDown={(e) => e.preventDefault()}
    >
      <button
        type="button"
        className="taskbar-lyrics-cover"
        title="回到正常模式"
        aria-label="回到正常模式"
        onClick={(e) => {
          e.stopPropagation();
          // 命令内部会关闭本窗口并还原主窗口；窗口销毁后 invoke 可能不返回，忽略即可
          void api.taskbarLyricsSet(false).catch(() => undefined);
        }}
      >
        {cover ? (
          <img src={cover} alt="" draggable={false} />
        ) : (
          <BrandMark size={22} />
        )}
      </button>

      <div className="taskbar-lyrics-lines">
        <div className="taskbar-lyrics-current" title={currentText}>
          {currentText}
        </div>
        <div className="taskbar-lyrics-next" title={nextText}>
          {nextText || "\u00a0"}
        </div>
      </div>

      <div className="taskbar-lyrics-actions">
        <button
          type="button"
          className="taskbar-lyrics-btn"
          title="上一首"
          aria-label="上一首"
          disabled={!hasTrack}
          onClick={runControl(prev)}
        >
          <SkipBack size={13} fill="currentColor" />
        </button>
        <button
          type="button"
          className="taskbar-lyrics-btn taskbar-lyrics-play"
          title={playing ? "暂停" : "播放"}
          aria-label={playing ? "暂停" : "播放"}
          disabled={!hasTrack && (player?.queue?.length ?? 0) === 0}
          onClick={runControl(toggle)}
        >
          {playing ? (
            <Pause size={14} fill="currentColor" />
          ) : (
            <Play size={14} fill="currentColor" />
          )}
        </button>
        <button
          type="button"
          className="taskbar-lyrics-btn"
          title="下一首"
          aria-label="下一首"
          disabled={!hasTrack}
          onClick={runControl(next)}
        >
          <SkipForward size={13} fill="currentColor" />
        </button>
      </div>

      <div className="taskbar-lyrics-measure" ref={measureRef} aria-hidden>
        <span className="taskbar-lyrics-current">{currentText}</span>
        <span className="taskbar-lyrics-next">{nextText || "\u00a0"}</span>
      </div>
    </div>
  );
}
