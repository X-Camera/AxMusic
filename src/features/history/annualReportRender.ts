/**
 * 年度报告海报渲染器（Canvas 2D，支持 16:9 1920×1080 / 1:1 1440×1440 / 9:16 1080×1920）。
 *
 * 预览与导出共用同一套绘制：`t` 为入场动画进度（导出传 1）。
 * 不依赖 React / Tauri，便于独立自检。
 */
import type {
  AnnualAlbum,
  AnnualReport,
  DailyListen,
  ListenEvent,
  TopListenItem,
} from "../../lib/types";

export const POSTER_W = 1080;
export const POSTER_H = 1920;
/** 总结图默认尺寸常量（竖版 9:16，兼容保留） */
export const SUMMARY_W = 1080;
export const SUMMARY_H = 1920;

export type PosterRatio = "9:16" | "1:1" | "16:9";
/** @deprecated 统一用 PosterRatio（报告页与总结图共用同一比例） */
export type SummaryRatio = PosterRatio;

export const POSTER_SIZES: Record<PosterRatio, { w: number; h: number }> = {
  "9:16": { w: 1080, h: 1920 },
  "1:1": { w: 1440, h: 1440 },
  "16:9": { w: 1920, h: 1080 },
};

export const SUMMARY_SIZES = POSTER_SIZES;

export function getPosterSize(ratio: PosterRatio): { w: number; h: number } {
  return POSTER_SIZES[ratio] ?? POSTER_SIZES["16:9"];
}

export function getSummarySize(ratio: SummaryRatio): { w: number; h: number } {
  return getPosterSize(ratio);
}

const M = 88;
const CW = POSTER_W - M * 2;

const DISPLAY_FONT =
  '"Segoe UI Variable Display", "Segoe UI", "Microsoft YaHei UI", "Microsoft YaHei", sans-serif';
const UI_FONT = '"Segoe UI", "Microsoft YaHei UI", "Microsoft YaHei", sans-serif';

type RGB = [number, number, number];

const INK: RGB = [242, 245, 250];
const INK_2: RGB = [174, 182, 197];
const INK_3: RGB = [124, 133, 150];

export type AnnualPageKind =
  | "cover"
  | "overview"
  | "top-song"
  | "top-songs"
  | "top-artist"
  | "album"
  | "clock"
  | "calendar"
  | "decade"
  | "first-last"
  | "ending";

export const ANNUAL_PAGE_LABELS: Record<AnnualPageKind, string> = {
  cover: "封面",
  overview: "全年回顾",
  "top-song": "年度单曲",
  "top-songs": "年度歌单",
  "top-artist": "年度歌手",
  album: "年度专辑",
  clock: "音乐生物钟",
  calendar: "音乐日历",
  decade: "年代偏好",
  "first-last": "首尾曲",
  ending: "结尾",
};

export interface AnnualAssets {
  /** path → 已解码图片（封面加载失败则无此键） */
  covers: Map<string, HTMLImageElement>;
}

export interface AnnualDerived {
  year: number;
  totalMs: number;
  totalPlays: number;
  uniqueTracks: number;
  uniqueArtists: number;
  uniqueAlbums: number;
  daysListened: number;
  longestStreak: number;
  bestDay: DailyListen | null;
  newTracks: number;
  hoursInt: number;
  minutesInt: number;
  underHour: boolean;
  totalText: string;
  peakHour: number;
  peakPlays: number;
  lateNightPlays: number;
  lateNightMs: number;
  lateNightShare: number;
  topTrack: TopListenItem | null;
  topArtist: TopListenItem | null;
  topAlbum: AnnualAlbum | null;
  loopCount: number | null;
  artistShare: number;
  firstEvent: ListenEvent | null;
  lastEvent: ListenEvent | null;
  decades: {
    decade: number;
    label: string;
    plays: number;
    total_ms: number;
    ratio: number;
    share: number;
  }[];
  favoriteDecade: number | null;
  dailyByDate: Map<string, DailyListen>;
}

interface Palette {
  accent: RGB;
}

interface Scene {
  ctx: CanvasRenderingContext2D;
  P: Palette;
  d: AnnualDerived;
  data: AnnualReport;
  assets: AnnualAssets;
  t: number;
}

// ── 派生数据 ────────────────────────────────────────────────────────

const NF = new Intl.NumberFormat("zh-CN");

function fmtInt(n: number): string {
  return NF.format(Math.max(0, Math.round(n)));
}

function pad2(n: number): string {
  return n.toString().padStart(2, "0");
}

/** 时长文案：83 小时 42 分 / 42 分钟（0 显示 0 分钟） */
export function formatListenDuration(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return "0 分钟";
  const totalMin = Math.max(1, Math.round(ms / 60000));
  const h = Math.floor(totalMin / 60);
  const m = totalMin % 60;
  if (h > 0) return m > 0 ? `${h} 小时 ${m} 分` : `${h} 小时`;
  return `${totalMin} 分钟`;
}

function dayNumber(dateStr: string): number {
  const [y, m, d] = dateStr.split("-").map(Number);
  return Math.floor(Date.UTC(y, m - 1, d) / 86400000);
}

function dayOfYear(dt: Date): number {
  const start = new Date(dt.getFullYear(), 0, 1);
  return Math.floor((dt.getTime() - start.getTime()) / 86400000) + 1;
}

function isLeapYear(year: number): boolean {
  return new Date(year, 1, 29).getMonth() === 1;
}

function fmtMonthDay(ts: number): string {
  const dt = new Date(ts);
  return `${dt.getMonth() + 1} 月 ${dt.getDate()} 日`;
}

function fmtMonthDayTime(ts: number): string {
  const dt = new Date(ts);
  return `${dt.getMonth() + 1} 月 ${dt.getDate()} 日 ${pad2(dt.getHours())}:${pad2(dt.getMinutes())}`;
}

function fmtDateFull(dt: Date): string {
  return `${dt.getFullYear()}-${pad2(dt.getMonth() + 1)}-${pad2(dt.getDate())}`;
}

export function deriveAnnual(data: AnnualReport, year: number): AnnualDerived {
  const daily = [...data.daily].sort((a, b) => a.date.localeCompare(b.date));
  let longestStreak = 0;
  let run = 0;
  let prevDay = Number.NEGATIVE_INFINITY;
  for (const day of daily) {
    const n = dayNumber(day.date);
    run = n === prevDay + 1 ? run + 1 : 1;
    longestStreak = Math.max(longestStreak, run);
    prevDay = n;
  }

  let bestDay: DailyListen | null = null;
  for (const day of daily) {
    if (
      !bestDay ||
      day.total_ms > bestDay.total_ms ||
      (day.total_ms === bestDay.total_ms && day.plays > bestDay.plays)
    ) {
      bestDay = day;
    }
  }

  let peakHour = -1;
  let peakPlays = 0;
  data.hour_hist.forEach((n, h) => {
    if (n > peakPlays) {
      peakPlays = n;
      peakHour = h;
    }
  });

  const totalMs = data.summary.total_ms;
  const totalMinutes = Math.round(totalMs / 60000);
  const hoursInt = Math.floor(totalMinutes / 60);
  const minutesInt = totalMinutes % 60;

  const topTrack = data.top_tracks[0] ?? null;
  const topArtist = data.top_artists[0] ?? null;
  const topAlbum = data.top_albums[0] ?? null;

  const maxDecadeMs = Math.max(1, ...data.decades.map((d) => d.total_ms));
  const decades = [...data.decades]
    .sort((a, b) => (a.decade === 0 ? 1 : 0) - (b.decade === 0 ? 1 : 0) || a.decade - b.decade)
    .map((d) => ({
      decade: d.decade,
      label: d.decade > 0 ? `${d.decade} 年代` : "年代未知",
      plays: d.plays,
      total_ms: d.total_ms,
      ratio: d.total_ms / maxDecadeMs,
      share: totalMs > 0 ? d.total_ms / totalMs : 0,
    }));
  const favorite = data.decades
    .filter((d) => d.decade > 0 && d.total_ms > 0)
    .sort((a, b) => b.total_ms - a.total_ms)[0];

  return {
    year,
    totalMs,
    totalPlays: data.summary.total_plays,
    uniqueTracks: data.summary.unique_tracks,
    uniqueArtists: data.summary.unique_artists,
    uniqueAlbums: data.summary.unique_albums,
    daysListened: daily.length,
    longestStreak,
    bestDay,
    newTracks: data.new_tracks,
    hoursInt,
    minutesInt,
    underHour: hoursInt <= 0,
    totalText: formatListenDuration(totalMs),
    peakHour,
    peakPlays,
    lateNightPlays: data.late_night_plays,
    lateNightMs: data.late_night_ms,
    lateNightShare: data.summary.total_plays > 0 ? data.late_night_plays / data.summary.total_plays : 0,
    topTrack,
    topArtist,
    topAlbum,
    loopCount:
      topTrack && topTrack.track_duration_ms > 0
        ? Math.max(1, Math.round(topTrack.total_ms / topTrack.track_duration_ms))
        : null,
    artistShare: topArtist && totalMs > 0 ? topArtist.total_ms / totalMs : 0,
    firstEvent: data.first_event,
    lastEvent: data.last_event,
    decades,
    favoriteDecade: favorite ? favorite.decade : null,
    dailyByDate: new Map(daily.map((d) => [d.date, d])),
  };
}

/** 有数据才出现的页面（专辑/年代页可为空） */
export function annualPageKinds(data: AnnualReport, d: AnnualDerived): AnnualPageKind[] {
  const pages: AnnualPageKind[] = ["cover", "overview"];
  if (d.topTrack) pages.push("top-song");
  if (data.top_tracks.length >= 3) pages.push("top-songs");
  if (d.topArtist) pages.push("top-artist");
  if (d.topAlbum) pages.push("album");
  pages.push("clock", "calendar");
  if (d.favoriteDecade != null) pages.push("decade");
  pages.push("first-last", "ending");
  return pages;
}

// ── 颜色与基础绘制 ──────────────────────────────────────────────────

function hexToRgb(hex: string): RGB | null {
  const m = hex.trim().match(/^#?([0-9a-f]{6})$/i);
  if (!m) return null;
  const n = parseInt(m[1], 16);
  return [(n >> 16) & 255, (n >> 8) & 255, n & 255];
}

function rgba(c: RGB, a: number): string {
  return `rgba(${c[0]}, ${c[1]}, ${c[2]}, ${a})`;
}

function mix(a: RGB, b: RGB, t: number): RGB {
  const k = Math.min(1, Math.max(0, t));
  return [
    Math.round(a[0] + (b[0] - a[0]) * k),
    Math.round(a[1] + (b[1] - a[1]) * k),
    Math.round(a[2] + (b[2] - a[2]) * k),
  ];
}

function mulberry32(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

function rr(
  ctx: CanvasRenderingContext2D,
  x: number,
  y: number,
  w: number,
  h: number,
  r: number,
) {
  const rad = Math.max(0, Math.min(r, w / 2, h / 2));
  ctx.beginPath();
  ctx.moveTo(x + rad, y);
  ctx.arcTo(x + w, y, x + w, y + h, rad);
  ctx.arcTo(x + w, y + h, x, y + h, rad);
  ctx.arcTo(x, y + h, x, y, rad);
  ctx.arcTo(x, y, x + w, y, rad);
  ctx.closePath();
}

function setFont(ctx: CanvasRenderingContext2D, size: number, weight = 400, display = false) {
  ctx.font = `${weight} ${size}px ${display ? DISPLAY_FONT : UI_FONT}`;
}

function ellipsize(ctx: CanvasRenderingContext2D, s: string, maxWidth: number): string {
  if (!s || ctx.measureText(s).width <= maxWidth) return s;
  let lo = 0;
  let hi = s.length;
  while (lo < hi) {
    const mid = Math.ceil((lo + hi) / 2);
    if (ctx.measureText(`${s.slice(0, mid)}…`).width <= maxWidth) lo = mid;
    else hi = mid - 1;
  }
  return lo > 0 ? `${s.slice(0, lo)}…` : "…";
}

interface TextOpts {
  size: number;
  weight?: number;
  color?: string;
  align?: CanvasTextAlign;
  baseline?: CanvasTextBaseline;
  display?: boolean;
  maxWidth?: number;
  alpha?: number;
}

function text(
  ctx: CanvasRenderingContext2D,
  s: string,
  x: number,
  y: number,
  o: TextOpts,
) {
  setFont(ctx, o.size, o.weight ?? 400, o.display ?? false);
  ctx.fillStyle = o.color ?? rgba(INK, 1);
  ctx.textAlign = o.align ?? "left";
  ctx.textBaseline = o.baseline ?? "alphabetic";
  const prev = ctx.globalAlpha;
  if (o.alpha != null) ctx.globalAlpha = prev * o.alpha;
  ctx.fillText(o.maxWidth ? ellipsize(ctx, s, o.maxWidth) : s, x, y);
  ctx.globalAlpha = prev;
}

/** 入场：start 为 0–1 时间点；失败/未到则不画。 */
function reveal(
  ctx: CanvasRenderingContext2D,
  t: number,
  start: number,
  draw: () => void,
  dy = 26,
  dur = 0.34,
) {
  const p = Math.min(1, Math.max(0, (t - start) / dur));
  if (p <= 0) return;
  const e = 1 - Math.pow(1 - p, 3);
  ctx.save();
  ctx.globalAlpha *= e;
  ctx.translate(0, (1 - e) * dy);
  draw();
  ctx.restore();
}

function glow(
  ctx: CanvasRenderingContext2D,
  cx: number,
  cy: number,
  r: number,
  color: RGB,
  alpha: number,
) {
  const g = ctx.createRadialGradient(cx, cy, 0, cx, cy, r);
  g.addColorStop(0, rgba(color, alpha));
  g.addColorStop(1, rgba(color, 0));
  ctx.fillStyle = g;
  ctx.fillRect(cx - r, cy - r, r * 2, r * 2);
}

function drawBackdrop(
  ctx: CanvasRenderingContext2D,
  P: Palette,
  rich = false,
  width = POSTER_W,
  height = POSTER_H,
) {
  const g = ctx.createLinearGradient(0, 0, 0, height);
  g.addColorStop(0, "#080a10");
  g.addColorStop(0.46, "#0b0e15");
  g.addColorStop(1, rgba(mix(P.accent, [7, 9, 14], 0.84), 1));
  ctx.fillStyle = g;
  ctx.fillRect(0, 0, width, height);

  glow(ctx, width * 0.14, height * 0.01, width * 0.95, P.accent, rich ? 0.24 : 0.15);
  glow(ctx, width * 1.02, height * 0.64, width * 0.8, P.accent, 0.1);
  if (rich) glow(ctx, width * 0.84, height * 0.1, width * 0.55, P.accent, 0.12);

  const rand = mulberry32(2026);
  for (let i = 0; i < 44; i++) {
    const x = rand() * width;
    const y = rand() * height;
    const r = 0.6 + rand() * 1.8;
    ctx.fillStyle = rgba([255, 255, 255], 0.03 + rand() * 0.05);
    ctx.beginPath();
    ctx.arc(x, y, r, 0, Math.PI * 2);
    ctx.fill();
  }

  const vg = ctx.createLinearGradient(0, height * 0.52, 0, height);
  vg.addColorStop(0, "rgba(0,0,0,0)");
  vg.addColorStop(1, "rgba(0,0,0,0.32)");
  ctx.fillStyle = vg;
  ctx.fillRect(0, height * 0.52, width, height * 0.48);
}

function drawTopChrome(ctx: CanvasRenderingContext2D, P: Palette, year: number) {
  ctx.save();
  ctx.fillStyle = rgba(P.accent, 1);
  ctx.beginPath();
  ctx.arc(M + 5, 100, 5, 0, Math.PI * 2);
  ctx.fill();
  text(ctx, "AxMusic", M + 22, 108, {
    size: 24,
    weight: 600,
    display: true,
    color: rgba(INK, 0.62),
  });
  text(ctx, String(year), POSTER_W - M, 108, {
    size: 24,
    weight: 600,
    display: true,
    color: rgba(INK, 0.45),
    align: "right",
  });
  ctx.restore();
}

function drawFooter(
  ctx: CanvasRenderingContext2D,
  year: number,
  index: number,
  count: number,
) {
  ctx.strokeStyle = "rgba(255,255,255,0.08)";
  ctx.lineWidth = 1;
  ctx.beginPath();
  ctx.moveTo(M, 1812);
  ctx.lineTo(POSTER_W - M, 1812);
  ctx.stroke();
  text(ctx, `年度听歌报告 · ${year}`, M, 1852, { size: 21, color: rgba(INK, 0.32) });
  text(ctx, `${pad2(index + 1)} / ${pad2(count)}`, POSTER_W - M, 1852, {
    size: 21,
    color: rgba(INK, 0.32),
    align: "right",
    display: true,
  });
}

function kicker(ctx: CanvasRenderingContext2D, P: Palette, label: string, t: number, start: number) {
  reveal(
    ctx,
    t,
    start,
    () => {
      ctx.fillStyle = rgba(P.accent, 1);
      rr(ctx, M, 196, 34, 4, 2);
      ctx.fill();
      text(ctx, label, M + 50, 205, { size: 26, weight: 600, color: rgba(P.accent, 1) });
    },
    16,
  );
}

function headline(ctx: CanvasRenderingContext2D, titleText: string, t: number, start: number, size = 62) {
  reveal(
    ctx,
    t,
    start,
    () => {
      text(ctx, titleText, M, 312, {
        size,
        weight: 600,
        display: true,
        color: rgba(INK, 1),
        maxWidth: CW,
      });
    },
    22,
  );
}

function imgFor(assets: AnnualAssets, path: string | undefined | null): HTMLImageElement | null {
  if (!path) return null;
  const img = assets.covers.get(path);
  return img && img.complete && img.naturalWidth > 0 ? img : null;
}

function coverShadow(
  ctx: CanvasRenderingContext2D,
  x: number,
  y: number,
  w: number,
  h: number,
  radius: number,
) {
  ctx.save();
  ctx.shadowColor = "rgba(0,0,0,0.5)";
  ctx.shadowBlur = 70;
  ctx.shadowOffsetY = 28;
  ctx.fillStyle = "#000";
  rr(ctx, x, y, w, h, radius);
  ctx.fill();
  ctx.restore();
}

function drawCoverRect(
  ctx: CanvasRenderingContext2D,
  img: HTMLImageElement | null,
  x: number,
  y: number,
  w: number,
  h: number,
  radius: number,
  fallback: string,
  P: Palette,
) {
  ctx.save();
  rr(ctx, x, y, w, h, radius);
  ctx.clip();
  if (img) {
    const scale = Math.max(w / img.naturalWidth, h / img.naturalHeight);
    const dw = img.naturalWidth * scale;
    const dh = img.naturalHeight * scale;
    ctx.drawImage(img, x + (w - dw) / 2, y + (h - dh) / 2, dw, dh);
  } else {
    const g = ctx.createLinearGradient(x, y, x + w, y + h);
    g.addColorStop(0, rgba(mix(P.accent, [12, 14, 20], 0.55), 1));
    g.addColorStop(1, "rgb(24, 27, 36)");
    ctx.fillStyle = g;
    ctx.fillRect(x, y, w, h);
    const initial = (fallback.trim()[0] || "♪").toUpperCase();
    text(ctx, initial, x + w / 2, y + h / 2 + w * 0.02, {
      size: Math.max(24, w * 0.34),
      weight: 700,
      display: true,
      color: "rgba(255,255,255,0.72)",
      align: "center",
      baseline: "middle",
    });
  }
  ctx.restore();
}

function drawCoverCircle(
  ctx: CanvasRenderingContext2D,
  img: HTMLImageElement | null,
  cx: number,
  cy: number,
  r: number,
  fallback: string,
  P: Palette,
) {
  ctx.save();
  ctx.beginPath();
  ctx.arc(cx, cy, r, 0, Math.PI * 2);
  ctx.clip();
  if (img) {
    const scale = Math.max((r * 2) / img.naturalWidth, (r * 2) / img.naturalHeight);
    const dw = img.naturalWidth * scale;
    const dh = img.naturalHeight * scale;
    ctx.drawImage(img, cx - dw / 2, cy - dh / 2, dw, dh);
  } else {
    const g = ctx.createLinearGradient(cx - r, cy - r, cx + r, cy + r);
    g.addColorStop(0, rgba(mix(P.accent, [12, 14, 20], 0.55), 1));
    g.addColorStop(1, "rgb(24, 27, 36)");
    ctx.fillStyle = g;
    ctx.beginPath();
    ctx.arc(cx, cy, r, 0, Math.PI * 2);
    ctx.fill();
    const initial = (fallback.trim()[0] || "♪").toUpperCase();
    text(ctx, initial, cx, cy + r * 0.03, {
      size: r * 0.72,
      weight: 700,
      display: true,
      color: "rgba(255,255,255,0.72)",
      align: "center",
      baseline: "middle",
    });
  }
  ctx.restore();
}

// ── 页面 ────────────────────────────────────────────────────────────

function drawCoverPage(s: Scene) {
  const { ctx, P, d, assets, t } = s;
  glow(ctx, 540, 780, 560, P.accent, 0.3);

  reveal(
    ctx,
    t,
    0.02,
    () => {
      ctx.save();
      ctx.beginPath();
      ctx.arc(540, 780, 300, 0, Math.PI * 2);
      ctx.shadowColor = "rgba(0,0,0,0.55)";
      ctx.shadowBlur = 80;
      ctx.fillStyle = "#07080c";
      ctx.fill();
      ctx.restore();

      for (const ringR of [290, 272, 254, 236, 218]) {
        ctx.strokeStyle = "rgba(255,255,255,0.055)";
        ctx.lineWidth = 1.5;
        ctx.beginPath();
        ctx.arc(540, 780, ringR, 0, Math.PI * 2);
        ctx.stroke();
      }

      const sheen = ctx.createLinearGradient(300, 520, 780, 1040);
      sheen.addColorStop(0, rgba(P.accent, 0));
      sheen.addColorStop(0.5, rgba(P.accent, 0.16));
      sheen.addColorStop(1, rgba(P.accent, 0));
      ctx.strokeStyle = sheen;
      ctx.lineWidth = 24;
      ctx.beginPath();
      ctx.arc(540, 780, 282, Math.PI * 0.92, Math.PI * 1.48);
      ctx.stroke();

      coverShadow(ctx, 540 - 196, 780 - 196, 392, 392, 196);
      drawCoverRect(
        ctx,
        imgFor(assets, d.topTrack?.path),
        540 - 196,
        780 - 196,
        392,
        392,
        196,
        d.topTrack?.title || "A",
        P,
      );

      ctx.fillStyle = "#080a0f";
      ctx.beginPath();
      ctx.arc(540, 780, 26, 0, Math.PI * 2);
      ctx.fill();
      ctx.fillStyle = rgba(P.accent, 1);
      ctx.beginPath();
      ctx.arc(540, 780, 9, 0, Math.PI * 2);
      ctx.fill();
    },
    0,
    0.42,
  );

  reveal(ctx, t, 0.05, () => {
    text(ctx, "AXMUSIC 呈献", 540, 250, {
      size: 24,
      weight: 600,
      color: rgba(INK, 0.5),
      align: "center",
    });
  });

  reveal(
    ctx,
    t,
    0.16,
    () => {
      setFont(ctx, 200, 700, true);
      const g = ctx.createLinearGradient(300, 1160, 780, 1400);
      g.addColorStop(0, rgba(mix(P.accent, [255, 255, 255], 0.3), 1));
      g.addColorStop(1, rgba(P.accent, 1));
      ctx.fillStyle = g;
      ctx.textAlign = "center";
      ctx.textBaseline = "alphabetic";
      ctx.shadowColor = rgba(P.accent, 0.35);
      ctx.shadowBlur = 60;
      ctx.fillText(String(d.year), 540, 1360);
      ctx.shadowBlur = 0;
    },
    30,
  );

  reveal(ctx, t, 0.24, () => {
    text(ctx, "年度听歌报告", 540, 1462, {
      size: 62,
      weight: 600,
      display: true,
      color: rgba(INK, 1),
      align: "center",
    });
  });

  reveal(ctx, t, 0.3, () => {
    text(ctx, "这一年的旋律，都在这里。", 540, 1532, {
      size: 30,
      color: rgba(INK_2, 1),
      align: "center",
    });
  });

  reveal(ctx, t, 0.36, () => {
    const pillText = `共 ${d.totalText} · ${fmtInt(d.totalPlays)} 次播放`;
    setFont(ctx, 27, 400);
    const w = ctx.measureText(pillText).width + 76;
    rr(ctx, 540 - w / 2, 1620, w, 68, 34);
    ctx.fillStyle = "rgba(255,255,255,0.055)";
    ctx.fill();
    ctx.strokeStyle = "rgba(255,255,255,0.1)";
    ctx.stroke();
    text(ctx, pillText, 540, 1664, {
      size: 27,
      color: rgba(INK, 0.72),
      align: "center",
    });
  });
}

function drawOverviewPage(s: Scene) {
  const { ctx, P, d, t } = s;
  kicker(ctx, P, "全年回顾", t, 0.02);
  headline(ctx, "这一年，音乐陪你走过", t, 0.06);

  reveal(
    ctx,
    t,
    0.12,
    () => {
      if (d.underHour) {
        setFont(ctx, 210, 700, true);
        const num = String(d.minutesInt);
        ctx.fillStyle = rgba(INK, 1);
        ctx.textAlign = "left";
        ctx.textBaseline = "alphabetic";
        ctx.fillText(num, M, 700);
        const w = ctx.measureText(num).width;
        text(ctx, "分钟", M + w + 20, 690, { size: 44, weight: 500, display: true, color: rgba(INK_2, 1) });
        text(ctx, `共 ${fmtInt(d.totalPlays)} 次按下播放`, M, 772, {
          size: 28,
          color: rgba(INK_3, 1),
        });
      } else {
        setFont(ctx, 210, 700, true);
        const num = String(d.hoursInt);
        ctx.fillStyle = rgba(INK, 1);
        ctx.textAlign = "left";
        ctx.textBaseline = "alphabetic";
        ctx.fillText(num, M, 700);
        const w = ctx.measureText(num).width;
        text(ctx, "小时", M + w + 20, 690, { size: 44, weight: 500, display: true, color: rgba(INK_2, 1) });
        text(ctx, d.minutesInt > 0 ? `又 ${d.minutesInt} 分钟` : "整点整分", M, 772, {
          size: 30,
          color: rgba(INK_3, 1),
        });
      }
    },
    40,
  );

  const tiles = [
    { value: fmtInt(d.totalPlays), label: "播放次数" },
    { value: fmtInt(d.uniqueTracks), label: "不同歌曲" },
    { value: fmtInt(d.uniqueArtists), label: "不同歌手" },
    { value: fmtInt(d.uniqueAlbums), label: "不同专辑" },
  ];
  const tw = (CW - 20) / 2;
  const th = 138;
  tiles.forEach((tile, i) => {
    const x = M + (i % 2) * (tw + 20);
    const y = 880 + Math.floor(i / 2) * (th + 18);
    reveal(
      ctx,
      t,
      0.18 + i * 0.03,
      () => {
        rr(ctx, x, y, tw, th, 20);
        ctx.fillStyle = "rgba(255,255,255,0.045)";
        ctx.fill();
        ctx.strokeStyle = "rgba(255,255,255,0.08)";
        ctx.stroke();
        text(ctx, tile.value, x + 32, y + 72, {
          size: 52,
          weight: 600,
          display: true,
          color: rgba(INK, 1),
        });
        text(ctx, tile.label, x + 32, y + 112, { size: 24, color: rgba(INK_3, 1) });
      },
      22,
    );
  });

  if (d.newTracks > 0) {
    reveal(ctx, t, 0.34, () => {
      text(ctx, `其中 ${fmtInt(d.newTracks)} 首，是今年第一次听。`, M, 1248, {
        size: 27,
        color: rgba(P.accent, 1),
      });
    });
  }

  reveal(ctx, t, 0.38, () => drawYearCurve(ctx, P, d), 22);
}

interface WeeklyCurve {
  weekly: number[];
  weekCount: number;
  totalWeeks: number;
}

/** 周聚合曲线数据（365 根日柱太碎；当年只画到今天）。 */
function buildWeeklyCurve(d: AnnualDerived): WeeklyCurve | null {
  const days = isLeapYear(d.year) ? 366 : 365;
  const dailyPlays = new Array<number>(days).fill(0);
  for (let i = 0; i < days; i++) {
    const dt = new Date(d.year, 0, 1 + i);
    dailyPlays[i] =
      d.dailyByDate.get(`${dt.getFullYear()}-${pad2(dt.getMonth() + 1)}-${pad2(dt.getDate())}`)
        ?.plays ?? 0;
  }
  const today = new Date();
  const endIndex = today.getFullYear() === d.year ? Math.min(days, dayOfYear(today)) : days;
  if (endIndex < 2) return null;

  const weekCount = Math.ceil(endIndex / 7);
  const weekly = new Array<number>(weekCount).fill(0);
  for (let i = 0; i < endIndex; i++) weekly[Math.floor(i / 7)] += dailyPlays[i];
  return { weekly, weekCount, totalWeeks: Math.ceil(days / 7) };
}

/** 画曲线面积+折线；返回横坐标映射（供月份标签复用）。 */
function drawCurveShape(
  ctx: CanvasRenderingContext2D,
  P: Palette,
  x: number,
  y: number,
  w: number,
  h: number,
  curve: WeeklyCurve,
): (week: number) => number {
  const { weekly, weekCount, totalWeeks } = curve;
  const max = Math.max(1, ...weekly);
  const px = (week: number) => x + (week / (totalWeeks - 1)) * w;
  const py = (v: number) => y + h - (v / max) * (h - 10);

  ctx.beginPath();
  ctx.moveTo(px(0), y + h);
  for (let i = 0; i < weekCount; i++) ctx.lineTo(px(i), py(weekly[i]));
  ctx.lineTo(px(weekCount - 1), y + h);
  ctx.closePath();
  const area = ctx.createLinearGradient(0, y, 0, y + h);
  area.addColorStop(0, rgba(P.accent, 0.26));
  area.addColorStop(1, rgba(P.accent, 0));
  ctx.fillStyle = area;
  ctx.fill();

  ctx.save();
  ctx.beginPath();
  for (let i = 0; i < weekCount; i++) {
    const cx = px(i);
    const cy = py(weekly[i]);
    if (i === 0) ctx.moveTo(cx, cy);
    else ctx.lineTo(cx, cy);
  }
  ctx.strokeStyle = rgba(P.accent, 1);
  ctx.lineWidth = 3;
  ctx.lineJoin = "round";
  ctx.lineCap = "round";
  ctx.shadowColor = rgba(P.accent, 0.5);
  ctx.shadowBlur = 18;
  ctx.stroke();
  ctx.restore();
  return px;
}

function drawYearCurve(ctx: CanvasRenderingContext2D, P: Palette, d: AnnualDerived) {
  const x = M;
  const y = 1400;
  const w = CW;
  const h = 190;
  text(ctx, "全年的听歌曲线", x, 1342, { size: 24, color: rgba(INK_3, 1) });
  text(ctx, `共 ${fmtInt(d.totalPlays)} 次播放`, x + w, 1342, {
    size: 22,
    color: rgba(INK_3, 1),
    align: "right",
  });

  ctx.strokeStyle = "rgba(255,255,255,0.08)";
  ctx.lineWidth = 1;
  ctx.beginPath();
  ctx.moveTo(x, y + h);
  ctx.lineTo(x + w, y + h);
  ctx.stroke();

  const curve = buildWeeklyCurve(d);
  if (!curve) return;
  const px = drawCurveShape(ctx, P, x, y, w, h, curve);

  const jan1 = dayNumber(`${d.year}-01-01`);
  for (let m = 1; m <= 12; m += 2) {
    const dayIdx = dayNumber(`${d.year}-${pad2(m)}-01`) - jan1;
    text(ctx, `${m} 月`, px(Math.floor(dayIdx / 7)), y + h + 36, {
      size: 20,
      color: rgba(INK_3, 1),
    });
  }
}

function drawTopSongPage(s: Scene) {
  const { ctx, P, d, assets, t } = s;
  const track = d.topTrack;
  if (!track) return;
  kicker(ctx, P, "年度单曲", t, 0.02);
  headline(ctx, "单曲循环的，是这一首", t, 0.06);

  reveal(
    ctx,
    t,
    0.12,
    () => {
      coverShadow(ctx, 240, 390, 600, 600, 30);
      drawCoverRect(ctx, imgFor(assets, track.path), 240, 390, 600, 600, 30, track.title, P);
    },
    30,
    0.42,
  );

  reveal(ctx, t, 0.2, () => {
    text(ctx, track.title || "未知曲目", 540, 1086, {
      size: 54,
      weight: 600,
      display: true,
      color: rgba(INK, 1),
      align: "center",
      maxWidth: CW - 20,
    });
    text(ctx, track.artist || "未知歌手", 540, 1146, {
      size: 30,
      color: rgba(INK_2, 1),
      align: "center",
      maxWidth: CW - 120,
    });
    ctx.fillStyle = rgba(P.accent, 1);
    rr(ctx, 540 - 32, 1188, 64, 3, 2);
    ctx.fill();
  });

  const stats = [
    { v: `${fmtInt(track.plays)} 次`, l: "播放" },
    { v: formatListenDuration(track.total_ms), l: "累计时长" },
    {
      v: d.loopCount != null ? `${fmtInt(d.loopCount)} 遍` : `${Math.round(d.totalMs > 0 ? (track.total_ms / d.totalMs) * 100 : 0)}%`,
      l: d.loopCount != null ? "单曲循环" : "占全年",
    },
  ];
  stats.forEach((stat, i) => {
    const cx = [270, 540, 810][i];
    reveal(
      ctx,
      t,
      0.28 + i * 0.04,
      () => {
        text(ctx, stat.v, cx, 1310, {
          size: 42,
          weight: 600,
          display: true,
          color: rgba(INK, 1),
          align: "center",
          maxWidth: 300,
        });
        text(ctx, stat.l, cx, 1356, {
          size: 22,
          color: rgba(INK_3, 1),
          align: "center",
        });
      },
      18,
    );
  });

  reveal(ctx, t, 0.42, () => {
    text(ctx, "有些歌，前奏一响，就是这一年。", 540, 1520, {
      size: 28,
      color: rgba(INK_2, 1),
      align: "center",
    });
  });
}

function drawTopSongsPage(s: Scene) {
  const { ctx, P, d, data, assets, t } = s;
  kicker(ctx, P, "年度歌单", t, 0.02);
  headline(ctx, "听得最多的歌", t, 0.06);

  data.top_tracks.slice(0, 5).forEach((track, i) => {
    const rowY = 424 + i * 224;
    reveal(
      ctx,
      t,
      0.1 + i * 0.06,
      () => {
        text(ctx, pad2(i + 1), M, rowY + 106, {
          size: 46,
          weight: 700,
          display: true,
          color: i === 0 ? rgba(P.accent, 1) : rgba(INK, 0.24),
        });
        drawCoverRect(
          ctx,
          imgFor(assets, track.path),
          M + 66,
          rowY + 22,
          156,
          156,
          14,
          track.title,
          P,
        );
        text(ctx, track.title || "未知曲目", M + 252, rowY + 86, {
          size: 36,
          weight: 600,
          color: rgba(INK, 1),
          maxWidth: CW - 252 - 180,
        });
        text(ctx, track.artist || "未知歌手", M + 252, rowY + 130, {
          size: 25,
          color: rgba(INK_3, 1),
          maxWidth: CW - 252 - 180,
        });
        text(ctx, `${fmtInt(track.plays)} 次`, POSTER_W - M, rowY + 86, {
          size: 28,
          weight: 600,
          display: true,
          color: rgba(INK, 0.88),
          align: "right",
        });
        text(ctx, formatListenDuration(track.total_ms), POSTER_W - M, rowY + 130, {
          size: 23,
          color: rgba(INK_3, 1),
          align: "right",
        });
        ctx.strokeStyle = "rgba(255,255,255,0.07)";
        ctx.lineWidth = 1;
        ctx.beginPath();
        ctx.moveTo(M, rowY + 200);
        ctx.lineTo(POSTER_W - M, rowY + 200);
        ctx.stroke();
      },
      24,
    );
  });

  reveal(ctx, t, 0.52, () => {
    text(ctx, `共 ${fmtInt(d.uniqueTracks)} 首歌陪你走过这一年。`, M, 1640, {
      size: 26,
      color: rgba(INK_3, 1),
    });
  });
}

function drawTopArtistPage(s: Scene) {
  const { ctx, P, d, data, assets, t } = s;
  const artist = d.topArtist;
  if (!artist) return;
  const name = artist.artist || "未知歌手";
  kicker(ctx, P, "年度歌手", t, 0.02);
  headline(ctx, "TA 的声音，陪了你最久", t, 0.06);

  reveal(
    ctx,
    t,
    0.12,
    () => {
      glow(ctx, 540, 560, 340, P.accent, 0.24);
      ctx.beginPath();
      ctx.arc(540, 560, 162, 0, Math.PI * 2);
      ctx.strokeStyle = rgba(P.accent, 0.55);
      ctx.lineWidth = 3;
      ctx.stroke();
      coverShadow(ctx, 540 - 148, 560 - 148, 296, 296, 148);
      drawCoverCircle(ctx, imgFor(assets, artist.path), 540, 560, 148, name, P);
    },
    26,
    0.42,
  );

  reveal(ctx, t, 0.2, () => {
    text(ctx, name, 540, 832, {
      size: 72,
      weight: 700,
      display: true,
      color: rgba(INK, 1),
      align: "center",
      maxWidth: CW,
    });
    text(ctx, `${fmtInt(artist.plays)} 次播放 · ${formatListenDuration(artist.total_ms)}`, 540, 900, {
      size: 29,
      color: rgba(INK_2, 1),
      align: "center",
    });
  });

  reveal(ctx, t, 0.27, () => {
    const shareText = `占全年听歌时长的 ${Math.max(1, Math.round(d.artistShare * 100))}%`;
    setFont(ctx, 25, 500);
    const w = ctx.measureText(shareText).width + 64;
    rr(ctx, 540 - w / 2, 932, w, 54, 27);
    ctx.fillStyle = rgba(P.accent, 0.12);
    ctx.fill();
    ctx.strokeStyle = rgba(P.accent, 0.35);
    ctx.stroke();
    text(ctx, shareText, 540, 968, {
      size: 25,
      weight: 500,
      color: rgba(P.accent, 1),
      align: "center",
    });
  });

  const others = data.top_artists.slice(1, 5);
  if (others.length > 0) {
    reveal(ctx, t, 0.34, () => {
      text(ctx, "常听歌手", M, 1092, { size: 24, color: rgba(INK_3, 1) });
    });
    others.forEach((it, i) => {
      const rowY = 1146 + i * 96;
      reveal(
        ctx,
        t,
        0.36 + i * 0.05,
        () => {
          text(ctx, pad2(i + 2), M, rowY + 34, {
            size: 26,
            weight: 600,
            display: true,
            color: rgba(INK, 0.3),
          });
          text(ctx, it.artist || "未知歌手", M + 96, rowY + 36, {
            size: 32,
            weight: 500,
            color: rgba(INK, 0.92),
            maxWidth: CW - 96 - 190,
          });
          text(ctx, formatListenDuration(it.total_ms), POSTER_W - M, rowY + 36, {
            size: 24,
            color: rgba(INK_3, 1),
            align: "right",
          });
          ctx.strokeStyle = "rgba(255,255,255,0.06)";
          ctx.lineWidth = 1;
          ctx.beginPath();
          ctx.moveTo(M + 96, rowY + 64);
          ctx.lineTo(POSTER_W - M, rowY + 64);
          ctx.stroke();
        },
        18,
      );
    });
  } else {
    reveal(ctx, t, 0.36, () => {
      text(ctx, "今年，TA 是你最常按下播放的名字。", 540, 1200, {
        size: 27,
        color: rgba(INK_2, 1),
        align: "center",
      });
    });
  }

  reveal(ctx, t, 0.58, () => {
    text(ctx, "同一个声音，陪你走过四季。", 540, 1600, {
      size: 27,
      color: rgba(INK_2, 1),
      align: "center",
    });
  });
}

function drawAlbumPage(s: Scene) {
  const { ctx, P, d, data, assets, t } = s;
  const album = d.topAlbum;
  if (!album) return;
  kicker(ctx, P, "年度专辑", t, 0.02);
  headline(ctx, "整张专辑，反复回响", t, 0.06);

  reveal(
    ctx,
    t,
    0.12,
    () => {
      coverShadow(ctx, 290, 380, 500, 500, 26);
      drawCoverRect(ctx, imgFor(assets, album.path), 290, 380, 500, 500, 26, album.album, P);
    },
    30,
    0.42,
  );

  reveal(ctx, t, 0.2, () => {
    text(ctx, album.album, 540, 980, {
      size: 54,
      weight: 600,
      display: true,
      color: rgba(INK, 1),
      align: "center",
      maxWidth: CW - 40,
    });
    text(ctx, album.artist || "未知歌手", 540, 1038, {
      size: 30,
      color: rgba(INK_2, 1),
      align: "center",
      maxWidth: CW - 160,
    });
    text(ctx, `播放 ${fmtInt(album.plays)} 次 · ${formatListenDuration(album.total_ms)}`, 540, 1102, {
      size: 27,
      color: rgba(INK_3, 1),
      align: "center",
    });
  });

  const others = data.top_albums.slice(1, 3);
  if (others.length > 0) {
    reveal(ctx, t, 0.3, () => {
      text(ctx, "另外常听的专辑", M, 1228, { size: 24, color: rgba(INK_3, 1) });
    });
    others.forEach((it, i) => {
      const rowY = 1272 + i * 136;
      reveal(
        ctx,
        t,
        0.32 + i * 0.05,
        () => {
          drawCoverRect(ctx, imgFor(assets, it.path), M, rowY, 92, 92, 12, it.album, P);
          text(ctx, it.album, M + 120, rowY + 38, {
            size: 29,
            weight: 500,
            color: rgba(INK, 0.92),
            maxWidth: CW - 120 - 160,
          });
          text(ctx, it.artist || "未知歌手", M + 120, rowY + 76, {
            size: 22,
            color: rgba(INK_3, 1),
            maxWidth: CW - 120 - 160,
          });
          text(ctx, `${fmtInt(it.plays)} 次`, POSTER_W - M, rowY + 50, {
            size: 24,
            color: rgba(INK_3, 1),
            align: "right",
          });
        },
        18,
      );
    });
  } else {
    reveal(ctx, t, 0.32, () => {
      text(ctx, "一张专辑，从头听到尾。", 540, 1280, {
        size: 27,
        color: rgba(INK_2, 1),
        align: "center",
      });
    });
  }

  reveal(ctx, t, 0.5, () => {
    text(ctx, "有些专辑，属于某个完整的夜晚。", 540, 1600, {
      size: 27,
      color: rgba(INK_2, 1),
      align: "center",
    });
  });
}

function peakCopy(hour: number): string {
  if (hour < 0) return "今年还没有足够的听歌记录。";
  if (hour < 5) return "夜深了，耳机里还有光。";
  if (hour < 9) return "清晨的第一首歌，醒得刚刚好。";
  if (hour < 12) return "上午的时光，交给旋律。";
  if (hour < 14) return "午后的耳机，是最小的避难所。";
  if (hour < 18) return "下午三点，音乐准时上线。";
  if (hour < 22) return "晚高峰的歌，比谁都懂你。";
  return "夜色越深，音乐越清晰。";
}

function drawClockPage(s: Scene) {
  const { ctx, P, d, data, t } = s;
  kicker(ctx, P, "音乐生物钟", t, 0.02);
  headline(ctx, "你最常在几点按下播放？", t, 0.06, 58);

  reveal(ctx, t, 0.12, () => {
    const peakText = d.peakHour >= 0 ? `${pad2(d.peakHour)}:00` : "--:--";
    setFont(ctx, 148, 700, true);
    ctx.textAlign = "center";
    ctx.textBaseline = "alphabetic";
    ctx.fillStyle = rgba(P.accent, 1);
    ctx.shadowColor = rgba(P.accent, 0.4);
    ctx.shadowBlur = 50;
    ctx.fillText(peakText, 540, 560);
    ctx.shadowBlur = 0;
    text(ctx, "今年最活跃的时段", 540, 626, {
      size: 26,
      color: rgba(INK_3, 1),
      align: "center",
    });
  });

  const baseY = 1120;
  const maxH = 340;
  const gap = 10;
  const barW = (CW - gap * 23) / 24;
  const maxPlays = Math.max(1, ...data.hour_hist);

  ctx.strokeStyle = "rgba(255,255,255,0.08)";
  ctx.lineWidth = 1;
  ctx.beginPath();
  ctx.moveTo(M, baseY);
  ctx.lineTo(POSTER_W - M, baseY);
  ctx.stroke();

  data.hour_hist.forEach((n, h) => {
    const x = M + h * (barW + gap);
    reveal(
      ctx,
      t,
      0.16 + h * 0.008,
      () => {
        const hgt = Math.max(n > 0 ? 10 : 3, (n / maxPlays) * maxH);
        const y = baseY - hgt;
        const isPeak = h === d.peakHour;
        ctx.fillStyle = isPeak ? rgba(P.accent, 1) : rgba(P.accent, n > 0 ? 0.34 : 0.1);
        rr(ctx, x, y, barW, hgt, Math.min(6, barW / 2));
        ctx.fill();
      },
      24,
    );
  });

  if (d.peakHour >= 0) {
    const x = M + d.peakHour * (barW + gap) + barW / 2;
    reveal(ctx, t, 0.36, () => {
      text(ctx, `${fmtInt(d.peakPlays)} 次`, x, baseY - Math.max(10, (d.peakPlays / maxPlays) * maxH) - 16, {
        size: 22,
        weight: 600,
        color: rgba(P.accent, 1),
        align: "center",
      });
    });
  }

  for (let h = 0; h < 24; h += 3) {
    text(ctx, String(h), M + h * (barW + gap) + barW / 2, baseY + 34, {
      size: 19,
      color: rgba(INK_3, 1),
      align: "center",
    });
  }

  reveal(
    ctx,
    t,
    0.34,
    () => {
      text(ctx, `深夜 0–5 点，你听了 ${fmtInt(d.lateNightPlays)} 首`, 540, 1252, {
        size: 29,
        color: rgba(INK_2, 1),
        align: "center",
      });
      text(ctx, `占全年播放的 ${Math.round(d.lateNightShare * 100)}%`, 540, 1300, {
        size: 24,
        color: rgba(INK_3, 1),
        align: "center",
      });
      text(ctx, peakCopy(d.peakHour), 540, 1470, {
        size: 28,
        color: rgba(INK_2, 1),
        align: "center",
      });
    },
    20,
  );
}

function drawCalendarPage(s: Scene) {
  const { ctx, P, d, t } = s;
  kicker(ctx, P, "音乐日历", t, 0.02);
  headline(ctx, "有音乐的日子，都发着光", t, 0.06, 60);

  const stats = [
    { v: `${fmtInt(d.daysListened)} 天`, l: "有音乐的日子" },
    { v: `${fmtInt(d.longestStreak)} 天`, l: "最长连续" },
    {
      v: d.bestDay
        ? `${Number(d.bestDay.date.slice(5, 7))} 月 ${Number(d.bestDay.date.slice(8, 10))} 日`
        : "—",
      l: "最投入的一天",
    },
  ];
  stats.forEach((stat, i) => {
    const cx = [270, 540, 810][i];
    reveal(
      ctx,
      t,
      0.1 + i * 0.04,
      () => {
        text(ctx, stat.v, cx, 438, {
          size: 42,
          weight: 600,
          display: true,
          color: i === 0 ? rgba(P.accent, 1) : rgba(INK, 1),
          align: "center",
          maxWidth: 280,
        });
        text(ctx, stat.l, cx, 480, { size: 22, color: rgba(INK_3, 1), align: "center" });
      },
      18,
    );
  });

  const gridX = M + 64;
  const gridY = 700;
  const cell = 21;
  const step = 27;

  const maxPlays = Math.max(1, ...Array.from(d.dailyByDate.values()).map((v) => v.plays));
  const today = new Date();
  const todayKey = fmtDateFull(today);
  const isCurrentYear = today.getFullYear() === d.year;

  reveal(ctx, t, 0.2, () => {
    for (const day of [1, 5, 10, 15, 20, 25, 30]) {
      text(ctx, String(day), gridX + (day - 1) * step + cell / 2, gridY - 14, {
        size: 16,
        color: rgba(INK, 0.28),
        align: "center",
      });
    }

    for (let m = 1; m <= 12; m++) {
      const rowY = gridY + (m - 1) * step;
      text(ctx, `${m} 月`, gridX - 20, rowY + cell / 2, {
        size: 18,
        color: rgba(INK_3, 1),
        align: "right",
        baseline: "middle",
      });
      const daysInMonth = new Date(d.year, m, 0).getDate();
      for (let day = 1; day <= daysInMonth; day++) {
        const key = `${d.year}-${pad2(m)}-${pad2(day)}`;
        const rec = d.dailyByDate.get(key);
        const x = gridX + (day - 1) * step;
        let fill: string;
        if (rec) {
          fill = rgba(P.accent, 0.22 + 0.78 * Math.pow(rec.plays / maxPlays, 0.55));
        } else if (isCurrentYear && key > todayKey) {
          fill = "rgba(255,255,255,0.025)";
        } else {
          fill = "rgba(255,255,255,0.05)";
        }
        ctx.fillStyle = fill;
        rr(ctx, x, rowY, cell, cell, 5);
        ctx.fill();
      }
    }
  }, 24, 0.42);

  const gridBottom = gridY + 12 * step;
  reveal(ctx, t, 0.36, () => {
    text(ctx, "少", M, gridBottom + 34, { size: 18, color: rgba(INK_3, 1) });
    for (let i = 0; i < 4; i++) {
      ctx.fillStyle = rgba(P.accent, [0.18, 0.4, 0.66, 0.95][i]);
      rr(ctx, M + 36 + i * 26, gridBottom + 18, 16, 16, 4);
      ctx.fill();
    }
    text(ctx, "多", M + 36 + 4 * 26 + 6, gridBottom + 34, {
      size: 18,
      color: rgba(INK_3, 1),
    });
  });

  // 每月听歌：给日历补一段总量视角
  const monthPlays = new Array<number>(12).fill(0);
  for (const rec of d.dailyByDate.values()) {
    const m = Number(rec.date.slice(5, 7)) - 1;
    if (m >= 0 && m < 12) monthPlays[m] += rec.plays;
  }
  const maxMonthPlays = Math.max(1, ...monthPlays);
  const peakMonth = monthPlays.indexOf(maxMonthPlays);

  reveal(ctx, t, 0.44, () => {
    text(ctx, "每月听歌", M, 1190, { size: 24, color: rgba(INK_3, 1) });
    text(ctx, `最活跃：${peakMonth + 1} 月 · ${fmtInt(maxMonthPlays)} 次`, POSTER_W - M, 1190, {
      size: 22,
      color: rgba(P.accent, 1),
      align: "right",
    });

    const baseY = 1420;
    const maxH = 180;
    const gap = 20;
    const barW = (CW - gap * 11) / 12;
    for (let m = 0; m < 12; m++) {
      const x = M + m * (barW + gap);
      const hgt = Math.max(monthPlays[m] > 0 ? 6 : 3, (monthPlays[m] / maxMonthPlays) * maxH);
      const isPeak = m === peakMonth;
      ctx.fillStyle =
        monthPlays[m] === 0
          ? "rgba(255,255,255,0.06)"
          : isPeak
            ? rgba(P.accent, 1)
            : rgba(P.accent, 0.3);
      rr(ctx, x, baseY - hgt, barW, hgt, Math.min(8, barW / 2));
      ctx.fill();
      text(ctx, `${m + 1} 月`, x + barW / 2, baseY + 34, {
        size: 17,
        color: isPeak ? rgba(P.accent, 1) : rgba(INK_3, 1),
        align: "center",
      });
    }
  }, 22, 0.42);

  reveal(ctx, t, 0.52, () => {
    const bestText = d.bestDay
      ? `最投入的一天，听了 ${formatListenDuration(d.bestDay.total_ms)}。`
      : "每一天的旋律，都值得被记住。";
    text(ctx, bestText, 540, 1542, {
      size: 27,
      color: rgba(INK_2, 1),
      align: "center",
    });
    text(ctx, `${fmtInt(d.daysListened)} 天里，你打开过 AxMusic。`, 540, 1584, {
      size: 24,
      color: rgba(INK_3, 1),
      align: "center",
    });
    text(ctx, "音乐把平常的日子，串成了一条线。", 540, 1656, {
      size: 27,
      color: rgba(INK_2, 1),
      align: "center",
    });
  });
}

function decadeCopy(decade: number | null): string {
  if (decade == null) return "每一首歌，都有自己的时间坐标。";
  if (decade <= 1960) return "老唱片里的时光，越听越有味。";
  if (decade <= 1970) return "七十年代的回响，穿过时间找到你。";
  if (decade <= 1980) return "八十年代的旋律，永远年轻。";
  if (decade <= 1990) return "九十年代，是刻在心里的黄金年代。";
  if (decade <= 2000) return "两千年代，你的青春在这里。";
  if (decade <= 2010) return "十年前的声音，刚好长成你的样子。";
  return "新世代的风，正吹进你的耳机。";
}

function drawDecadePage(s: Scene) {
  const { ctx, P, d, t } = s;
  kicker(ctx, P, "年代偏好", t, 0.02);
  headline(ctx, "你的耳朵，最常回到哪个年代？", t, 0.06, 58);
  if (d.favoriteDecade == null) return;

  reveal(ctx, t, 0.12, () => {
    setFont(ctx, 112, 700, true);
    ctx.textAlign = "center";
    ctx.textBaseline = "alphabetic";
    ctx.fillStyle = rgba(P.accent, 1);
    ctx.shadowColor = rgba(P.accent, 0.4);
    ctx.shadowBlur = 46;
    ctx.fillText(`${d.favoriteDecade} 年代`, 540, 588);
    ctx.shadowBlur = 0;
    text(ctx, "按曲目发行年份统计", 540, 654, {
      size: 26,
      color: rgba(INK_3, 1),
      align: "center",
    });
  });

  const rowStart = 790;
  const rowH = Math.min(120, 640 / Math.max(1, d.decades.length));
  d.decades.forEach((item, i) => {
    const rowY = rowStart + i * rowH;
    const isFav = item.decade === d.favoriteDecade;
    const barX = M + 170;
    const barW = CW - 170 - 120;
    reveal(
      ctx,
      t,
      0.2 + i * 0.035,
      () => {
        text(ctx, item.label, M, rowY + 34, {
          size: 26,
          weight: isFav ? 600 : 400,
          color: isFav ? rgba(P.accent, 1) : rgba(INK_2, 1),
        });
        rr(ctx, barX, rowY + 18, barW, 22, 11);
        ctx.fillStyle = "rgba(255,255,255,0.05)";
        ctx.fill();
        const w = Math.max(22, barW * item.ratio);
        ctx.fillStyle =
          item.decade === 0
            ? rgba(INK_3, 0.5)
            : isFav
              ? rgba(P.accent, 1)
              : rgba(P.accent, 0.3);
        rr(ctx, barX, rowY + 18, w, 22, 11);
        ctx.fill();
        const pct = item.share * 100;
        text(ctx, pct >= 10 ? `${Math.round(pct)}%` : `${pct.toFixed(1)}%`, POSTER_W - M, rowY + 36, {
          size: 24,
          color: isFav ? rgba(P.accent, 1) : rgba(INK_3, 1),
          align: "right",
          display: true,
        });
      },
      20,
    );
  });

  reveal(ctx, t, 0.56, () => {
    text(ctx, decadeCopy(d.favoriteDecade), 540, 1610, {
      size: 28,
      color: rgba(INK_2, 1),
      align: "center",
    });
  });
}

function drawEventCard(
  ctx: CanvasRenderingContext2D,
  P: Palette,
  assets: AnnualAssets,
  ev: ListenEvent,
  label: string,
  y: number,
  t: number,
  start: number,
) {
  const h = 360;
  reveal(
    ctx,
    t,
    start,
    () => {
      rr(ctx, M, y, CW, h, 24);
      ctx.fillStyle = "rgba(255,255,255,0.04)";
      ctx.fill();
      ctx.strokeStyle = "rgba(255,255,255,0.08)";
      ctx.stroke();

      text(ctx, label, M + 40, y + 62, { size: 24, weight: 600, color: rgba(P.accent, 1) });
      drawCoverRect(ctx, imgFor(assets, ev.path), M + 40, y + 92, 220, 220, 16, ev.title, P);
      text(ctx, ev.title || "未知曲目", M + 300, y + 180, {
        size: 40,
        weight: 600,
        color: rgba(INK, 1),
        maxWidth: CW - 300 - 40,
      });
      text(ctx, ev.artist || "未知歌手", M + 300, y + 226, {
        size: 26,
        color: rgba(INK_2, 1),
        maxWidth: CW - 300 - 40,
      });
      text(ctx, fmtMonthDayTime(ev.started_at), M + 300, y + 290, {
        size: 23,
        color: rgba(INK_3, 1),
      });
    },
    26,
  );
}

function drawFirstLastPage(s: Scene) {
  const { ctx, P, d, assets, t } = s;
  kicker(ctx, P, "首尾曲", t, 0.02);
  headline(ctx, "这一年的起点与终点", t, 0.06);
  const first = d.firstEvent;
  const last = d.lastEvent;
  if (!first || !last) return;

  const same = first.id === last.id && first.started_at === last.started_at;
  if (same) {
    drawEventCard(ctx, P, assets, first, "第一首 · 也是最后一首", 620, t, 0.12);
    reveal(ctx, t, 0.4, () => {
      text(ctx, "这一年，你把这首歌听进了心里。", 540, 1200, {
        size: 28,
        color: rgba(INK_2, 1),
        align: "center",
      });
    });
    return;
  }

  drawEventCard(ctx, P, assets, first, "第一首", 420, t, 0.1);
  reveal(
    ctx,
    t,
    0.22,
    () => {
      ctx.strokeStyle = rgba(P.accent, 0.45);
      ctx.lineWidth = 1.5;
      ctx.setLineDash([4, 8]);
      ctx.beginPath();
      ctx.moveTo(540, 800);
      ctx.lineTo(540, 950);
      ctx.stroke();
      ctx.setLineDash([]);
      ctx.fillStyle = rgba(P.accent, 0.9);
      ctx.beginPath();
      ctx.arc(540, 875, 5, 0, Math.PI * 2);
      ctx.fill();
    },
    10,
  );
  drawEventCard(ctx, P, assets, last, "最后一首", 966, t, 0.26);

  reveal(ctx, t, 0.5, () => {
    setFont(ctx, 26, 400);
    const startTitle = ellipsize(ctx, first.title || "未知曲目", 220);
    const endTitle = ellipsize(ctx, last.title || "未知曲目", 220);
    text(ctx, `从《${startTitle}》开始，到《${endTitle}》结束，又是一年。`, 540, 1560, {
      size: 26,
      color: rgba(INK_2, 1),
      align: "center",
      maxWidth: CW,
    });
    text(ctx, `${fmtMonthDay(first.started_at)} — ${fmtMonthDay(last.started_at)}`, 540, 1614, {
      size: 22,
      color: rgba(INK_3, 1),
      align: "center",
    });
  });
}

function drawEndingPage(s: Scene) {
  const { ctx, P, d, t } = s;
  glow(ctx, 540, 760, 520, P.accent, 0.18);

  reveal(ctx, t, 0.04, () => {
    setFont(ctx, 300, 700, true);
    ctx.textAlign = "center";
    ctx.textBaseline = "alphabetic";
    ctx.strokeStyle = "rgba(255,255,255,0.07)";
    ctx.lineWidth = 2;
    ctx.strokeText(String(d.year), 540, 800);
  }, 20, 0.5);

  reveal(ctx, t, 0.14, () => {
    text(ctx, "音乐继续，故事未完", 540, 1030, {
      size: 62,
      weight: 600,
      display: true,
      color: rgba(INK, 1),
      align: "center",
    });
  });

  reveal(ctx, t, 0.22, () => {
    text(
      ctx,
      `${d.totalText} · ${fmtInt(d.totalPlays)} 次播放 · ${fmtInt(d.uniqueTracks)} 首歌`,
      540,
      1112,
      { size: 27, color: rgba(INK_2, 1), align: "center", maxWidth: CW },
    );
    if (d.topArtist) {
      text(ctx, `年度歌手 · ${d.topArtist.artist || "未知歌手"}`, 540, 1166, {
        size: 27,
        color: rgba(P.accent, 1),
        align: "center",
        maxWidth: CW,
      });
    }
  });

  reveal(
    ctx,
    t,
    0.3,
    () => {
      const size = 92;
      const x = 540 - size / 2;
      const y = 1290;
      const g = ctx.createLinearGradient(x, y, x + size, y + size);
      g.addColorStop(0, rgba(mix(P.accent, [255, 255, 255], 0.25), 1));
      g.addColorStop(1, rgba(P.accent, 1));
      rr(ctx, x, y, size, size, 26);
      ctx.fillStyle = g;
      ctx.fill();
      text(ctx, "A", 540, y + size / 2 + 2, {
        size: 54,
        weight: 700,
        display: true,
        color: "#0a1310",
        align: "center",
        baseline: "middle",
      });
      text(ctx, "AxMusic", 540, 1444, {
        size: 26,
        weight: 600,
        display: true,
        color: rgba(INK, 0.55),
        align: "center",
      });
      text(ctx, `生成于 ${fmtDateFull(new Date())}`, 540, 1492, {
        size: 21,
        color: rgba(INK, 0.28),
        align: "center",
      });
    },
    20,
  );
}

// ── 全部内容总结（单页）────────────────────────────────────────────

/** 单页总结（竖版 9:16）：总览 + 三甲 + 双榜 + 生物钟/年代 + 日历 + 首尾曲。 */
function renderSummaryPortrait(
  ctx: CanvasRenderingContext2D,
  data: AnnualReport,
  d: AnnualDerived,
  assets: AnnualAssets,
  accentHex: string,
  t = 1,
) {
  const P: Palette = { accent: hexToRgb(accentHex) ?? [52, 211, 153] };
  const SM = 80;
  const CW2 = SUMMARY_W - SM * 2;
  const tt = Math.min(1, Math.max(0, t));

  ctx.save();
  ctx.clearRect(0, 0, SUMMARY_W, SUMMARY_H);
  drawBackdrop(ctx, P, true, SUMMARY_W, SUMMARY_H);

  reveal(
    ctx,
    tt,
    0,
    () => {
      ctx.fillStyle = rgba(P.accent, 1);
      ctx.beginPath();
      ctx.arc(SM + 5, 76, 5, 0, Math.PI * 2);
      ctx.fill();
      text(ctx, "AxMusic", SM + 22, 84, {
        size: 22,
        weight: 600,
        display: true,
        color: rgba(INK, 0.55),
      });
      text(ctx, String(d.year), SUMMARY_W - SM, 84, {
        size: 22,
        weight: 600,
        display: true,
        color: rgba(INK, 0.45),
        align: "right",
      });
    },
    10,
  );

  reveal(
    ctx,
    tt,
    0.02,
    () => {
      ctx.fillStyle = rgba(P.accent, 1);
      rr(ctx, SM, 142, 30, 4, 2);
      ctx.fill();
      text(ctx, "年度总结", SM + 44, 150, {
        size: 24,
        weight: 600,
        color: rgba(P.accent, 1),
      });
    },
    12,
  );

  reveal(
    ctx,
    tt,
    0.05,
    () => {
      text(ctx, `${d.year} 年度听歌报告`, SM, 236, {
        size: 58,
        weight: 600,
        display: true,
        color: rgba(INK, 1),
        maxWidth: CW2,
      });
    },
    16,
  );

  reveal(
    ctx,
    tt,
    0.09,
    () => {
      const big = d.underHour ? String(d.minutesInt) : String(d.hoursInt);
      const suffix = d.underHour
        ? "分钟"
        : d.minutesInt > 0
          ? `小时 ${d.minutesInt} 分`
          : "小时";
      setFont(ctx, d.underHour ? 132 : 150, 700, true);
      ctx.fillStyle = rgba(INK, 1);
      ctx.textAlign = "left";
      ctx.textBaseline = "alphabetic";
      ctx.fillText(big, SM, 396);
      const w = ctx.measureText(big).width;
      text(ctx, suffix, SM + w + 20, 382, {
        size: 34,
        weight: 500,
        display: true,
        color: rgba(INK_2, 1),
      });
    },
    18,
  );

  reveal(
    ctx,
    tt,
    0.13,
    () => {
      text(
        ctx,
        `${fmtInt(d.totalPlays)} 次播放 · ${fmtInt(d.uniqueTracks)} 首歌 · ${fmtInt(d.uniqueArtists)} 位歌手 · ${fmtInt(d.uniqueAlbums)} 张专辑`,
        SM,
        458,
        { size: 22, color: rgba(INK_2, 1), maxWidth: CW2 },
      );
      if (d.newTracks > 0) {
        text(ctx, `其中 ${fmtInt(d.newTracks)} 首，是今年第一次听`, SM, 492, {
          size: 17,
          color: rgba(P.accent, 0.9),
        });
      }
    },
    12,
  );

  reveal(
    ctx,
    tt,
    0.16,
    () => {
      const curve = buildWeeklyCurve(d);
      if (!curve) return;
      const y = 536;
      const h = 96;
      ctx.strokeStyle = "rgba(255,255,255,0.07)";
      ctx.lineWidth = 1;
      ctx.beginPath();
      ctx.moveTo(SM, y + h);
      ctx.lineTo(SM + CW2, y + h);
      ctx.stroke();
      drawCurveShape(ctx, P, SM, y, CW2, h, curve);
    },
    12,
  );

  const divider = (y: number) => {
    ctx.strokeStyle = "rgba(255,255,255,0.08)";
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.moveTo(SM, y);
    ctx.lineTo(SUMMARY_W - SM, y);
    ctx.stroke();
  };
  reveal(ctx, tt, 0.18, () => divider(668), 0);

  // 年度三甲：单曲 / 专辑 / 歌手
  const cards = [
    {
      label: "年度单曲",
      title: d.topTrack?.title || "—",
      sub: d.topTrack?.artist || "",
      img: imgFor(assets, d.topTrack?.path),
      initial: d.topTrack?.title || "♪",
      circle: false,
    },
    {
      label: "年度专辑",
      title: d.topAlbum?.album || "—",
      sub: d.topAlbum?.artist || "",
      img: imgFor(assets, d.topAlbum?.path),
      initial: d.topAlbum?.album || "♪",
      circle: false,
    },
    {
      label: "年度歌手",
      title: d.topArtist?.artist || "—",
      sub: d.topArtist ? `${fmtInt(d.topArtist.plays)} 次播放` : "",
      img: imgFor(assets, d.topArtist?.path),
      initial: d.topArtist?.artist || "♪",
      circle: true,
    },
  ];
  const cardW = (CW2 - 40) / 3;
  cards.forEach((card, i) => {
    const x = SM + i * (cardW + 20);
    const y = 696;
    reveal(
      ctx,
      tt,
      0.2 + i * 0.03,
      () => {
        rr(ctx, x, y, cardW, 240, 20);
        ctx.fillStyle = "rgba(255,255,255,0.04)";
        ctx.fill();
        ctx.strokeStyle = "rgba(255,255,255,0.08)";
        ctx.stroke();
        text(ctx, card.label, x + cardW / 2, y + 32, {
          size: 17,
          weight: 600,
          color: rgba(P.accent, 1),
          align: "center",
        });
        if (card.circle) {
          ctx.beginPath();
          ctx.arc(x + cardW / 2, y + 104, 63, 0, Math.PI * 2);
          ctx.strokeStyle = rgba(P.accent, 0.5);
          ctx.lineWidth = 2;
          ctx.stroke();
          drawCoverCircle(ctx, card.img, x + cardW / 2, y + 104, 56, card.initial, P);
        } else {
          drawCoverRect(ctx, card.img, x + (cardW - 116) / 2, y + 48, 116, 116, 14, card.initial, P);
        }
        text(ctx, card.title, x + cardW / 2, y + 200, {
          size: 21,
          weight: 600,
          color: rgba(INK, 1),
          align: "center",
          maxWidth: cardW - 28,
        });
        text(ctx, card.sub || " ", x + cardW / 2, y + 226, {
          size: 14,
          color: rgba(INK_3, 1),
          align: "center",
          maxWidth: cardW - 28,
        });
      },
      16,
    );
  });

  // 常听歌曲 / 常听歌手
  reveal(ctx, tt, 0.3, () => divider(952), 0);
  reveal(
    ctx,
    tt,
    0.32,
    () => {
      text(ctx, "常听歌曲", SM, 976, { size: 25, weight: 600, color: rgba(INK, 1) });
      text(ctx, "常听歌手", SM + 480, 976, { size: 25, weight: 600, color: rgba(INK, 1) });
    },
    12,
  );

  data.top_tracks.slice(0, 5).forEach((track, i) => {
    const y = 1004 + i * 66;
    reveal(
      ctx,
      tt,
      0.34 + i * 0.02,
      () => {
        text(ctx, pad2(i + 1), SM, y + 36, {
          size: 17,
          weight: 600,
          display: true,
          color: i === 0 ? rgba(P.accent, 1) : rgba(INK, 0.25),
        });
        drawCoverRect(ctx, imgFor(assets, track.path), SM + 28, y + 8, 46, 46, 8, track.title, P);
        text(ctx, track.title || "未知曲目", SM + 86, y + 30, {
          size: 20,
          weight: 500,
          color: rgba(INK, 0.95),
          maxWidth: 260,
        });
        text(ctx, track.artist || "未知歌手", SM + 86, y + 52, {
          size: 14,
          color: rgba(INK_3, 1),
          maxWidth: 260,
        });
        text(ctx, `${fmtInt(track.plays)} 次`, SM + 440, y + 32, {
          size: 16,
          color: rgba(INK_2, 1),
          align: "right",
        });
        if (i < 4) {
          ctx.strokeStyle = "rgba(255,255,255,0.05)";
          ctx.lineWidth = 1;
          ctx.beginPath();
          ctx.moveTo(SM + 86, y + 62);
          ctx.lineTo(SM + 440, y + 62);
          ctx.stroke();
        }
      },
      12,
    );
  });

  data.top_artists.slice(0, 5).forEach((artist, i) => {
    const x = SM + 480;
    const y = 1004 + i * 66;
    reveal(
      ctx,
      tt,
      0.35 + i * 0.02,
      () => {
        text(ctx, pad2(i + 1), x, y + 36, {
          size: 17,
          weight: 600,
          display: true,
          color: i === 0 ? rgba(P.accent, 1) : rgba(INK, 0.25),
        });
        text(ctx, artist.artist || "未知歌手", x + 40, y + 32, {
          size: 21,
          weight: 500,
          color: rgba(INK, 0.95),
          maxWidth: 280,
        });
        text(ctx, formatListenDuration(artist.total_ms), x + 440, y + 32, {
          size: 15,
          color: rgba(INK_3, 1),
          align: "right",
        });
        if (i < 4) {
          ctx.strokeStyle = "rgba(255,255,255,0.05)";
          ctx.lineWidth = 1;
          ctx.beginPath();
          ctx.moveTo(x + 40, y + 62);
          ctx.lineTo(x + 440, y + 62);
          ctx.stroke();
        }
      },
      12,
    );
  });

  // 生物钟 / 年代偏好
  reveal(ctx, tt, 0.45, () => divider(1362), 0);
  reveal(
    ctx,
    tt,
    0.47,
    () => {
      text(ctx, "音乐生物钟", SM, 1380, { size: 25, weight: 600, color: rgba(INK, 1) });
      text(ctx, "年代偏好", SM + 480, 1380, { size: 25, weight: 600, color: rgba(INK, 1) });
    },
    12,
  );

  reveal(
    ctx,
    tt,
    0.49,
    () => {
      const peak = d.peakHour >= 0 ? `${pad2(d.peakHour)}:00` : "--:--";
      setFont(ctx, 42, 700, true);
      ctx.fillStyle = rgba(P.accent, 1);
      ctx.textAlign = "left";
      ctx.textBaseline = "alphabetic";
      ctx.fillText(peak, SM, 1450);
      text(
        ctx,
        `最活跃时段 · 深夜 0–5 点 ${fmtInt(d.lateNightPlays)} 首（${Math.round(d.lateNightShare * 100)}%）`,
        SM,
        1482,
        { size: 15, color: rgba(INK_3, 1), maxWidth: 440 },
      );

      const baseY = 1590;
      const maxH = 82;
      const gap = 3;
      const barW = (440 - gap * 23) / 24;
      const maxPlays = Math.max(1, ...data.hour_hist);
      data.hour_hist.forEach((n, h) => {
        const x = SM + h * (barW + gap);
        const hgt = Math.max(n > 0 ? 6 : 2, (n / maxPlays) * maxH);
        ctx.fillStyle =
          h === d.peakHour ? rgba(P.accent, 1) : rgba(P.accent, n > 0 ? 0.3 : 0.1);
        rr(ctx, x, baseY - hgt, barW, hgt, Math.min(4, barW / 2));
        ctx.fill();
      });
      for (const h of [0, 6, 12, 18]) {
        text(ctx, String(h), SM + h * (barW + gap) + barW / 2, baseY + 18, {
          size: 11,
          color: rgba(INK_3, 1),
          align: "center",
        });
      }
    },
    14,
  );

  const topDecades = [...d.decades].sort((a, b) => b.total_ms - a.total_ms).slice(0, 5);
  topDecades.forEach((item, i) => {
    const x = SM + 480;
    const y = 1412 + i * 39;
    const isFav = item.decade === d.favoriteDecade;
    reveal(
      ctx,
      tt,
      0.5 + i * 0.025,
      () => {
        text(ctx, item.label, x, y + 25, {
          size: 16,
          color: isFav ? rgba(P.accent, 1) : rgba(INK_2, 1),
        });
        rr(ctx, x + 78, y + 12, 300, 12, 6);
        ctx.fillStyle = "rgba(255,255,255,0.05)";
        ctx.fill();
        const w = Math.max(12, 300 * item.ratio);
        ctx.fillStyle =
          item.decade === 0
            ? rgba(INK_3, 0.5)
            : isFav
              ? rgba(P.accent, 1)
              : rgba(P.accent, 0.3);
        rr(ctx, x + 78, y + 12, w, 12, 6);
        ctx.fill();
        const pct = item.share * 100;
        text(ctx, pct >= 10 ? `${Math.round(pct)}%` : `${pct.toFixed(1)}%`, x + 440, y + 25, {
          size: 14,
          color: isFav ? rgba(P.accent, 1) : rgba(INK_3, 1),
          align: "right",
        });
      },
      10,
    );
  });

  // 音乐日历（周栅格）
  reveal(ctx, tt, 0.58, () => divider(1634), 0);
  reveal(
    ctx,
    tt,
    0.6,
    () => {
      text(ctx, "音乐日历", SM, 1654, { size: 25, weight: 600, color: rgba(INK, 1) });
      const bestDay = d.bestDay
        ? `${Number(d.bestDay.date.slice(5, 7))} 月 ${Number(d.bestDay.date.slice(8, 10))} 日`
        : "—";
      text(
        ctx,
        `${fmtInt(d.daysListened)} 天有音乐 · 最长连续 ${fmtInt(d.longestStreak)} 天 · 最投入 ${bestDay}`,
        SUMMARY_W - SM,
        1654,
        { size: 15, color: rgba(INK_2, 1), align: "right", maxWidth: 620 },
      );
    },
    12,
  );

  reveal(
    ctx,
    tt,
    0.63,
    () => {
      const cell = 8;
      const gap = 2;
      const step = cell + gap;
      const jan1 = new Date(d.year, 0, 1);
      const jan1Weekday = jan1.getDay();
      const days = isLeapYear(d.year) ? 366 : 365;
      const cols = Math.ceil((jan1Weekday + days) / 7);
      const gx = (SUMMARY_W - (cols * step - gap)) / 2;
      const gy = 1680;
      const today = new Date();
      const todayKey = fmtDateFull(today);
      const maxPlays = Math.max(1, ...Array.from(d.dailyByDate.values()).map((v) => v.plays));

      for (let i = 0; i < days; i++) {
        const dt = new Date(d.year, 0, 1 + i);
        const key = `${dt.getFullYear()}-${pad2(dt.getMonth() + 1)}-${pad2(dt.getDate())}`;
        const rec = d.dailyByDate.get(key);
        const col = Math.floor((jan1Weekday + i) / 7);
        const row = (jan1Weekday + i) % 7;
        let fill: string;
        if (rec) {
          fill = rgba(P.accent, 0.2 + 0.8 * Math.pow(rec.plays / maxPlays, 0.55));
        } else if (today.getFullYear() === d.year && key > todayKey) {
          fill = "rgba(255,255,255,0.02)";
        } else {
          fill = "rgba(255,255,255,0.05)";
        }
        ctx.fillStyle = fill;
        rr(ctx, gx + col * step, gy + row * step, cell, cell, 2);
        ctx.fill();
      }

      text(ctx, "少", SUMMARY_W - SM - 96, 1768, {
        size: 13,
        color: rgba(INK_3, 1),
      });
      for (let i = 0; i < 4; i++) {
        ctx.fillStyle = rgba(P.accent, [0.18, 0.4, 0.66, 0.95][i]);
        rr(ctx, SUMMARY_W - SM - 80 + i * 14, 1759, 10, 10, 2);
        ctx.fill();
      }
      text(ctx, "多", SUMMARY_W - SM, 1768, {
        size: 13,
        color: rgba(INK_3, 1),
        align: "right",
      });
    },
    14,
  );

  reveal(
    ctx,
    tt,
    0.7,
    () => {
      const first = d.firstEvent;
      const last = d.lastEvent;
      let line = "音乐继续，故事未完。";
      if (first && last) {
        const same = first.id === last.id && first.started_at === last.started_at;
        if (same) {
          line = `这一年，你只认真听了《${ellipsize(ctx, first.title || "未知曲目", 260)}》`;
        } else {
          const a = ellipsize(ctx, first.title || "未知曲目", 200);
          const b = ellipsize(ctx, last.title || "未知曲目", 200);
          line = `从《${a}》开始，到《${b}》结束 · ${fmtMonthDay(first.started_at)} — ${fmtMonthDay(last.started_at)}`;
        }
      }
      text(ctx, line, SUMMARY_W / 2, 1804, {
        size: 17,
        color: rgba(INK_2, 1),
        align: "center",
        maxWidth: CW2,
      });
    },
    10,
  );

  divider(1838);
  text(ctx, `AxMusic · ${d.year} 年度听歌报告`, SM, 1874, {
    size: 15,
    color: rgba(INK, 0.3),
  });
  text(ctx, "全部内容总结", SUMMARY_W - SM, 1874, {
    size: 15,
    color: rgba(INK, 0.3),
    align: "right",
  });

  ctx.restore();
}

// ── 总结图共用部件（方形 / 16:9）────────────────────────────────────

function summaryRule(ctx: CanvasRenderingContext2D, x: number, y: number, w: number, alpha = 0.08) {
  ctx.strokeStyle = `rgba(255,255,255,${alpha})`;
  ctx.lineWidth = 1;
  ctx.beginPath();
  ctx.moveTo(x, y);
  ctx.lineTo(x + w, y);
  ctx.stroke();
}

function summaryBrand(ctx: CanvasRenderingContext2D, P: Palette, year: number, m: number, r: number, y: number) {
  ctx.fillStyle = rgba(P.accent, 1);
  ctx.beginPath();
  ctx.arc(m + 5, y, 5, 0, Math.PI * 2);
  ctx.fill();
  text(ctx, "AxMusic", m + 22, y + 8, {
    size: 22,
    weight: 600,
    display: true,
    color: rgba(INK, 0.55),
  });
  text(ctx, String(year), r, y + 8, {
    size: 22,
    weight: 600,
    display: true,
    color: rgba(INK, 0.45),
    align: "right",
  });
}

/** 大时长数字 + 单位后缀，返回占位右缘 x。 */
function summaryHeroHours(
  ctx: CanvasRenderingContext2D,
  d: AnnualDerived,
  x: number,
  baselineY: number,
  fontSize: number,
  suffixSize: number,
): number {
  const big = d.underHour ? String(d.minutesInt) : String(d.hoursInt);
  const suffix = d.underHour
    ? "分钟"
    : d.minutesInt > 0
      ? `小时 ${d.minutesInt} 分`
      : "小时";
  setFont(ctx, fontSize, 700, true);
  ctx.fillStyle = rgba(INK, 1);
  ctx.textAlign = "left";
  ctx.textBaseline = "alphabetic";
  ctx.fillText(big, x, baselineY);
  const w = ctx.measureText(big).width;
  text(ctx, suffix, x + w + 18, baselineY - Math.round(fontSize * 0.08), {
    size: suffixSize,
    weight: 500,
    display: true,
    color: rgba(INK_2, 1),
  });
  setFont(ctx, suffixSize, 500, true);
  return x + w + 18 + ctx.measureText(suffix).width;
}

function summaryCurve(
  ctx: CanvasRenderingContext2D,
  P: Palette,
  d: AnnualDerived,
  x: number,
  y: number,
  w: number,
  h: number,
  labelSize: number,
  monthSize: number,
) {
  text(ctx, "全年的听歌曲线", x, y - 18, { size: labelSize, color: rgba(INK_3, 1) });
  if (d.newTracks > 0) {
    text(ctx, `今年新听 ${fmtInt(d.newTracks)} 首`, x + w, y - 18, {
      size: Math.max(13, labelSize - 3),
      color: rgba(P.accent, 0.95),
      align: "right",
      maxWidth: w * 0.55,
    });
  }
  summaryRule(ctx, x, y + h, w, 0.08);
  const curve = buildWeeklyCurve(d);
  if (!curve) return;
  const px = drawCurveShape(ctx, P, x, y, w, h, curve);
  const jan1 = dayNumber(`${d.year}-01-01`);
  for (let m = 1; m <= 12; m += 2) {
    const dayIdx = dayNumber(`${d.year}-${pad2(m)}-01`) - jan1;
    text(ctx, `${m} 月`, px(Math.floor(dayIdx / 7)), y + h + 32, {
      size: monthSize,
      color: rgba(INK_3, 1),
    });
  }
}

function summaryHourChart(
  ctx: CanvasRenderingContext2D,
  P: Palette,
  d: AnnualDerived,
  hourHist: number[],
  x: number,
  baseY: number,
  w: number,
  maxH: number,
  gap: number,
  labelSize: number,
) {
  const barW = (w - gap * 23) / 24;
  const maxPlays = Math.max(1, ...hourHist);
  hourHist.forEach((n, h) => {
    const bx = x + h * (barW + gap);
    const hgt = Math.max(n > 0 ? 6 : 2, (n / maxPlays) * maxH);
    ctx.fillStyle = h === d.peakHour ? rgba(P.accent, 1) : rgba(P.accent, n > 0 ? 0.3 : 0.1);
    rr(ctx, bx, baseY - hgt, barW, hgt, Math.min(4, barW / 2));
    ctx.fill();
  });
  for (const h of [0, 6, 12, 18]) {
    text(ctx, String(h), x + h * (barW + gap) + barW / 2, baseY + labelSize + 7, {
      size: labelSize,
      color: rgba(INK_3, 1),
      align: "center",
    });
  }
}

function summaryDecades(
  ctx: CanvasRenderingContext2D,
  P: Palette,
  d: AnnualDerived,
  x: number,
  startY: number,
  w: number,
  rowH: number,
  labelSize: number,
  pctSize: number,
  barH: number,
) {
  const labelW = Math.round(labelSize * 5.4);
  const pctW = Math.round(pctSize * 3.8);
  const barX = x + labelW;
  const barMaxW = w - labelW - pctW;
  const topDecades = [...d.decades].sort((a, b) => b.total_ms - a.total_ms).slice(0, 5);
  topDecades.forEach((item, i) => {
    const y = startY + i * rowH;
    const ty = y + Math.round(rowH * 0.66);
    const isFav = item.decade === d.favoriteDecade;
    text(ctx, item.label, x, ty, {
      size: labelSize,
      weight: isFav ? 600 : 400,
      color: isFav ? rgba(P.accent, 1) : rgba(INK_2, 1),
      maxWidth: labelW - 8,
    });
    const barY = ty - labelSize * 0.36 - barH / 2;
    rr(ctx, barX, barY, barMaxW, barH, barH / 2);
    ctx.fillStyle = "rgba(255,255,255,0.05)";
    ctx.fill();
    const bw = Math.max(barH, barMaxW * item.ratio);
    ctx.fillStyle =
      item.decade === 0
        ? rgba(INK_3, 0.5)
        : isFav
          ? rgba(P.accent, 1)
          : rgba(P.accent, 0.3);
    rr(ctx, barX, barY, bw, barH, barH / 2);
    ctx.fill();
    const pct = item.share * 100;
    text(ctx, pct >= 10 ? `${Math.round(pct)}%` : `${pct.toFixed(1)}%`, x + w, ty, {
      size: pctSize,
      color: isFav ? rgba(P.accent, 1) : rgba(INK_3, 1),
      align: "right",
      display: true,
    });
  });
}

function summaryHeatmap(
  ctx: CanvasRenderingContext2D,
  P: Palette,
  d: AnnualDerived,
  centerX: number,
  gy: number,
  cell: number,
  gap: number,
): number {
  const step = cell + gap;
  const jan1 = new Date(d.year, 0, 1);
  const jan1Weekday = jan1.getDay();
  const days = isLeapYear(d.year) ? 366 : 365;
  const cols = Math.ceil((jan1Weekday + days) / 7);
  const gridW = cols * step - gap;
  const gx = centerX - gridW / 2;
  const today = new Date();
  const todayKey = fmtDateFull(today);
  const maxPlays = Math.max(1, ...Array.from(d.dailyByDate.values()).map((v) => v.plays));

  for (let i = 0; i < days; i++) {
    const dt = new Date(d.year, 0, 1 + i);
    const key = `${dt.getFullYear()}-${pad2(dt.getMonth() + 1)}-${pad2(dt.getDate())}`;
    const rec = d.dailyByDate.get(key);
    const col = Math.floor((jan1Weekday + i) / 7);
    const row = (jan1Weekday + i) % 7;
    let fill: string;
    if (rec) {
      fill = rgba(P.accent, 0.2 + 0.8 * Math.pow(rec.plays / maxPlays, 0.55));
    } else if (today.getFullYear() === d.year && key > todayKey) {
      fill = "rgba(255,255,255,0.02)";
    } else {
      fill = "rgba(255,255,255,0.05)";
    }
    ctx.fillStyle = fill;
    rr(ctx, gx + col * step, gy + row * step, cell, cell, Math.min(2, cell / 3));
    ctx.fill();
  }
  return gy + 7 * step - gap;
}

/** 色阶图例：返回右缘 x（align=left 时 x 为左缘，align=right 时 x 为右缘）。 */
function summaryHeatLegend(
  ctx: CanvasRenderingContext2D,
  P: Palette,
  x: number,
  baselineY: number,
  align: "left" | "right" = "left",
  box = 10,
): void {
  const step = box + 4;
  const totalW = 24 + 4 * step + 6 + 14;
  const startX = align === "right" ? x - totalW : x;
  const by = baselineY - box - 1;
  text(ctx, "少", startX, baselineY, { size: 13, color: rgba(INK_3, 1) });
  for (let i = 0; i < 4; i++) {
    ctx.fillStyle = rgba(P.accent, [0.18, 0.4, 0.66, 0.95][i]);
    rr(ctx, startX + 22 + i * step, by, box, box, 2);
    ctx.fill();
  }
  text(ctx, "多", startX + 22 + 4 * step + 4, baselineY, { size: 13, color: rgba(INK_3, 1) });
}

function summaryBestDayText(d: AnnualDerived): string {
  const bestDay = d.bestDay
    ? `${Number(d.bestDay.date.slice(5, 7))} 月 ${Number(d.bestDay.date.slice(8, 10))} 日`
    : "—";
  return `最投入 ${bestDay}`;
}

function summaryFirstLastText(ctx: CanvasRenderingContext2D, d: AnnualDerived, maxPartW: number): string {
  const first = d.firstEvent;
  const last = d.lastEvent;
  if (!first || !last) return "音乐继续，故事未完。";
  const same = first.id === last.id && first.started_at === last.started_at;
  if (same) {
    return `这一年，你只认真听了《${ellipsize(ctx, first.title || "未知曲目", maxPartW)}》`;
  }
  const a = ellipsize(ctx, first.title || "未知曲目", maxPartW);
  const b = ellipsize(ctx, last.title || "未知曲目", maxPartW);
  return `从《${a}》开始，到《${b}》结束 · ${fmtMonthDay(first.started_at)} — ${fmtMonthDay(last.started_at)}`;
}

function summaryTrackRow(
  ctx: CanvasRenderingContext2D,
  P: Palette,
  assets: AnnualAssets,
  track: AnnualReport["top_tracks"][number] | undefined,
  i: number,
  x: number,
  y: number,
  w: number,
  rowH: number,
  coverSize: number,
  showDivider: boolean,
) {
  if (!track) return;
  const coverX = x + 28;
  const coverY = y + (rowH - coverSize) / 2;
  const textX = coverX + coverSize + 12;
  const maxTextW = Math.max(80, x + w - 96 - textX);
  const titleSize = Math.min(24, Math.max(18, Math.round(coverSize * 0.44)));
  const subSize = Math.min(16, Math.max(13, Math.round(coverSize * 0.31)));
  text(ctx, pad2(i + 1), x, coverY + coverSize * 0.62, {
    size: Math.min(20, Math.max(16, Math.round(coverSize * 0.42))),
    weight: 600,
    display: true,
    color: i === 0 ? rgba(P.accent, 1) : rgba(INK, 0.25),
  });
  drawCoverRect(ctx, imgFor(assets, track.path), coverX, coverY, coverSize, coverSize, 8, track.title, P);
  text(ctx, track.title || "未知曲目", textX, coverY + coverSize * 0.4, {
    size: titleSize,
    weight: 500,
    color: rgba(INK, 0.95),
    maxWidth: maxTextW,
  });
  text(ctx, track.artist || "未知歌手", textX, coverY + coverSize * 0.95, {
    size: subSize,
    color: rgba(INK_3, 1),
    maxWidth: maxTextW,
  });
  text(ctx, `${fmtInt(track.plays)} 次`, x + w, coverY + coverSize * 0.6, {
    size: Math.min(18, Math.max(15, Math.round(coverSize * 0.36))),
    color: rgba(INK_2, 1),
    align: "right",
  });
  if (showDivider && i < 4) {
    summaryRule(ctx, textX, y + rowH - 3, x + w - textX, 0.05);
  }
}

function summaryArtistRow(
  ctx: CanvasRenderingContext2D,
  P: Palette,
  artist: AnnualReport["top_artists"][number] | undefined,
  i: number,
  x: number,
  y: number,
  w: number,
  rowH: number,
  fontSize: number,
  showDivider: boolean,
) {
  if (!artist) return;
  const ty = y + rowH * 0.64;
  const indent = Math.round(fontSize * 1.9);
  text(ctx, pad2(i + 1), x, ty, {
    size: Math.max(15, Math.round(fontSize * 0.82)),
    weight: 600,
    display: true,
    color: i === 0 ? rgba(P.accent, 1) : rgba(INK, 0.25),
  });
  text(ctx, artist.artist || "未知歌手", x + indent, ty, {
    size: fontSize,
    weight: 500,
    color: rgba(INK, 0.95),
    maxWidth: w - indent - 124,
  });
  text(ctx, formatListenDuration(artist.total_ms), x + w, ty, {
    size: Math.round(fontSize * 0.8),
    color: rgba(INK_3, 1),
    align: "right",
  });
  if (showDivider && i < 4) {
    summaryRule(ctx, x + indent, y + rowH - 4, w - indent, 0.05);
  }
}

/** 年度三甲竖卡（图标在上、文字居中在下），供方形/竖向空间使用。 */
function summaryTopCardsGrid(
  ctx: CanvasRenderingContext2D,
  P: Palette,
  cards: {
    label: string;
    title: string;
    sub: string;
    img: HTMLImageElement | null;
    initial: string;
    circle: boolean;
  }[],
  x: number,
  y: number,
  totalW: number,
  cardH: number,
  gap: number,
  coverSize: number,
  t: number,
) {
  const cardW = (totalW - gap * 2) / 3;
  cards.forEach((card, i) => {
    const cx = x + i * (cardW + gap);
    reveal(
      ctx,
      t,
      0.2 + i * 0.03,
      () => {
        rr(ctx, cx, y, cardW, cardH, 20);
        ctx.fillStyle = "rgba(255,255,255,0.04)";
        ctx.fill();
        ctx.strokeStyle = "rgba(255,255,255,0.08)";
        ctx.stroke();
        text(ctx, card.label, cx + cardW / 2, y + 34, {
          size: 18,
          weight: 600,
          color: rgba(P.accent, 1),
          align: "center",
        });
        const midX = cx + cardW / 2;
        if (card.circle) {
          const cy = y + 50 + coverSize / 2;
          ctx.beginPath();
          ctx.arc(midX, cy, coverSize / 2 + 7, 0, Math.PI * 2);
          ctx.strokeStyle = rgba(P.accent, 0.5);
          ctx.lineWidth = 2;
          ctx.stroke();
          drawCoverCircle(ctx, card.img, midX, cy, coverSize / 2, card.initial, P);
        } else {
          drawCoverRect(ctx, card.img, midX - coverSize / 2, y + 50, coverSize, coverSize, 14, card.initial, P);
        }
        text(ctx, card.title, midX, y + cardH - 48, {
          size: 23,
          weight: 600,
          color: rgba(INK, 1),
          align: "center",
          maxWidth: cardW - 32,
        });
        text(ctx, card.sub || " ", midX, y + cardH - 20, {
          size: 15,
          color: rgba(INK_3, 1),
          align: "center",
          maxWidth: cardW - 32,
        });
      },
      16,
    );
  });
}

function summaryTopTriple(d: AnnualDerived, assets: AnnualAssets) {
  return [
    {
      label: "年度单曲",
      title: d.topTrack?.title || "—",
      sub: d.topTrack?.artist || "",
      img: imgFor(assets, d.topTrack?.path),
      initial: d.topTrack?.title || "♪",
      circle: false,
    },
    {
      label: "年度专辑",
      title: d.topAlbum?.album || "—",
      sub: d.topAlbum?.artist || "",
      img: imgFor(assets, d.topAlbum?.path),
      initial: d.topAlbum?.album || "♪",
      circle: false,
    },
    {
      label: "年度歌手",
      title: d.topArtist?.artist || "—",
      sub: d.topArtist ? `${fmtInt(d.topArtist.plays)} 次播放` : "",
      img: imgFor(assets, d.topArtist?.path),
      initial: d.topArtist?.artist || "♪",
      circle: true,
    },
  ];
}

/** 单页总结（方形 1:1，1440×1440）：上总览+曲线 → 三甲 → 双榜 → 生物钟/年代/日历三列。 */
function renderSummarySquare(
  ctx: CanvasRenderingContext2D,
  data: AnnualReport,
  d: AnnualDerived,
  assets: AnnualAssets,
  accentHex: string,
  t = 1,
) {
  const P: Palette = { accent: hexToRgb(accentHex) ?? [52, 211, 153] };
  const M = 72;
  const W = 1440 - M * 2; // 1296
  const R = M + W; // 1368
  const tt = Math.min(1, Math.max(0, t));

  ctx.save();
  ctx.clearRect(0, 0, 1440, 1440);
  drawBackdrop(ctx, P, true, 1440, 1440);

  reveal(ctx, tt, 0, () => summaryBrand(ctx, P, d.year, M, R, 74), 10);

  reveal(
    ctx,
    tt,
    0.02,
    () => {
      ctx.fillStyle = rgba(P.accent, 1);
      rr(ctx, M, 122, 30, 4, 2);
      ctx.fill();
      text(ctx, "年度总结", M + 44, 130, { size: 23, weight: 600, color: rgba(P.accent, 1) });
    },
    12,
  );

  reveal(
    ctx,
    tt,
    0.05,
    () => {
      text(ctx, `${d.year} 年度听歌报告`, M, 202, {
        size: 54,
        weight: 600,
        display: true,
        color: rgba(INK, 1),
        maxWidth: W,
      });
    },
    16,
  );

  reveal(ctx, tt, 0.09, () => summaryHeroHours(ctx, d, M, 342, d.underHour ? 124 : 136, 32), 18);

  reveal(
    ctx,
    tt,
    0.13,
    () => {
      text(ctx, `${fmtInt(d.totalPlays)} 次播放 · ${fmtInt(d.uniqueTracks)} 首歌`, M, 386, {
        size: 20,
        color: rgba(INK_2, 1),
        maxWidth: 584,
      });
      text(ctx, `${fmtInt(d.uniqueArtists)} 位歌手 · ${fmtInt(d.uniqueAlbums)} 张专辑`, M, 418, {
        size: 17,
        color: rgba(INK_3, 1),
        maxWidth: 584,
      });
    },
    12,
  );

  const curveX = M + 612;
  reveal(ctx, tt, 0.16, () => summaryCurve(ctx, P, d, curveX, 276, R - curveX, 112, 18, 14), 12);

  reveal(ctx, tt, 0.18, () => summaryRule(ctx, M, 452, W), 0);

  summaryTopCardsGrid(ctx, P, summaryTopTriple(d, assets), M, 476, W, 264, 24, 124, tt);

  reveal(ctx, tt, 0.28, () => summaryRule(ctx, M, 768, W), 0);

  const colW = (W - 56) / 2; // 620
  const col2X = M + colW + 56; // 748
  reveal(
    ctx,
    tt,
    0.3,
    () => {
      text(ctx, "常听歌曲", M, 808, { size: 25, weight: 600, color: rgba(INK, 1) });
      text(ctx, "常听歌手", col2X, 808, { size: 25, weight: 600, color: rgba(INK, 1) });
    },
    12,
  );

  for (let i = 0; i < 5; i++) {
    const rowY = 826 + i * 52;
    reveal(
      ctx,
      tt,
      0.32 + i * 0.02,
      () => summaryTrackRow(ctx, P, assets, data.top_tracks[i], i, M, rowY, colW, 52, 40, false),
      12,
    );
    reveal(
      ctx,
      tt,
      0.33 + i * 0.02,
      () => summaryArtistRow(ctx, P, data.top_artists[i], i, col2X, rowY, colW, 52, 21, false),
      12,
    );
  }

  reveal(ctx, tt, 0.45, () => summaryRule(ctx, M, 1100, W), 0);

  // 生物钟 / 年代偏好 / 音乐日历 三列
  const colW3 = 400;
  const x0 = M;
  const x1 = M + colW3 + 48; // 520
  const x2 = x1 + colW3 + 48; // 968
  reveal(
    ctx,
    tt,
    0.47,
    () => {
      text(ctx, "音乐生物钟", x0, 1136, { size: 23, weight: 600, color: rgba(INK, 1) });
      text(ctx, "年代偏好", x1, 1136, { size: 23, weight: 600, color: rgba(INK, 1) });
      text(ctx, "音乐日历", x2, 1136, { size: 23, weight: 600, color: rgba(INK, 1) });
      text(
        ctx,
        `${fmtInt(d.daysListened)} 天 · 连续 ${fmtInt(d.longestStreak)} 天`,
        x2 + colW3,
        1135,
        { size: 14, color: rgba(INK_2, 1), align: "right", maxWidth: 280 },
      );
    },
    12,
  );

  reveal(
    ctx,
    tt,
    0.49,
    () => {
      const peak = d.peakHour >= 0 ? `${pad2(d.peakHour)}:00` : "--:--";
      setFont(ctx, 36, 700, true);
      ctx.fillStyle = rgba(P.accent, 1);
      ctx.textAlign = "left";
      ctx.textBaseline = "alphabetic";
      ctx.fillText(peak, x0, 1184);
      text(
        ctx,
        `最活跃时段 · 深夜 0–5 点 ${fmtInt(d.lateNightPlays)} 首（${Math.round(d.lateNightShare * 100)}%）`,
        x0,
        1212,
        { size: 14, color: rgba(INK_3, 1), maxWidth: colW3 },
      );
      summaryHourChart(ctx, P, d, data.hour_hist, x0, 1284, colW3, 52, 3, 11);
    },
    14,
  );

  reveal(ctx, tt, 0.5, () => summaryDecades(ctx, P, d, x1, 1147, colW3, 34, 15, 14, 12), 10);

  reveal(
    ctx,
    tt,
    0.6,
    () => {
      summaryHeatmap(ctx, P, d, x2 + colW3 / 2, 1170, 6, 1.5);
      text(ctx, summaryBestDayText(d), x2, 1256, {
        size: 15,
        color: rgba(INK_2, 1),
        maxWidth: colW3,
      });
      summaryHeatLegend(ctx, P, x2, 1306, "left", 10);
    },
    14,
  );

  reveal(
    ctx,
    tt,
    0.68,
    () => {
      text(ctx, summaryFirstLastText(ctx, d, 260), 720, 1338, {
        size: 17,
        color: rgba(INK_2, 1),
        align: "center",
        maxWidth: W,
      });
    },
    10,
  );

  summaryRule(ctx, M, 1360, W);
  text(ctx, `AxMusic · ${d.year} 年度听歌报告`, M, 1394, { size: 15, color: rgba(INK, 0.3) });
  text(ctx, "全部内容总结", R, 1394, { size: 15, color: rgba(INK, 0.3), align: "right" });

  ctx.restore();
}

/** 单页总结（横版 16:9，1920×1080）：左总览+曲线+生物钟 ｜ 中三甲+常听歌曲 ｜ 右歌手+年代+日历。 */
function renderSummaryWide(
  ctx: CanvasRenderingContext2D,
  data: AnnualReport,
  d: AnnualDerived,
  assets: AnnualAssets,
  accentHex: string,
  t = 1,
) {
  const P: Palette = { accent: hexToRgb(accentHex) ?? [52, 211, 153] };
  const W = 1920;
  const H = 1080;
  const M = 72;
  const R = W - M; // 1848
  const tt = Math.min(1, Math.max(0, t));

  ctx.save();
  ctx.clearRect(0, 0, W, H);
  drawBackdrop(ctx, P, true, W, H);

  reveal(ctx, tt, 0, () => summaryBrand(ctx, P, d.year, M, R, 66), 10);

  // 分栏竖线
  ctx.strokeStyle = "rgba(255,255,255,0.055)";
  ctx.lineWidth = 1;
  for (const vx of [596, 1264]) {
    ctx.beginPath();
    ctx.moveTo(vx, 120);
    ctx.lineTo(vx, 984);
    ctx.stroke();
  }

  // ── 左栏 (x=72, w=500) ──
  const lx = 72;
  const lw = 500;
  reveal(
    ctx,
    tt,
    0.02,
    () => {
      ctx.fillStyle = rgba(P.accent, 1);
      rr(ctx, lx, 122, 30, 4, 2);
      ctx.fill();
      text(ctx, "年度总结", lx + 44, 130, { size: 22, weight: 600, color: rgba(P.accent, 1) });
    },
    12,
  );

  reveal(
    ctx,
    tt,
    0.05,
    () => {
      text(ctx, `${d.year} 年度听歌报告`, lx, 192, {
        size: 44,
        weight: 600,
        display: true,
        color: rgba(INK, 1),
        maxWidth: lw,
      });
    },
    16,
  );

  reveal(ctx, tt, 0.08, () => summaryHeroHours(ctx, d, lx, 340, d.underHour ? 114 : 126, 28), 18);

  reveal(
    ctx,
    tt,
    0.12,
    () => {
      text(ctx, `${fmtInt(d.totalPlays)} 次播放 · ${fmtInt(d.uniqueTracks)} 首歌`, lx, 388, {
        size: 20,
        color: rgba(INK_2, 1),
        maxWidth: lw,
      });
      text(ctx, `${fmtInt(d.uniqueArtists)} 位歌手 · ${fmtInt(d.uniqueAlbums)} 张专辑`, lx, 420, {
        size: 18,
        color: rgba(INK_3, 1),
        maxWidth: lw,
      });
    },
    12,
  );

  reveal(ctx, tt, 0.16, () => summaryCurve(ctx, P, d, lx, 496, lw, 136, 18, 14), 12);

  reveal(ctx, tt, 0.2, () => summaryRule(ctx, lx, 704, lw), 0);

  reveal(
    ctx,
    tt,
    0.24,
    () => {
      text(ctx, "音乐生物钟", lx, 748, { size: 24, weight: 600, color: rgba(INK, 1) });
      const peak = d.peakHour >= 0 ? `${pad2(d.peakHour)}:00` : "--:--";
      setFont(ctx, 46, 700, true);
      ctx.fillStyle = rgba(P.accent, 1);
      ctx.textAlign = "left";
      ctx.textBaseline = "alphabetic";
      ctx.fillText(peak, lx, 814);
      text(
        ctx,
        `最活跃时段 · 深夜 0–5 点 ${fmtInt(d.lateNightPlays)} 首（${Math.round(d.lateNightShare * 100)}%）`,
        lx,
        848,
        { size: 16, color: rgba(INK_3, 1), maxWidth: lw },
      );
      summaryHourChart(ctx, P, d, data.hour_hist, lx, 966, lw, 88, 4, 12);
    },
    16,
  );

  // ── 中栏 (x=620, w=620)：年度三甲横卡 + 常听歌曲 ──
  const mx = 620;
  const mw = 620;
  const cards = summaryTopTriple(d, assets);
  cards.forEach((card, i) => {
    const y = 124 + i * 120;
    reveal(
      ctx,
      tt,
      0.06 + i * 0.04,
      () => {
        rr(ctx, mx, y, mw, 110, 18);
        ctx.fillStyle = "rgba(255,255,255,0.04)";
        ctx.fill();
        ctx.strokeStyle = "rgba(255,255,255,0.08)";
        ctx.stroke();
        if (card.circle) {
          ctx.beginPath();
          ctx.arc(mx + 54, y + 55, 42, 0, Math.PI * 2);
          ctx.strokeStyle = rgba(P.accent, 0.5);
          ctx.lineWidth = 2;
          ctx.stroke();
          drawCoverCircle(ctx, card.img, mx + 54, y + 55, 37, card.initial, P);
        } else {
          drawCoverRect(ctx, card.img, mx + 12, y + 13, 84, 84, 14, card.initial, P);
        }
        text(ctx, card.label, mx + 110, y + 30, {
          size: 15,
          weight: 600,
          color: rgba(P.accent, 1),
        });
        text(ctx, card.title, mx + 110, y + 63, {
          size: 24,
          weight: 600,
          color: rgba(INK, 1),
          maxWidth: mw - 130,
        });
        text(ctx, card.sub || " ", mx + 110, y + 90, {
          size: 16,
          color: rgba(INK_3, 1),
          maxWidth: mw - 130,
        });
      },
      18,
    );
  });

  reveal(ctx, tt, 0.28, () => summaryRule(ctx, mx, 506, mw), 0);
  reveal(
    ctx,
    tt,
    0.3,
    () => text(ctx, "常听歌曲", mx, 552, { size: 25, weight: 600, color: rgba(INK, 1) }),
    12,
  );

  for (let i = 0; i < 5; i++) {
    const rowY = 572 + i * 80;
    reveal(
      ctx,
      tt,
      0.32 + i * 0.025,
      () => summaryTrackRow(ctx, P, assets, data.top_tracks[i], i, mx, rowY, mw, 80, 54, true),
      12,
    );
  }

  // ── 右栏 (x=1288, w=560)：常听歌手 + 年代 + 日历 ──
  const rx = 1288;
  const rw = 560;
  reveal(
    ctx,
    tt,
    0.14,
    () => text(ctx, "常听歌手", rx, 154, { size: 25, weight: 600, color: rgba(INK, 1) }),
    12,
  );

  for (let i = 0; i < 5; i++) {
    const rowY = 176 + i * 62;
    reveal(
      ctx,
      tt,
      0.16 + i * 0.02,
      () => summaryArtistRow(ctx, P, data.top_artists[i], i, rx, rowY, rw, 62, 22, true),
      12,
    );
  }

  reveal(ctx, tt, 0.28, () => summaryRule(ctx, rx, 506, rw), 0);
  reveal(
    ctx,
    tt,
    0.3,
    () => text(ctx, "年代偏好", rx, 552, { size: 25, weight: 600, color: rgba(INK, 1) }),
    12,
  );
  reveal(ctx, tt, 0.34, () => summaryDecades(ctx, P, d, rx, 572, rw, 42, 17, 16, 14), 10);

  reveal(ctx, tt, 0.46, () => summaryRule(ctx, rx, 798, rw), 0);
  reveal(
    ctx,
    tt,
    0.5,
    () => {
      text(ctx, "音乐日历", rx, 842, { size: 25, weight: 600, color: rgba(INK, 1) });
      text(
        ctx,
        `${fmtInt(d.daysListened)} 天有音乐 · 最长连续 ${fmtInt(d.longestStreak)} 天`,
        rx + rw,
        841,
        { size: 15, color: rgba(INK_2, 1), align: "right", maxWidth: 380 },
      );
    },
    12,
  );

  reveal(
    ctx,
    tt,
    0.56,
    () => {
      summaryHeatmap(ctx, P, d, rx + rw / 2, 864, 8, 2);
      text(ctx, summaryBestDayText(d), rx, 974, { size: 16, color: rgba(INK_2, 1) });
      summaryHeatLegend(ctx, P, rx + rw, 974, "right", 10);
    },
    14,
  );

  // ── 底部通栏 ──
  summaryRule(ctx, M, 1012, R - M);
  text(ctx, `AxMusic · ${d.year} 年度听歌报告`, M, 1050, { size: 15, color: rgba(INK, 0.3) });
  reveal(
    ctx,
    tt,
    0.7,
    () => {
      text(ctx, summaryFirstLastText(ctx, d, 330), W / 2, 1050, {
        size: 16,
        color: rgba(INK_2, 1),
        align: "center",
        maxWidth: 1200,
      });
    },
    10,
  );
  text(ctx, "全部内容总结", R, 1050, { size: 15, color: rgba(INK, 0.3), align: "right" });

  ctx.restore();
}

/** 全部内容总结图：按所选比例（9:16 / 1:1 / 16:9）绘制对应排版。 */
export function renderAnnualSummary(
  ctx: CanvasRenderingContext2D,
  data: AnnualReport,
  d: AnnualDerived,
  assets: AnnualAssets,
  accentHex: string,
  t = 1,
  ratio: SummaryRatio = "9:16",
) {
  if (ratio === "1:1") {
    renderSummarySquare(ctx, data, d, assets, accentHex, t);
  } else if (ratio === "16:9") {
    renderSummaryWide(ctx, data, d, assets, accentHex, t);
  } else {
    renderSummaryPortrait(ctx, data, d, assets, accentHex, t);
  }
}

// ── 宽屏 / 方形报告页通用定位工具（不影响 9:16 原页面）────────────────

type PageFn = (s: Scene) => void;

function chromeAt(ctx: CanvasRenderingContext2D, P: Palette, year: number, m: number, r: number, baselineY: number) {
  ctx.save();
  ctx.fillStyle = rgba(P.accent, 1);
  ctx.beginPath();
  ctx.arc(m + 5, baselineY - 8, 5, 0, Math.PI * 2);
  ctx.fill();
  text(ctx, "AxMusic", m + 22, baselineY, {
    size: 24,
    weight: 600,
    display: true,
    color: rgba(INK, 0.62),
  });
  text(ctx, String(year), r, baselineY, {
    size: 24,
    weight: 600,
    display: true,
    color: rgba(INK, 0.45),
    align: "right",
  });
  ctx.restore();
}

function footerAt(
  ctx: CanvasRenderingContext2D,
  year: number,
  index: number,
  count: number,
  m: number,
  r: number,
  lineY: number,
  textY: number,
) {
  ctx.strokeStyle = "rgba(255,255,255,0.08)";
  ctx.lineWidth = 1;
  ctx.beginPath();
  ctx.moveTo(m, lineY);
  ctx.lineTo(r, lineY);
  ctx.stroke();
  text(ctx, `年度听歌报告 · ${year}`, m, textY, { size: 21, color: rgba(INK, 0.32) });
  text(ctx, `${pad2(index + 1)} / ${pad2(count)}`, r, textY, {
    size: 21,
    color: rgba(INK, 0.32),
    align: "right",
    display: true,
  });
}

function kickerAt(ctx: CanvasRenderingContext2D, P: Palette, label: string, x: number, y: number, t: number, start: number) {
  reveal(
    ctx,
    t,
    start,
    () => {
      ctx.fillStyle = rgba(P.accent, 1);
      rr(ctx, x, y, 34, 4, 2);
      ctx.fill();
      text(ctx, label, x + 50, y + 9, { size: 26, weight: 600, color: rgba(P.accent, 1) });
    },
    16,
  );
}

function centerKicker(ctx: CanvasRenderingContext2D, P: Palette, label: string, cx: number, barY: number, t: number, start: number) {
  reveal(
    ctx,
    t,
    start,
    () => {
      ctx.fillStyle = rgba(P.accent, 1);
      rr(ctx, cx - 17, barY, 34, 4, 2);
      ctx.fill();
      text(ctx, label, cx, barY + 50, { size: 26, weight: 600, color: rgba(P.accent, 1), align: "center" });
    },
    16,
  );
}

function headlineAt(
  ctx: CanvasRenderingContext2D,
  titleText: string,
  x: number,
  y: number,
  maxW: number,
  t: number,
  start: number,
  size = 62,
  align: CanvasTextAlign = "left",
) {
  reveal(
    ctx,
    t,
    start,
    () => {
      text(ctx, titleText, x, y, {
        size,
        weight: 600,
        display: true,
        color: rgba(INK, 1),
        maxWidth: maxW,
        align,
      });
    },
    22,
  );
}

/** 黑胶唱片装饰（封面页共用）：外半径 radius，中心 cx/cy。 */
function vinylDisc(ctx: CanvasRenderingContext2D, P: Palette, assets: AnnualAssets, coverPath: string | undefined, fallback: string, cx: number, cy: number, radius: number) {
  ctx.save();
  ctx.beginPath();
  ctx.arc(cx, cy, radius, 0, Math.PI * 2);
  ctx.shadowColor = "rgba(0,0,0,0.55)";
  ctx.shadowBlur = 80;
  ctx.fillStyle = "#07080c";
  ctx.fill();
  ctx.restore();

  const k = radius / 300;
  for (const ratio of [0.967, 0.907, 0.847, 0.787, 0.727]) {
    ctx.strokeStyle = "rgba(255,255,255,0.055)";
    ctx.lineWidth = 1.5;
    ctx.beginPath();
    ctx.arc(cx, cy, radius * ratio, 0, Math.PI * 2);
    ctx.stroke();
  }

  const sheen = ctx.createLinearGradient(cx - 240 * k, cy - 260 * k, cx + 240 * k, cy + 260 * k);
  sheen.addColorStop(0, rgba(P.accent, 0));
  sheen.addColorStop(0.5, rgba(P.accent, 0.16));
  sheen.addColorStop(1, rgba(P.accent, 0));
  ctx.strokeStyle = sheen;
  ctx.lineWidth = Math.round(24 * k);
  ctx.beginPath();
  ctx.arc(cx, cy, radius * 0.94, Math.PI * 0.92, Math.PI * 1.48);
  ctx.stroke();

  const coverSize = Math.round(radius * 1.307);
  coverShadow(ctx, cx - coverSize / 2, cy - coverSize / 2, coverSize, coverSize, coverSize / 2);
  drawCoverRect(ctx, imgFor(assets, coverPath), cx - coverSize / 2, cy - coverSize / 2, coverSize, coverSize, coverSize / 2, fallback, P);

  ctx.fillStyle = "#080a0f";
  ctx.beginPath();
  ctx.arc(cx, cy, Math.round(radius * 0.087), 0, Math.PI * 2);
  ctx.fill();
  ctx.fillStyle = rgba(P.accent, 1);
  ctx.beginPath();
  ctx.arc(cx, cy, Math.round(radius * 0.03), 0, Math.PI * 2);
  ctx.fill();
}

function accentYearGradient(ctx: CanvasRenderingContext2D, P: Palette, d: AnnualDerived, cx: number, baselineY: number, size: number, align: CanvasTextAlign) {
  setFont(ctx, size, 700, true);
  const x0 = align === "center" ? cx - size * 1.4 : cx;
  const g = ctx.createLinearGradient(x0, baselineY - size, x0 + size * 2.8, baselineY);
  g.addColorStop(0, rgba(mix(P.accent, [255, 255, 255], 0.3), 1));
  g.addColorStop(1, rgba(P.accent, 1));
  ctx.fillStyle = g;
  ctx.textAlign = align;
  ctx.textBaseline = "alphabetic";
  ctx.shadowColor = rgba(P.accent, 0.35);
  ctx.shadowBlur = 60;
  ctx.fillText(String(d.year), cx, baselineY);
  ctx.shadowBlur = 0;
}

function statsPill(ctx: CanvasRenderingContext2D, textStr: string, cx: number, y: number, h: number, fontSize: number, align: "center" | "left" = "center", leftX = 0) {
  setFont(ctx, fontSize, 400);
  const w = ctx.measureText(textStr).width + Math.round(fontSize * 2.8);
  const x = align === "center" ? cx - w / 2 : leftX;
  rr(ctx, x, y, w, h, h / 2);
  ctx.fillStyle = "rgba(255,255,255,0.055)";
  ctx.fill();
  ctx.strokeStyle = "rgba(255,255,255,0.1)";
  ctx.stroke();
  text(ctx, textStr, align === "center" ? cx : x + Math.round(fontSize * 1.4), y + h * 0.65, {
    size: fontSize,
    color: rgba(INK, 0.72),
    align: align === "center" ? "center" : "left",
  });
}

function curveBlock(ctx: CanvasRenderingContext2D, P: Palette, d: AnnualDerived, x: number, y: number, w: number, h: number, titleSize: number, monthSize: number) {
  text(ctx, "全年的听歌曲线", x, y - 40, { size: titleSize, color: rgba(INK_3, 1) });
  text(ctx, `共 ${fmtInt(d.totalPlays)} 次播放`, x + w, y - 40, {
    size: Math.round(titleSize * 0.88),
    color: rgba(INK_3, 1),
    align: "right",
  });
  ctx.strokeStyle = "rgba(255,255,255,0.08)";
  ctx.lineWidth = 1;
  ctx.beginPath();
  ctx.moveTo(x, y + h);
  ctx.lineTo(x + w, y + h);
  ctx.stroke();
  const curve = buildWeeklyCurve(d);
  if (!curve) return;
  const px = drawCurveShape(ctx, P, x, y, w, h, curve);
  const jan1 = dayNumber(`${d.year}-01-01`);
  for (let m = 1; m <= 12; m += 2) {
    const dayIdx = dayNumber(`${d.year}-${pad2(m)}-01`) - jan1;
    text(ctx, `${m} 月`, px(Math.floor(dayIdx / 7)), y + h + Math.round(monthSize * 1.8), {
      size: monthSize,
      color: rgba(INK_3, 1),
    });
  }
}

function sharePill(ctx: CanvasRenderingContext2D, P: Palette, d: AnnualDerived, cx: number, y: number, fontSize: number, h: number) {
  const shareText = `占全年听歌时长的 ${Math.max(1, Math.round(d.artistShare * 100))}%`;
  setFont(ctx, fontSize, 500);
  const w = ctx.measureText(shareText).width + 64;
  rr(ctx, cx - w / 2, y, w, h, h / 2);
  ctx.fillStyle = rgba(P.accent, 0.12);
  ctx.fill();
  ctx.strokeStyle = rgba(P.accent, 0.35);
  ctx.stroke();
  text(ctx, shareText, cx, y + h * 0.66, {
    size: fontSize,
    weight: 500,
    color: rgba(P.accent, 1),
    align: "center",
  });
}

function hourBarsAt(
  ctx: CanvasRenderingContext2D,
  P: Palette,
  d: AnnualDerived,
  hourHist: number[],
  x: number,
  baseY: number,
  w: number,
  maxH: number,
  gap: number,
  labelStep: number,
  labelSize: number,
  t: number,
  startT: number,
) {
  ctx.strokeStyle = "rgba(255,255,255,0.08)";
  ctx.lineWidth = 1;
  ctx.beginPath();
  ctx.moveTo(x, baseY);
  ctx.lineTo(x + w, baseY);
  ctx.stroke();
  const barW = (w - gap * 23) / 24;
  const maxPlays = Math.max(1, ...hourHist);
  hourHist.forEach((n, h) => {
    const bx = x + h * (barW + gap);
    reveal(
      ctx,
      t,
      startT + h * 0.006,
      () => {
        const hgt = Math.max(n > 0 ? 10 : 3, (n / maxPlays) * maxH);
        ctx.fillStyle = h === d.peakHour ? rgba(P.accent, 1) : rgba(P.accent, n > 0 ? 0.34 : 0.1);
        rr(ctx, bx, baseY - hgt, barW, hgt, Math.min(6, barW / 2));
        ctx.fill();
      },
      24,
    );
  });
  if (d.peakHour >= 0) {
    const bx = x + d.peakHour * (barW + gap) + barW / 2;
    reveal(ctx, t, startT + 0.2, () => {
      text(ctx, `${fmtInt(d.peakPlays)} 次`, bx, baseY - Math.max(10, (d.peakPlays / maxPlays) * maxH) - 16, {
        size: Math.round(labelSize * 1.15),
        weight: 600,
        color: rgba(P.accent, 1),
        align: "center",
      });
    });
  }
  for (let h = 0; h < 24; h += labelStep) {
    text(ctx, String(h), x + h * (barW + gap) + barW / 2, baseY + labelSize + 14, {
      size: labelSize,
      color: rgba(INK_3, 1),
      align: "center",
    });
  }
}

function decadeBarsAt(
  ctx: CanvasRenderingContext2D,
  P: Palette,
  d: AnnualDerived,
  x: number,
  startY: number,
  w: number,
  rowH: number,
  labelSize: number,
  barH: number,
  t: number,
  startT: number,
) {
  const labelW = Math.round(labelSize * 6.2);
  const pctW = Math.round(labelSize * 4.4);
  const barX = x + labelW;
  const barW = w - labelW - pctW;
  d.decades.forEach((item, i) => {
    const rowY = startY + i * rowH;
    const ty = rowY + rowH / 2 + labelSize * 0.35;
    const isFav = item.decade === d.favoriteDecade;
    reveal(
      ctx,
      t,
      startT + i * 0.035,
      () => {
        text(ctx, item.label, x, ty, {
          size: labelSize,
          weight: isFav ? 600 : 400,
          color: isFav ? rgba(P.accent, 1) : rgba(INK_2, 1),
          maxWidth: labelW - 10,
        });
        const barY = ty - labelSize * 0.36 - barH / 2;
        rr(ctx, barX, barY, barW, barH, barH / 2);
        ctx.fillStyle = "rgba(255,255,255,0.05)";
        ctx.fill();
        const bw = Math.max(barH, barW * item.ratio);
        ctx.fillStyle =
          item.decade === 0
            ? rgba(INK_3, 0.5)
            : isFav
              ? rgba(P.accent, 1)
              : rgba(P.accent, 0.3);
        rr(ctx, barX, barY, bw, barH, barH / 2);
        ctx.fill();
        const pct = item.share * 100;
        text(ctx, pct >= 10 ? `${Math.round(pct)}%` : `${pct.toFixed(1)}%`, x + w, ty, {
          size: Math.round(labelSize * 0.92),
          color: isFav ? rgba(P.accent, 1) : rgba(INK_3, 1),
          align: "right",
          display: true,
        });
      },
      20,
    );
  });
}

/** 首尾曲横式大卡（封面左、文字右），供 1:1 使用。 */
function eventCardRow(ctx: CanvasRenderingContext2D, P: Palette, assets: AnnualAssets, ev: ListenEvent, label: string, x: number, y: number, w: number, h: number, t: number, start: number) {
  reveal(
    ctx,
    t,
    start,
    () => {
      rr(ctx, x, y, w, h, 24);
      ctx.fillStyle = "rgba(255,255,255,0.04)";
      ctx.fill();
      ctx.strokeStyle = "rgba(255,255,255,0.08)";
      ctx.stroke();
      text(ctx, label, x + 44, y + 60, { size: 25, weight: 600, color: rgba(P.accent, 1) });
      const coverSize = 196;
      drawCoverRect(ctx, imgFor(assets, ev.path), x + 44, y + 88, coverSize, coverSize, 18, ev.title, P);
      const tx = x + 276;
      const mw = w - 276 - 48;
      text(ctx, ev.title || "未知曲目", tx, y + 176, { size: 40, weight: 600, color: rgba(INK, 1), maxWidth: mw });
      text(ctx, ev.artist || "未知歌手", tx, y + 224, { size: 27, color: rgba(INK_2, 1), maxWidth: mw });
      text(ctx, fmtMonthDayTime(ev.started_at), tx, y + 292, { size: 24, color: rgba(INK_3, 1), maxWidth: mw });
    },
    26,
  );
}

/** 首尾曲居中大卡（封面居中在上、文字居中在下），供 16:9 使用。 */
function eventCardStack(ctx: CanvasRenderingContext2D, P: Palette, assets: AnnualAssets, ev: ListenEvent, label: string, cx: number, y: number, w: number, h: number, t: number, start: number) {
  reveal(
    ctx,
    t,
    start,
    () => {
      const x = cx - w / 2;
      rr(ctx, x, y, w, h, 24);
      ctx.fillStyle = "rgba(255,255,255,0.04)";
      ctx.fill();
      ctx.strokeStyle = "rgba(255,255,255,0.08)";
      ctx.stroke();
      text(ctx, label, cx, y + 64, { size: 26, weight: 600, color: rgba(P.accent, 1), align: "center" });
      drawCoverRect(ctx, imgFor(assets, ev.path), cx - 120, y + 96, 240, 240, 20, ev.title, P);
      text(ctx, ev.title || "未知曲目", cx, y + 404, { size: 38, weight: 600, color: rgba(INK, 1), align: "center", maxWidth: w - 80 });
      text(ctx, ev.artist || "未知歌手", cx, y + 450, { size: 27, color: rgba(INK_2, 1), align: "center", maxWidth: w - 120 });
      text(ctx, fmtMonthDayTime(ev.started_at), cx, y + 500, { size: 24, color: rgba(INK_3, 1), align: "center" });
    },
    26,
  );
}

function calendarMonthMatrix(ctx: CanvasRenderingContext2D, P: Palette, d: AnnualDerived, gridX: number, gridY: number, cell: number, step: number) {
  const maxPlays = Math.max(1, ...Array.from(d.dailyByDate.values()).map((v) => v.plays));
  const today = new Date();
  const todayKey = fmtDateFull(today);
  const isCurrentYear = today.getFullYear() === d.year;

  for (const day of [1, 5, 10, 15, 20, 25, 30]) {
    text(ctx, String(day), gridX + (day - 1) * step + cell / 2, gridY - 12, {
      size: Math.round(cell * 0.72),
      color: rgba(INK, 0.28),
      align: "center",
    });
  }
  for (let m = 1; m <= 12; m++) {
    const rowY = gridY + (m - 1) * step;
    text(ctx, `${m} 月`, gridX - 18, rowY + cell / 2, {
      size: Math.round(cell * 0.82),
      color: rgba(INK_3, 1),
      align: "right",
      baseline: "middle",
    });
    const daysInMonth = new Date(d.year, m, 0).getDate();
    for (let day = 1; day <= daysInMonth; day++) {
      const key = `${d.year}-${pad2(m)}-${pad2(day)}`;
      const rec = d.dailyByDate.get(key);
      let fill: string;
      if (rec) {
        fill = rgba(P.accent, 0.22 + 0.78 * Math.pow(rec.plays / maxPlays, 0.55));
      } else if (isCurrentYear && key > todayKey) {
        fill = "rgba(255,255,255,0.025)";
      } else {
        fill = "rgba(255,255,255,0.05)";
      }
      ctx.fillStyle = fill;
      rr(ctx, gridX + (day - 1) * step, rowY, cell, cell, Math.min(5, cell * 0.24));
      ctx.fill();
    }
  }
}

function heatLegendAt(ctx: CanvasRenderingContext2D, P: Palette, x: number, baselineY: number, boxSize = 16, fontSize = 18) {
  text(ctx, "少", x, baselineY, { size: fontSize, color: rgba(INK_3, 1) });
  const step = boxSize + 10;
  for (let i = 0; i < 4; i++) {
    ctx.fillStyle = rgba(P.accent, [0.18, 0.4, 0.66, 0.95][i]);
    rr(ctx, x + boxSize * 2.2 + i * step, baselineY - boxSize, boxSize, boxSize, 4);
    ctx.fill();
  }
  text(ctx, "多", x + boxSize * 2.2 + 4 * step + 6, baselineY, { size: fontSize, color: rgba(INK_3, 1) });
}

// ── 16:9（1920×1080）报告页 ────────────────────────────────────────

const WM = 96;
const WR = 1824;
const WW = WR - WM;

function drawCoverPageWide(s: Scene) {
  const { ctx, P, d, assets, t } = s;
  glow(ctx, 1370, 540, 640, P.accent, 0.3);

  reveal(ctx, t, 0.02, () => {
    vinylDisc(ctx, P, assets, d.topTrack?.path, d.topTrack?.title || "A", 1370, 540, 350);
  }, 0, 0.42);

  reveal(ctx, t, 0.05, () => {
    text(ctx, "AXMUSIC 呈献", 160, 236, { size: 24, weight: 600, color: rgba(INK, 0.5) });
  });
  reveal(ctx, t, 0.16, () => {
    accentYearGradient(ctx, P, d, 160, 486, 200, "left");
  });
  reveal(ctx, t, 0.24, () => {
    text(ctx, "年度听歌报告", 160, 600, { size: 64, weight: 600, display: true, color: rgba(INK, 1) });
  });
  reveal(ctx, t, 0.3, () => {
    text(ctx, "这一年的旋律，都在这里。", 160, 672, { size: 30, color: rgba(INK_2, 1) });
  });
  reveal(ctx, t, 0.36, () => {
    statsPill(ctx, `共 ${d.totalText} · ${fmtInt(d.totalPlays)} 次播放`, 0, 732, 68, 27, "left", 160);
  });
}

function drawOverviewPageWide(s: Scene) {
  const { ctx, P, d, t } = s;
  kickerAt(ctx, P, "全年回顾", WM, 132, t, 0.02);
  headlineAt(ctx, "这一年，音乐陪你走过", WM, 224, 1100, t, 0.06, 56);

  reveal(ctx, t, 0.12, () => {
    const big = d.underHour ? String(d.minutesInt) : String(d.hoursInt);
    setFont(ctx, d.underHour ? 174 : 188, 700, true);
    ctx.fillStyle = rgba(INK, 1);
    ctx.textAlign = "left";
    ctx.textBaseline = "alphabetic";
    ctx.fillText(big, WM, 456);
    const w = ctx.measureText(big).width;
    text(ctx, d.underHour ? "分钟" : "小时", WM + w + 20, 444, { size: 38, weight: 500, display: true, color: rgba(INK_2, 1) });
    text(ctx, d.underHour ? `共 ${fmtInt(d.totalPlays)} 次按下播放` : d.minutesInt > 0 ? `又 ${d.minutesInt} 分钟` : "整点整分", WM, 514, {
      size: 28,
      color: rgba(INK_3, 1),
    });
  }, 40);

  const tiles = [
    { value: fmtInt(d.totalPlays), label: "播放次数" },
    { value: fmtInt(d.uniqueTracks), label: "不同歌曲" },
    { value: fmtInt(d.uniqueArtists), label: "不同歌手" },
    { value: fmtInt(d.uniqueAlbums), label: "不同专辑" },
  ];
  const tw = 380;
  const th = 122;
  tiles.forEach((tile, i) => {
    const x = WM + (i % 2) * (tw + 20);
    const y = 576 + Math.floor(i / 2) * (th + 18);
    reveal(ctx, t, 0.18 + i * 0.03, () => {
      rr(ctx, x, y, tw, th, 20);
      ctx.fillStyle = "rgba(255,255,255,0.045)";
      ctx.fill();
      ctx.strokeStyle = "rgba(255,255,255,0.08)";
      ctx.stroke();
      text(ctx, tile.value, x + 30, y + 62, { size: 44, weight: 600, display: true, color: rgba(INK, 1), maxWidth: tw - 60 });
      text(ctx, tile.label, x + 30, y + 102, { size: 21, color: rgba(INK_3, 1) });
    }, 22);
  });

  if (d.newTracks > 0) {
    reveal(ctx, t, 0.34, () => {
      text(ctx, `其中 ${fmtInt(d.newTracks)} 首，是今年第一次听。`, WM, 898, { size: 25, color: rgba(P.accent, 1) });
    });
  }

  reveal(ctx, t, 0.38, () => curveBlock(ctx, P, d, 960, 426, WR - 960, 360, 26, 20), 22);
}

function drawTopSongPageWide(s: Scene) {
  const { ctx, P, d, assets, t } = s;
  const track = d.topTrack;
  if (!track) return;

  reveal(ctx, t, 0.12, () => {
    coverShadow(ctx, 150, 192, 600, 600, 32);
    drawCoverRect(ctx, imgFor(assets, track.path), 150, 192, 600, 600, 32, track.title, P);
  }, 30, 0.42);

  kickerAt(ctx, P, "年度单曲", 840, 182, t, 0.04);
  headlineAt(ctx, "单曲循环的，是这一首", 840, 268, 940, t, 0.08, 52);

  reveal(ctx, t, 0.2, () => {
    text(ctx, track.title || "未知曲目", 840, 446, { size: 64, weight: 600, display: true, color: rgba(INK, 1), maxWidth: 940 });
    text(ctx, track.artist || "未知歌手", 840, 506, { size: 34, color: rgba(INK_2, 1), maxWidth: 940 });
    ctx.fillStyle = rgba(P.accent, 1);
    rr(ctx, 840, 546, 64, 4, 2);
    ctx.fill();
  });

  const stats = [
    { v: `${fmtInt(track.plays)} 次`, l: "播放" },
    { v: formatListenDuration(track.total_ms), l: "累计时长" },
    {
      v: d.loopCount != null ? `${fmtInt(d.loopCount)} 遍` : `${Math.round(d.totalMs > 0 ? (track.total_ms / d.totalMs) * 100 : 0)}%`,
      l: d.loopCount != null ? "单曲循环" : "占全年",
    },
  ];
  stats.forEach((stat, i) => {
    const x = [840, 1160, 1480][i];
    reveal(ctx, t, 0.28 + i * 0.04, () => {
      text(ctx, stat.v, x, 660, { size: 44, weight: 600, display: true, color: rgba(INK, 1), maxWidth: 290 });
      text(ctx, stat.l, x, 706, { size: 24, color: rgba(INK_3, 1) });
    }, 18);
  });

  reveal(ctx, t, 0.42, () => {
    text(ctx, "有些歌，前奏一响，就是这一年。", 840, 868, { size: 30, color: rgba(INK_2, 1) });
  });
}

function drawTopSongsPageWide(s: Scene) {
  const { ctx, P, d, data, assets, t } = s;
  kickerAt(ctx, P, "年度歌单", WM, 124, t, 0.02);
  headlineAt(ctx, "听得最多的歌", WM, 208, 900, t, 0.06, 56);
  reveal(ctx, t, 0.1, () => {
    text(ctx, `共 ${fmtInt(d.uniqueTracks)} 首歌陪你走过这一年。`, WR, 204, { size: 24, color: rgba(INK_3, 1), align: "right" });
  });

  data.top_tracks.slice(0, 5).forEach((track, i) => {
    const rowY = 258 + i * 134;
    reveal(ctx, t, 0.1 + i * 0.05, () => {
      text(ctx, pad2(i + 1), WM, rowY + 76, {
        size: 44,
        weight: 700,
        display: true,
        color: i === 0 ? rgba(P.accent, 1) : rgba(INK, 0.24),
      });
      drawCoverRect(ctx, imgFor(assets, track.path), WM + 74, rowY + 8, 104, 104, 14, track.title, P);
      text(ctx, track.title || "未知曲目", WM + 206, rowY + 56, { size: 38, weight: 600, color: rgba(INK, 1), maxWidth: 1100 });
      text(ctx, track.artist || "未知歌手", WM + 206, rowY + 96, { size: 25, color: rgba(INK_3, 1), maxWidth: 1100 });
      text(ctx, `${fmtInt(track.plays)} 次`, WR, rowY + 56, { size: 28, weight: 600, display: true, color: rgba(INK, 0.88), align: "right" });
      text(ctx, formatListenDuration(track.total_ms), WR, rowY + 96, { size: 23, color: rgba(INK_3, 1), align: "right" });
      if (i < 4) {
        ctx.strokeStyle = "rgba(255,255,255,0.07)";
        ctx.lineWidth = 1;
        ctx.beginPath();
        ctx.moveTo(WM + 206, rowY + 126);
        ctx.lineTo(WR, rowY + 126);
        ctx.stroke();
      }
    }, 24);
  });
}

function drawTopArtistPageWide(s: Scene) {
  const { ctx, P, d, data, assets, t } = s;
  const artist = d.topArtist;
  if (!artist) return;
  const name = artist.artist || "未知歌手";
  kickerAt(ctx, P, "年度歌手", WM, 124, t, 0.02);
  headlineAt(ctx, "TA 的声音，陪了你最久", WM, 206, 1200, t, 0.06, 56);

  reveal(ctx, t, 0.12, () => {
    glow(ctx, 460, 466, 340, P.accent, 0.24);
    ctx.beginPath();
    ctx.arc(460, 466, 168, 0, Math.PI * 2);
    ctx.strokeStyle = rgba(P.accent, 0.55);
    ctx.lineWidth = 3;
    ctx.stroke();
    coverShadow(ctx, 460 - 154, 466 - 154, 308, 308, 154);
    drawCoverCircle(ctx, imgFor(assets, artist.path), 460, 466, 154, name, P);
  }, 26, 0.42);

  reveal(ctx, t, 0.2, () => {
    text(ctx, name, 460, 726, { size: 58, weight: 700, display: true, color: rgba(INK, 1), align: "center", maxWidth: 720 });
    text(ctx, `${fmtInt(artist.plays)} 次播放 · ${formatListenDuration(artist.total_ms)}`, 460, 782, {
      size: 26,
      color: rgba(INK_2, 1),
      align: "center",
      maxWidth: 740,
    });
  });

  reveal(ctx, t, 0.27, () => sharePill(ctx, P, d, 460, 812, 24, 52));

  const others = data.top_artists.slice(1, 5);
  const rx = 1010;
  const rw = WR - rx;
  if (others.length > 0) {
    reveal(ctx, t, 0.3, () => text(ctx, "常听歌手", rx, 306, { size: 26, color: rgba(INK_3, 1) }));
    others.forEach((it, i) => {
      const rowY = 336 + i * 124;
      reveal(ctx, t, 0.32 + i * 0.04, () => {
        text(ctx, pad2(i + 2), rx, rowY + 54, { size: 30, weight: 600, display: true, color: rgba(INK, 0.3) });
        text(ctx, it.artist || "未知歌手", rx + 74, rowY + 56, { size: 38, weight: 500, color: rgba(INK, 0.92), maxWidth: rw - 74 - 210 });
        text(ctx, formatListenDuration(it.total_ms), WR, rowY + 54, { size: 28, color: rgba(INK_3, 1), align: "right" });
        ctx.strokeStyle = "rgba(255,255,255,0.06)";
        ctx.lineWidth = 1;
        ctx.beginPath();
        ctx.moveTo(rx + 74, rowY + 92);
        ctx.lineTo(WR, rowY + 92);
        ctx.stroke();
      }, 18);
    });
    reveal(ctx, t, 0.52, () => {
      text(ctx, "同一个声音，陪你走过四季。", rx, 868, { size: 26, color: rgba(INK_2, 1) });
    });
  } else {
    reveal(ctx, t, 0.36, () => {
      text(ctx, "今年，TA 是你最常按下播放的名字。", rx + rw / 2, 520, { size: 28, color: rgba(INK_2, 1), align: "center", maxWidth: rw });
      text(ctx, "同一个声音，陪你走过四季。", rx + rw / 2, 584, { size: 26, color: rgba(INK_3, 1), align: "center", maxWidth: rw });
    });
  }
}

function drawAlbumPageWide(s: Scene) {
  const { ctx, P, d, data, assets, t } = s;
  const album = d.topAlbum;
  if (!album) return;

  reveal(ctx, t, 0.12, () => {
    coverShadow(ctx, 96, 250, 520, 520, 28);
    drawCoverRect(ctx, imgFor(assets, album.path), 96, 250, 520, 520, 28, album.album, P);
  }, 30, 0.42);

  kickerAt(ctx, P, "年度专辑", 668, 250, t, 0.04);
  headlineAt(ctx, "整张专辑，反复回响", 668, 326, 556, t, 0.08, 44);

  reveal(ctx, t, 0.2, () => {
    text(ctx, album.album, 668, 446, { size: 48, weight: 600, display: true, color: rgba(INK, 1), maxWidth: 556 });
    text(ctx, album.artist || "未知歌手", 668, 502, { size: 28, color: rgba(INK_2, 1), maxWidth: 556 });
    text(ctx, `播放 ${fmtInt(album.plays)} 次 · ${formatListenDuration(album.total_ms)}`, 668, 562, {
      size: 26,
      color: rgba(INK_3, 1),
      maxWidth: 556,
    });
  });

  reveal(ctx, t, 0.42, () => {
    text(ctx, "有些专辑，属于某个完整的夜晚。", 668, 740, { size: 26, color: rgba(INK_2, 1), maxWidth: 556 });
  });

  const others = data.top_albums.slice(1, 3);
  const rx = 1284;
  const rw = WR - rx;
  if (others.length > 0) {
    reveal(ctx, t, 0.28, () => text(ctx, "另外常听的专辑", rx, 296, { size: 24, color: rgba(INK_3, 1) }));
    others.forEach((it, i) => {
      const rowY = 336 + i * 200;
      reveal(ctx, t, 0.32 + i * 0.05, () => {
        drawCoverRect(ctx, imgFor(assets, it.path), rx, rowY, 136, 136, 16, it.album, P);
        const tx = rx + 164;
        const mw = WR - tx;
        text(ctx, it.album, tx, rowY + 44, { size: 30, weight: 600, color: rgba(INK, 1), maxWidth: mw });
        text(ctx, it.artist || "未知歌手", tx, rowY + 86, { size: 23, color: rgba(INK_3, 1), maxWidth: mw });
        text(ctx, `${fmtInt(it.plays)} 次`, tx, rowY + 124, { size: 24, weight: 600, color: rgba(INK, 0.75), maxWidth: mw });
      }, 18);
    });
  } else {
    reveal(ctx, t, 0.32, () => {
      text(ctx, "一张专辑，从头听到尾。", rx + rw / 2, 470, { size: 26, color: rgba(INK_2, 1), align: "center", maxWidth: rw });
    });
  }
}

function drawClockPageWide(s: Scene) {
  const { ctx, P, d, data, t } = s;
  kickerAt(ctx, P, "音乐生物钟", WM, 124, t, 0.02);
  headlineAt(ctx, "你最常在几点按下播放？", WM, 206, 1150, t, 0.06, 56);

  reveal(ctx, t, 0.12, () => {
    const peakText = d.peakHour >= 0 ? `${pad2(d.peakHour)}:00` : "--:--";
    setFont(ctx, 112, 700, true);
    ctx.textAlign = "right";
    ctx.textBaseline = "alphabetic";
    ctx.fillStyle = rgba(P.accent, 1);
    ctx.shadowColor = rgba(P.accent, 0.4);
    ctx.shadowBlur = 50;
    ctx.fillText(peakText, WR, 210);
    ctx.shadowBlur = 0;
    text(ctx, "今年最活跃的时段", WR, 248, { size: 21, color: rgba(INK_3, 1), align: "right" });
  });

  hourBarsAt(ctx, P, d, data.hour_hist, WM, 700, WW, 300, 11, 1, 19, t, 0.16);

  reveal(ctx, t, 0.36, () => {
    text(ctx, `深夜 0–5 点，你听了 ${fmtInt(d.lateNightPlays)} 首`, WM, 812, { size: 29, color: rgba(INK_2, 1) });
    text(ctx, `占全年播放的 ${Math.round(d.lateNightShare * 100)}%`, WM, 856, { size: 24, color: rgba(INK_3, 1) });
    text(ctx, peakCopy(d.peakHour), WR, 830, { size: 30, color: rgba(INK_2, 1), align: "right", maxWidth: 1000 });
  }, 20);
}

function drawCalendarPageWide(s: Scene) {
  const { ctx, P, d, t } = s;
  kickerAt(ctx, P, "音乐日历", WM, 120, t, 0.02);
  headlineAt(ctx, "有音乐的日子，都发着光", WM, 196, 1100, t, 0.06, 54);

  const stats = [
    { v: `${fmtInt(d.daysListened)} 天`, l: "有音乐的日子" },
    { v: `${fmtInt(d.longestStreak)} 天`, l: "最长连续" },
    {
      v: d.bestDay ? `${Number(d.bestDay.date.slice(5, 7))} 月 ${Number(d.bestDay.date.slice(8, 10))} 日` : "—",
      l: "最投入的一天",
    },
  ];
  stats.forEach((stat, i) => {
    const x = WM + i * 300;
    reveal(ctx, t, 0.1 + i * 0.03, () => {
      text(ctx, stat.v, x, 268, { size: 40, weight: 600, display: true, color: i === 0 ? rgba(P.accent, 1) : rgba(INK, 1), maxWidth: 280 });
      text(ctx, stat.l, x, 304, { size: 21, color: rgba(INK_3, 1) });
    }, 18);
  });

  reveal(ctx, t, 0.2, () => calendarMonthMatrix(ctx, P, d, WM + 64, 348, 22, 28), 24, 0.42);
  reveal(ctx, t, 0.36, () => heatLegendAt(ctx, P, WM, 712, 16, 18));

  reveal(ctx, t, 0.42, () => {
    const bestText = d.bestDay ? `最投入的一天，听了 ${formatListenDuration(d.bestDay.total_ms)}。` : "每一天的旋律，都值得被记住。";
    text(ctx, bestText, WM, 812, { size: 26, color: rgba(INK_2, 1), maxWidth: 920 });
    text(ctx, `${fmtInt(d.daysListened)} 天里，你打开过 AxMusic。`, WM, 856, { size: 23, color: rgba(INK_3, 1) });
    text(ctx, "音乐把平常的日子，串成了一条线。", WM, 908, { size: 25, color: rgba(INK_2, 1) });
  }, 22);

  const monthPlays = new Array<number>(12).fill(0);
  for (const rec of d.dailyByDate.values()) {
    const m = Number(rec.date.slice(5, 7)) - 1;
    if (m >= 0 && m < 12) monthPlays[m] += rec.plays;
  }
  const maxMonthPlays = Math.max(1, ...monthPlays);
  const peakMonth = monthPlays.indexOf(maxMonthPlays);

  reveal(ctx, t, 0.44, () => {
    const x = 1120;
    const w = WR - x;
    text(ctx, "每月听歌", x, 268, { size: 26, weight: 600, color: rgba(INK, 1) });
    text(ctx, `最活跃：${peakMonth + 1} 月 · ${fmtInt(maxMonthPlays)} 次`, WR, 268, { size: 22, color: rgba(P.accent, 1), align: "right", maxWidth: w - 140 });

    const baseY = 678;
    const maxH = 330;
    const gap = 14;
    const barW = (w - gap * 11) / 12;
    for (let m = 0; m < 12; m++) {
      const bx = x + m * (barW + gap);
      const hgt = Math.max(monthPlays[m] > 0 ? 6 : 3, (monthPlays[m] / maxMonthPlays) * maxH);
      ctx.fillStyle =
        monthPlays[m] === 0 ? "rgba(255,255,255,0.06)" : m === peakMonth ? rgba(P.accent, 1) : rgba(P.accent, 0.3);
      rr(ctx, bx, baseY - hgt, barW, hgt, Math.min(8, barW / 2));
      ctx.fill();
      text(ctx, `${m + 1} 月`, bx + barW / 2, baseY + 34, {
        size: 18,
        color: m === peakMonth ? rgba(P.accent, 1) : rgba(INK_3, 1),
        align: "center",
      });
    }
  }, 22, 0.42);
}

function drawDecadePageWide(s: Scene) {
  const { ctx, P, d, t } = s;
  kickerAt(ctx, P, "年代偏好", WM, 124, t, 0.02);
  headlineAt(ctx, "你的耳朵，最常回到哪个年代？", WM, 206, 1400, t, 0.06, 54);
  if (d.favoriteDecade == null) return;

  reveal(ctx, t, 0.12, () => {
    setFont(ctx, 104, 700, true);
    ctx.textAlign = "center";
    ctx.textBaseline = "alphabetic";
    ctx.fillStyle = rgba(P.accent, 1);
    ctx.shadowColor = rgba(P.accent, 0.4);
    ctx.shadowBlur = 46;
    ctx.fillText(`${d.favoriteDecade} 年代`, 410, 500);
    ctx.shadowBlur = 0;
    text(ctx, "按曲目发行年份统计", 410, 562, { size: 25, color: rgba(INK_3, 1), align: "center" });
  });

  reveal(ctx, t, 0.4, () => {
    text(ctx, decadeCopy(d.favoriteDecade), 410, 700, { size: 26, color: rgba(INK_2, 1), align: "center", maxWidth: 620 });
  });

  const rowH = Math.min(84, 580 / Math.max(1, d.decades.length));
  decadeBarsAt(ctx, P, d, 900, 290, WR - 900, rowH, 26, 24, t, 0.2);
}

function drawFirstLastPageWide(s: Scene) {
  const { ctx, P, d, assets, t } = s;
  kickerAt(ctx, P, "首尾曲", WM, 124, t, 0.02);
  headlineAt(ctx, "这一年的起点与终点", WM, 206, 1200, t, 0.06, 56);
  const first = d.firstEvent;
  const last = d.lastEvent;
  if (!first || !last) return;

  const same = first.id === last.id && first.started_at === last.started_at;
  if (same) {
    eventCardStack(ctx, P, assets, first, "第一首 · 也是最后一首", WM + WW / 2, 256, 780, 552, t, 0.12);
    reveal(ctx, t, 0.4, () => {
      text(ctx, "这一年，你把这首歌听进了心里。", WM + WW / 2, 896, { size: 28, color: rgba(INK_2, 1), align: "center", maxWidth: WW });
    });
    return;
  }

  const leftCx = WM + 390;
  const rightCx = WR - 390;
  eventCardStack(ctx, P, assets, first, "第一首", leftCx, 256, 780, 552, t, 0.1);

  reveal(ctx, t, 0.22, () => {
    ctx.strokeStyle = rgba(P.accent, 0.5);
    ctx.lineWidth = 2;
    ctx.setLineDash([5, 7]);
    ctx.beginPath();
    ctx.moveTo(894, 532);
    ctx.lineTo(1012, 532);
    ctx.stroke();
    ctx.setLineDash([]);
    ctx.fillStyle = rgba(P.accent, 0.85);
    ctx.beginPath();
    ctx.moveTo(1018, 523);
    ctx.lineTo(1034, 532);
    ctx.lineTo(1018, 541);
    ctx.closePath();
    ctx.fill();
  }, 10);

  eventCardStack(ctx, P, assets, last, "最后一首", rightCx, 256, 780, 552, t, 0.26);

  reveal(ctx, t, 0.5, () => {
    text(ctx, `从《${first.title || "未知曲目"}》开始，到《${last.title || "未知曲目"}》结束，又是一年。`, WM + WW / 2, 886, {
      size: 28,
      color: rgba(INK_2, 1),
      align: "center",
      maxWidth: WW,
    });
    text(ctx, `${fmtMonthDay(first.started_at)} — ${fmtMonthDay(last.started_at)}`, WM + WW / 2, 932, {
      size: 23,
      color: rgba(INK_3, 1),
      align: "center",
      maxWidth: WW,
    });
  });
}

function drawEndingPageWide(s: Scene) {
  const { ctx, P, d, t } = s;
  glow(ctx, 960, 340, 560, P.accent, 0.18);

  reveal(ctx, t, 0.04, () => {
    setFont(ctx, 300, 700, true);
    ctx.textAlign = "center";
    ctx.textBaseline = "alphabetic";
    ctx.strokeStyle = "rgba(255,255,255,0.07)";
    ctx.lineWidth = 2;
    ctx.strokeText(String(d.year), 960, 340);
  }, 20, 0.5);

  reveal(ctx, t, 0.14, () => {
    text(ctx, "音乐继续，故事未完", 960, 520, { size: 64, weight: 600, display: true, color: rgba(INK, 1), align: "center", maxWidth: WW });
  });

  reveal(ctx, t, 0.22, () => {
    text(ctx, `${d.totalText} · ${fmtInt(d.totalPlays)} 次播放 · ${fmtInt(d.uniqueTracks)} 首歌`, 960, 592, {
      size: 28,
      color: rgba(INK_2, 1),
      align: "center",
      maxWidth: 1500,
    });
    if (d.topArtist) {
      text(ctx, `年度歌手 · ${d.topArtist.artist || "未知歌手"}`, 960, 646, { size: 27, color: rgba(P.accent, 1), align: "center", maxWidth: 1500 });
    }
  });

  reveal(ctx, t, 0.3, () => {
    drawBrandBadge(ctx, P, 960, 706, 76);
    text(ctx, "AxMusic", 960, 834, { size: 26, weight: 600, display: true, color: rgba(INK, 0.55), align: "center" });
    text(ctx, `生成于 ${fmtDateFull(new Date())}`, 960, 876, { size: 21, color: rgba(INK, 0.28), align: "center" });
  }, 20);
}

function drawBrandBadge(ctx: CanvasRenderingContext2D, P: Palette, cx: number, y: number, size: number) {
  const x = cx - size / 2;
  const g = ctx.createLinearGradient(x, y, x + size, y + size);
  g.addColorStop(0, rgba(mix(P.accent, [255, 255, 255], 0.25), 1));
  g.addColorStop(1, rgba(P.accent, 1));
  rr(ctx, x, y, size, size, Math.round(size * 0.28));
  ctx.fillStyle = g;
  ctx.fill();
  text(ctx, "A", cx, y + size / 2 + 2, {
    size: Math.round(size * 0.6),
    weight: 700,
    display: true,
    color: "#0a1310",
    align: "center",
    baseline: "middle",
  });
}

// ── 1:1（1440×1440）报告页 ─────────────────────────────────────────

const SQ_M = 80;
const SQ_R = 1360;
const SQ_W = SQ_R - SQ_M; // 1280

function drawCoverPageSquare(s: Scene) {
  const { ctx, P, d, assets, t } = s;
  glow(ctx, 720, 512, 560, P.accent, 0.3);

  reveal(ctx, t, 0.05, () => {
    text(ctx, "AXMUSIC 呈献", 720, 142, { size: 24, weight: 600, color: rgba(INK, 0.5), align: "center" });
  });

  reveal(ctx, t, 0.02, () => {
    vinylDisc(ctx, P, assets, d.topTrack?.path, d.topTrack?.title || "A", 720, 512, 284);
  }, 0, 0.42);

  reveal(ctx, t, 0.16, () => {
    accentYearGradient(ctx, P, d, 720, 1030, 184, "center");
  });
  reveal(ctx, t, 0.24, () => {
    text(ctx, "年度听歌报告", 720, 1120, { size: 56, weight: 600, display: true, color: rgba(INK, 1), align: "center" });
  });
  reveal(ctx, t, 0.3, () => {
    text(ctx, "这一年的旋律，都在这里。", 720, 1182, { size: 28, color: rgba(INK_2, 1), align: "center" });
  });
  reveal(ctx, t, 0.36, () => {
    statsPill(ctx, `共 ${d.totalText} · ${fmtInt(d.totalPlays)} 次播放`, 720, 1228, 64, 26);
  });
}

function drawOverviewPageSquare(s: Scene) {
  const { ctx, P, d, t } = s;
  kickerAt(ctx, P, "全年回顾", SQ_M, 140, t, 0.02);
  headlineAt(ctx, "这一年，音乐陪你走过", SQ_M, 236, SQ_W, t, 0.06, 58);

  reveal(ctx, t, 0.12, () => {
    const big = d.underHour ? String(d.minutesInt) : String(d.hoursInt);
    setFont(ctx, d.underHour ? 176 : 190, 700, true);
    ctx.fillStyle = rgba(INK, 1);
    ctx.textAlign = "left";
    ctx.textBaseline = "alphabetic";
    ctx.fillText(big, SQ_M, 456);
    const w = ctx.measureText(big).width;
    text(ctx, d.underHour ? "分钟" : "小时", SQ_M + w + 20, 444, { size: 40, weight: 500, display: true, color: rgba(INK_2, 1) });
    text(ctx, d.underHour ? `共 ${fmtInt(d.totalPlays)} 次按下播放` : d.minutesInt > 0 ? `又 ${d.minutesInt} 分钟` : "整点整分", SQ_M, 510, {
      size: 28,
      color: rgba(INK_3, 1),
    });
  }, 40);

  const tiles = [
    { value: fmtInt(d.totalPlays), label: "播放次数" },
    { value: fmtInt(d.uniqueTracks), label: "不同歌曲" },
    { value: fmtInt(d.uniqueArtists), label: "不同歌手" },
    { value: fmtInt(d.uniqueAlbums), label: "不同专辑" },
  ];
  const tw = (SQ_W - 60) / 4;
  const th = 156;
  tiles.forEach((tile, i) => {
    const x = SQ_M + i * (tw + 20);
    reveal(ctx, t, 0.18 + i * 0.03, () => {
      rr(ctx, x, 560, tw, th, 20);
      ctx.fillStyle = "rgba(255,255,255,0.045)";
      ctx.fill();
      ctx.strokeStyle = "rgba(255,255,255,0.08)";
      ctx.stroke();
      text(ctx, tile.value, x + 26, 560 + 74, { size: 42, weight: 600, display: true, color: rgba(INK, 1), maxWidth: tw - 52 });
      text(ctx, tile.label, x + 26, 560 + 120, { size: 22, color: rgba(INK_3, 1) });
    }, 22);
  });

  if (d.newTracks > 0) {
    reveal(ctx, t, 0.34, () => {
      text(ctx, `其中 ${fmtInt(d.newTracks)} 首，是今年第一次听。`, SQ_M, 778, { size: 26, color: rgba(P.accent, 1) });
    });
  }

  reveal(ctx, t, 0.38, () => curveBlock(ctx, P, d, SQ_M, 900, SQ_W, 300, 24, 20), 22);
}

function drawTopSongPageSquare(s: Scene) {
  const { ctx, P, d, assets, t } = s;
  const track = d.topTrack;
  if (!track) return;

  centerKicker(ctx, P, "年度单曲", 720, 128, t, 0.02);
  headlineAt(ctx, "单曲循环的，是这一首", 720, 254, SQ_W, t, 0.06, 54, "center");

  reveal(ctx, t, 0.12, () => {
    coverShadow(ctx, 450, 308, 540, 540, 30);
    drawCoverRect(ctx, imgFor(assets, track.path), 450, 308, 540, 540, 30, track.title, P);
  }, 30, 0.42);

  reveal(ctx, t, 0.2, () => {
    text(ctx, track.title || "未知曲目", 720, 946, { size: 56, weight: 600, display: true, color: rgba(INK, 1), align: "center", maxWidth: 1240 });
    text(ctx, track.artist || "未知歌手", 720, 1002, { size: 32, color: rgba(INK_2, 1), align: "center", maxWidth: 1100 });
    ctx.fillStyle = rgba(P.accent, 1);
    rr(ctx, 720 - 32, 1038, 64, 3, 2);
    ctx.fill();
  });

  const stats = [
    { v: `${fmtInt(track.plays)} 次`, l: "播放" },
    { v: formatListenDuration(track.total_ms), l: "累计时长" },
    {
      v: d.loopCount != null ? `${fmtInt(d.loopCount)} 遍` : `${Math.round(d.totalMs > 0 ? (track.total_ms / d.totalMs) * 100 : 0)}%`,
      l: d.loopCount != null ? "单曲循环" : "占全年",
    },
  ];
  stats.forEach((stat, i) => {
    const cx = [390, 720, 1050][i];
    reveal(ctx, t, 0.28 + i * 0.04, () => {
      text(ctx, stat.v, cx, 1142, { size: 44, weight: 600, display: true, color: rgba(INK, 1), align: "center", maxWidth: 310 });
      text(ctx, stat.l, cx, 1186, { size: 23, color: rgba(INK_3, 1), align: "center" });
    }, 18);
  });

  reveal(ctx, t, 0.42, () => {
    text(ctx, "有些歌，前奏一响，就是这一年。", 720, 1286, { size: 28, color: rgba(INK_2, 1), align: "center" });
  });
}

function drawTopSongsPageSquare(s: Scene) {
  const { ctx, P, d, data, assets, t } = s;
  kickerAt(ctx, P, "年度歌单", SQ_M, 140, t, 0.02);
  headlineAt(ctx, "听得最多的歌", SQ_M, 234, 800, t, 0.06, 58);
  reveal(ctx, t, 0.1, () => {
    text(ctx, `共 ${fmtInt(d.uniqueTracks)} 首歌陪你走过这一年。`, SQ_R, 230, { size: 24, color: rgba(INK_3, 1), align: "right" });
  });

  data.top_tracks.slice(0, 5).forEach((track, i) => {
    const rowY = 310 + i * 200;
    reveal(ctx, t, 0.1 + i * 0.05, () => {
      text(ctx, pad2(i + 1), SQ_M, rowY + 118, {
        size: 50,
        weight: 700,
        display: true,
        color: i === 0 ? rgba(P.accent, 1) : rgba(INK, 0.24),
      });
      drawCoverRect(ctx, imgFor(assets, track.path), SQ_M + 84, rowY + 22, 144, 144, 16, track.title, P);
      text(ctx, track.title || "未知曲目", SQ_M + 264, rowY + 86, { size: 40, weight: 600, color: rgba(INK, 1), maxWidth: SQ_W - 264 - 260 });
      text(ctx, track.artist || "未知歌手", SQ_M + 264, rowY + 134, { size: 27, color: rgba(INK_3, 1), maxWidth: SQ_W - 264 - 260 });
      text(ctx, `${fmtInt(track.plays)} 次`, SQ_R, rowY + 86, { size: 32, weight: 600, display: true, color: rgba(INK, 0.88), align: "right" });
      text(ctx, formatListenDuration(track.total_ms), SQ_R, rowY + 134, { size: 25, color: rgba(INK_3, 1), align: "right" });
      if (i < 4) {
        ctx.strokeStyle = "rgba(255,255,255,0.07)";
        ctx.lineWidth = 1;
        ctx.beginPath();
        ctx.moveTo(SQ_M, rowY + 194);
        ctx.lineTo(SQ_R, rowY + 194);
        ctx.stroke();
      }
    }, 24);
  });
}

function drawTopArtistPageSquare(s: Scene) {
  const { ctx, P, d, data, assets, t } = s;
  const artist = d.topArtist;
  if (!artist) return;
  const name = artist.artist || "未知歌手";
  kickerAt(ctx, P, "年度歌手", SQ_M, 140, t, 0.02);
  headlineAt(ctx, "TA 的声音，陪了你最久", SQ_M, 232, SQ_W, t, 0.06, 58);

  reveal(ctx, t, 0.12, () => {
    glow(ctx, 720, 456, 320, P.accent, 0.24);
    ctx.beginPath();
    ctx.arc(720, 456, 155, 0, Math.PI * 2);
    ctx.strokeStyle = rgba(P.accent, 0.55);
    ctx.lineWidth = 3;
    ctx.stroke();
    coverShadow(ctx, 720 - 142, 456 - 142, 284, 284, 142);
    drawCoverCircle(ctx, imgFor(assets, artist.path), 720, 456, 142, name, P);
  }, 26, 0.42);

  reveal(ctx, t, 0.2, () => {
    text(ctx, name, 720, 712, { size: 64, weight: 700, display: true, color: rgba(INK, 1), align: "center", maxWidth: SQ_W });
    text(ctx, `${fmtInt(artist.plays)} 次播放 · ${formatListenDuration(artist.total_ms)}`, 720, 768, {
      size: 27,
      color: rgba(INK_2, 1),
      align: "center",
      maxWidth: SQ_W,
    });
  });

  reveal(ctx, t, 0.27, () => sharePill(ctx, P, d, 720, 798, 24, 52));

  const others = data.top_artists.slice(1, 5);
  if (others.length > 0) {
    reveal(ctx, t, 0.32, () => text(ctx, "常听歌手", SQ_M, 924, { size: 24, color: rgba(INK_3, 1) }));
    others.forEach((it, i) => {
      const rowY = 944 + i * 70;
      reveal(ctx, t, 0.34 + i * 0.04, () => {
        text(ctx, pad2(i + 2), SQ_M, rowY + 44, { size: 25, weight: 600, display: true, color: rgba(INK, 0.3) });
        text(ctx, it.artist || "未知歌手", SQ_M + 88, rowY + 46, { size: 31, weight: 500, color: rgba(INK, 0.92), maxWidth: SQ_W - 88 - 240 });
        text(ctx, formatListenDuration(it.total_ms), SQ_R, rowY + 44, { size: 24, color: rgba(INK_3, 1), align: "right" });
        if (i < others.length - 1) {
          ctx.strokeStyle = "rgba(255,255,255,0.06)";
          ctx.lineWidth = 1;
          ctx.beginPath();
          ctx.moveTo(SQ_M + 88, rowY + 64);
          ctx.lineTo(SQ_R, rowY + 64);
          ctx.stroke();
        }
      }, 18);
    });
    reveal(ctx, t, 0.56, () => {
      text(ctx, "同一个声音，陪你走过四季。", 720, 1284, { size: 27, color: rgba(INK_2, 1), align: "center" });
    });
  } else {
    reveal(ctx, t, 0.36, () => {
      text(ctx, "今年，TA 是你最常按下播放的名字。", 720, 1050, { size: 28, color: rgba(INK_2, 1), align: "center", maxWidth: SQ_W });
      text(ctx, "同一个声音，陪你走过四季。", 720, 1190, { size: 27, color: rgba(INK_3, 1), align: "center", maxWidth: SQ_W });
    });
  }
}

function drawAlbumPageSquare(s: Scene) {
  const { ctx, P, d, data, assets, t } = s;
  const album = d.topAlbum;
  if (!album) return;

  kickerAt(ctx, P, "年度专辑", SQ_M, 140, t, 0.02);
  headlineAt(ctx, "整张专辑，反复回响", SQ_M, 232, SQ_W, t, 0.06, 58);

  reveal(ctx, t, 0.12, () => {
    coverShadow(ctx, 490, 276, 460, 460, 26);
    drawCoverRect(ctx, imgFor(assets, album.path), 490, 276, 460, 460, 26, album.album, P);
  }, 30, 0.42);

  reveal(ctx, t, 0.2, () => {
    text(ctx, album.album, 720, 820, { size: 52, weight: 600, display: true, color: rgba(INK, 1), align: "center", maxWidth: SQ_W });
    text(ctx, album.artist || "未知歌手", 720, 876, { size: 30, color: rgba(INK_2, 1), align: "center", maxWidth: 1100 });
    text(ctx, `播放 ${fmtInt(album.plays)} 次 · ${formatListenDuration(album.total_ms)}`, 720, 932, {
      size: 26,
      color: rgba(INK_3, 1),
      align: "center",
      maxWidth: SQ_W,
    });
  });

  const others = data.top_albums.slice(1, 3);
  if (others.length > 0) {
    reveal(ctx, t, 0.3, () => text(ctx, "另外常听的专辑", SQ_M, 1034, { size: 24, color: rgba(INK_3, 1) }));
    others.forEach((it, i) => {
      const rowY = 1058 + i * 118;
      reveal(ctx, t, 0.32 + i * 0.05, () => {
        drawCoverRect(ctx, imgFor(assets, it.path), SQ_M, rowY, 92, 92, 12, it.album, P);
        text(ctx, it.album, SQ_M + 120, rowY + 38, { size: 29, weight: 500, color: rgba(INK, 0.92), maxWidth: SQ_W - 120 - 180 });
        text(ctx, it.artist || "未知歌手", SQ_M + 120, rowY + 78, { size: 23, color: rgba(INK_3, 1), maxWidth: SQ_W - 120 - 180 });
        text(ctx, `${fmtInt(it.plays)} 次`, SQ_R, rowY + 52, { size: 26, weight: 600, color: rgba(INK_2, 1), align: "right" });
      }, 18);
    });
  } else {
    reveal(ctx, t, 0.32, () => {
      text(ctx, "一张专辑，从头听到尾。", 720, 1110, { size: 27, color: rgba(INK_2, 1), align: "center", maxWidth: SQ_W });
    });
  }
}

function drawClockPageSquare(s: Scene) {
  const { ctx, P, d, data, t } = s;
  kickerAt(ctx, P, "音乐生物钟", SQ_M, 140, t, 0.02);
  headlineAt(ctx, "你最常在几点按下播放？", SQ_M, 232, SQ_W, t, 0.06, 56);

  reveal(ctx, t, 0.12, () => {
    const peakText = d.peakHour >= 0 ? `${pad2(d.peakHour)}:00` : "--:--";
    setFont(ctx, 132, 700, true);
    ctx.textAlign = "center";
    ctx.textBaseline = "alphabetic";
    ctx.fillStyle = rgba(P.accent, 1);
    ctx.shadowColor = rgba(P.accent, 0.4);
    ctx.shadowBlur = 50;
    ctx.fillText(peakText, 720, 466);
    ctx.shadowBlur = 0;
    text(ctx, "今年最活跃的时段", 720, 524, { size: 25, color: rgba(INK_3, 1), align: "center" });
  });

  hourBarsAt(ctx, P, d, data.hour_hist, SQ_M, 952, SQ_W, 320, 10, 3, 20, t, 0.16);

  reveal(ctx, t, 0.34, () => {
    text(ctx, `深夜 0–5 点，你听了 ${fmtInt(d.lateNightPlays)} 首`, 720, 1068, { size: 29, color: rgba(INK_2, 1), align: "center" });
    text(ctx, `占全年播放的 ${Math.round(d.lateNightShare * 100)}%`, 720, 1116, { size: 24, color: rgba(INK_3, 1), align: "center" });
    text(ctx, peakCopy(d.peakHour), 720, 1264, { size: 30, color: rgba(INK_2, 1), align: "center", maxWidth: SQ_W });
  }, 20);
}

function drawCalendarPageSquare(s: Scene) {
  const { ctx, P, d, t } = s;
  kickerAt(ctx, P, "音乐日历", SQ_M, 140, t, 0.02);
  headlineAt(ctx, "有音乐的日子，都发着光", SQ_M, 232, SQ_W, t, 0.06, 58);

  const stats = [
    { v: `${fmtInt(d.daysListened)} 天`, l: "有音乐的日子" },
    { v: `${fmtInt(d.longestStreak)} 天`, l: "最长连续" },
    {
      v: d.bestDay ? `${Number(d.bestDay.date.slice(5, 7))} 月 ${Number(d.bestDay.date.slice(8, 10))} 日` : "—",
      l: "最投入的一天",
    },
  ];
  stats.forEach((stat, i) => {
    const cx = [300, 720, 1140][i];
    reveal(ctx, t, 0.1 + i * 0.03, () => {
      text(ctx, stat.v, cx, 330, { size: 44, weight: 600, display: true, color: i === 0 ? rgba(P.accent, 1) : rgba(INK, 1), align: "center", maxWidth: 320 });
      text(ctx, stat.l, cx, 370, { size: 22, color: rgba(INK_3, 1), align: "center" });
    }, 18);
  });

  // gridX=259 时，含左侧月份标签整体居中（左右各余约 120px）
  reveal(ctx, t, 0.2, () => calendarMonthMatrix(ctx, P, d, 259, 432, 26, 32), 24, 0.42);
  reveal(ctx, t, 0.36, () => heatLegendAt(ctx, P, 650, 856, 16, 18));

  const monthPlays = new Array<number>(12).fill(0);
  for (const rec of d.dailyByDate.values()) {
    const m = Number(rec.date.slice(5, 7)) - 1;
    if (m >= 0 && m < 12) monthPlays[m] += rec.plays;
  }
  const maxMonthPlays = Math.max(1, ...monthPlays);
  const peakMonth = monthPlays.indexOf(maxMonthPlays);

  reveal(ctx, t, 0.44, () => {
    text(ctx, "每月听歌", SQ_M, 902, { size: 24, color: rgba(INK_3, 1) });
    text(ctx, `最活跃：${peakMonth + 1} 月 · ${fmtInt(maxMonthPlays)} 次`, SQ_R, 902, { size: 22, color: rgba(P.accent, 1), align: "right" });

    const baseY = 1140;
    const maxH = 180;
    const gap = 20;
    const barW = (SQ_W - gap * 11) / 12;
    for (let m = 0; m < 12; m++) {
      const bx = SQ_M + m * (barW + gap);
      const hgt = Math.max(monthPlays[m] > 0 ? 6 : 3, (monthPlays[m] / maxMonthPlays) * maxH);
      ctx.fillStyle =
        monthPlays[m] === 0 ? "rgba(255,255,255,0.06)" : m === peakMonth ? rgba(P.accent, 1) : rgba(P.accent, 0.3);
      rr(ctx, bx, baseY - hgt, barW, hgt, Math.min(8, barW / 2));
      ctx.fill();
      text(ctx, `${m + 1} 月`, bx + barW / 2, baseY + 32, {
        size: 18,
        color: m === peakMonth ? rgba(P.accent, 1) : rgba(INK_3, 1),
        align: "center",
      });
    }
  }, 22, 0.42);

  reveal(ctx, t, 0.52, () => {
    const bestText = d.bestDay ? `最投入的一天，听了 ${formatListenDuration(d.bestDay.total_ms)}。` : "每一天的旋律，都值得被记住。";
    text(ctx, bestText, 720, 1232, { size: 26, color: rgba(INK_2, 1), align: "center", maxWidth: SQ_W });
    text(ctx, "音乐把平常的日子，串成了一条线。", 720, 1280, { size: 23, color: rgba(INK_3, 1), align: "center", maxWidth: SQ_W });
  });
}

function drawDecadePageSquare(s: Scene) {
  const { ctx, P, d, t } = s;
  kickerAt(ctx, P, "年代偏好", SQ_M, 140, t, 0.02);
  headlineAt(ctx, "你的耳朵，最常回到哪个年代？", SQ_M, 232, SQ_W, t, 0.06, 56);
  if (d.favoriteDecade == null) return;

  reveal(ctx, t, 0.12, () => {
    setFont(ctx, 104, 700, true);
    ctx.textAlign = "center";
    ctx.textBaseline = "alphabetic";
    ctx.fillStyle = rgba(P.accent, 1);
    ctx.shadowColor = rgba(P.accent, 0.4);
    ctx.shadowBlur = 46;
    ctx.fillText(`${d.favoriteDecade} 年代`, 720, 446);
    ctx.shadowBlur = 0;
    text(ctx, "按曲目发行年份统计", 720, 506, { size: 25, color: rgba(INK_3, 1), align: "center" });
  });

  const rowH = Math.min(96, 540 / Math.max(1, d.decades.length));
  decadeBarsAt(ctx, P, d, SQ_M, 580, SQ_W, rowH, 26, 24, t, 0.2);

  reveal(ctx, t, 0.5, () => {
    text(ctx, decadeCopy(d.favoriteDecade), 720, 1256, { size: 28, color: rgba(INK_2, 1), align: "center", maxWidth: SQ_W });
  });
}

function drawFirstLastPageSquare(s: Scene) {
  const { ctx, P, d, assets, t } = s;
  kickerAt(ctx, P, "首尾曲", SQ_M, 140, t, 0.02);
  headlineAt(ctx, "这一年的起点与终点", SQ_M, 232, SQ_W, t, 0.06, 58);
  const first = d.firstEvent;
  const last = d.lastEvent;
  if (!first || !last) return;

  const same = first.id === last.id && first.started_at === last.started_at;
  if (same) {
    eventCardRow(ctx, P, assets, first, "第一首 · 也是最后一首", SQ_M, 540, SQ_W, 368, t, 0.12);
    reveal(ctx, t, 0.4, () => {
      text(ctx, "这一年，你把这首歌听进了心里。", 720, 1050, { size: 28, color: rgba(INK_2, 1), align: "center", maxWidth: SQ_W });
    });
    return;
  }

  eventCardRow(ctx, P, assets, first, "第一首", SQ_M, 288, SQ_W, 368, t, 0.1);
  reveal(ctx, t, 0.22, () => {
    ctx.strokeStyle = rgba(P.accent, 0.45);
    ctx.lineWidth = 1.5;
    ctx.setLineDash([4, 8]);
    ctx.beginPath();
    ctx.moveTo(720, 676);
    ctx.lineTo(720, 728);
    ctx.stroke();
    ctx.setLineDash([]);
    ctx.fillStyle = rgba(P.accent, 0.9);
    ctx.beginPath();
    ctx.arc(720, 702, 5, 0, Math.PI * 2);
    ctx.fill();
  }, 10);
  eventCardRow(ctx, P, assets, last, "最后一首", SQ_M, 748, SQ_W, 368, t, 0.26);

  reveal(ctx, t, 0.5, () => {
    text(ctx, `从《${first.title || "未知曲目"}》开始，到《${last.title || "未知曲目"}》结束，又是一年。`, 720, 1222, {
      size: 27,
      color: rgba(INK_2, 1),
      align: "center",
      maxWidth: SQ_W,
    });
    text(ctx, `${fmtMonthDay(first.started_at)} — ${fmtMonthDay(last.started_at)}`, 720, 1272, {
      size: 24,
      color: rgba(INK_3, 1),
      align: "center",
      maxWidth: SQ_W,
    });
  });
}

function drawEndingPageSquare(s: Scene) {
  const { ctx, P, d, t } = s;
  glow(ctx, 720, 420, 480, P.accent, 0.18);

  reveal(ctx, t, 0.04, () => {
    setFont(ctx, 300, 700, true);
    ctx.textAlign = "center";
    ctx.textBaseline = "alphabetic";
    ctx.strokeStyle = "rgba(255,255,255,0.07)";
    ctx.lineWidth = 2;
    ctx.strokeText(String(d.year), 720, 540);
  }, 20, 0.5);

  reveal(ctx, t, 0.14, () => {
    text(ctx, "音乐继续，故事未完", 720, 790, { size: 64, weight: 600, display: true, color: rgba(INK, 1), align: "center", maxWidth: SQ_W });
  });

  reveal(ctx, t, 0.22, () => {
    text(ctx, `${d.totalText} · ${fmtInt(d.totalPlays)} 次播放 · ${fmtInt(d.uniqueTracks)} 首歌`, 720, 866, {
      size: 28,
      color: rgba(INK_2, 1),
      align: "center",
      maxWidth: SQ_W,
    });
    if (d.topArtist) {
      text(ctx, `年度歌手 · ${d.topArtist.artist || "未知歌手"}`, 720, 918, { size: 27, color: rgba(P.accent, 1), align: "center", maxWidth: SQ_W });
    }
  });

  reveal(ctx, t, 0.3, () => {
    drawBrandBadge(ctx, P, 720, 990, 88);
    text(ctx, "AxMusic", 720, 1148, { size: 26, weight: 600, display: true, color: rgba(INK, 0.55), align: "center" });
    text(ctx, `生成于 ${fmtDateFull(new Date())}`, 720, 1194, { size: 21, color: rgba(INK, 0.28), align: "center" });
  }, 20);
}

const WIDE_PAGE_MAP: Record<AnnualPageKind, PageFn> = {
  cover: drawCoverPageWide,
  overview: drawOverviewPageWide,
  "top-song": drawTopSongPageWide,
  "top-songs": drawTopSongsPageWide,
  "top-artist": drawTopArtistPageWide,
  album: drawAlbumPageWide,
  clock: drawClockPageWide,
  calendar: drawCalendarPageWide,
  decade: drawDecadePageWide,
  "first-last": drawFirstLastPageWide,
  ending: drawEndingPageWide,
};

const SQUARE_PAGE_MAP: Record<AnnualPageKind, PageFn> = {
  cover: drawCoverPageSquare,
  overview: drawOverviewPageSquare,
  "top-song": drawTopSongPageSquare,
  "top-songs": drawTopSongsPageSquare,
  "top-artist": drawTopArtistPageSquare,
  album: drawAlbumPageSquare,
  clock: drawClockPageSquare,
  calendar: drawCalendarPageSquare,
  decade: drawDecadePageSquare,
  "first-last": drawFirstLastPageSquare,
  ending: drawEndingPageSquare,
};

// ── 入口 ────────────────────────────────────────────────────────────

export function renderAnnualPage(
  ctx: CanvasRenderingContext2D,
  page: AnnualPageKind,
  data: AnnualReport,
  d: AnnualDerived,
  assets: AnnualAssets,
  accentHex: string,
  index: number,
  count: number,
  t: number,
  ratio: PosterRatio = "9:16",
) {
  const accent = hexToRgb(accentHex) ?? [52, 211, 153];
  const P: Palette = { accent };
  const size = getPosterSize(ratio);
  ctx.save();
  ctx.clearRect(0, 0, size.w, size.h);
  drawBackdrop(ctx, P, page === "cover" || page === "ending", size.w, size.h);

  const s: Scene = { ctx, P, d, data, assets, t: Math.min(1, Math.max(0, t)) };

  if (ratio === "16:9") {
    WIDE_PAGE_MAP[page](s);
    if (page !== "cover") chromeAt(ctx, P, d.year, WM, WR, 78);
    footerAt(ctx, d.year, index, count, WM, WR, 1004, 1042);
    ctx.restore();
    return;
  }

  if (ratio === "1:1") {
    SQUARE_PAGE_MAP[page](s);
    if (page !== "cover") chromeAt(ctx, P, d.year, SQ_M, SQ_R, 78);
    footerAt(ctx, d.year, index, count, SQ_M, SQ_R, 1344, 1384);
    ctx.restore();
    return;
  }

  switch (page) {
    case "cover":
      drawCoverPage(s);
      break;
    case "overview":
      drawOverviewPage(s);
      break;
    case "top-song":
      drawTopSongPage(s);
      break;
    case "top-songs":
      drawTopSongsPage(s);
      break;
    case "top-artist":
      drawTopArtistPage(s);
      break;
    case "album":
      drawAlbumPage(s);
      break;
    case "clock":
      drawClockPage(s);
      break;
    case "calendar":
      drawCalendarPage(s);
      break;
    case "decade":
      drawDecadePage(s);
      break;
    case "first-last":
      drawFirstLastPage(s);
      break;
    case "ending":
      drawEndingPage(s);
      break;
  }

  if (page !== "cover") drawTopChrome(ctx, P, d.year);
  drawFooter(ctx, d.year, index, count);
  ctx.restore();
}

/** 读取当前皮肤的强调色（导出与预览共用）。 */
export function readAccentHex(): string {
  const raw = getComputedStyle(document.documentElement).getPropertyValue("--accent").trim();
  return hexToRgb(raw) ? raw : "#34d399";
}
