import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { open, save } from "@tauri-apps/plugin-dialog";
import {
  ChevronLeft,
  ChevronRight,
  Download,
  FolderOpen,
  Images,
  Loader2,
  RectangleHorizontal,
  RectangleVertical,
  RotateCcw,
  ScrollText,
  Square,
  X,
} from "lucide-react";

import { api } from "../../lib/api";
import { alertText } from "../../lib/dialog";
import { friendlyErr } from "../../lib/errors";
import type { AnnualReport, ListenYear } from "../../lib/types";
import {
  ANNUAL_PAGE_LABELS,
  POSTER_H,
  POSTER_W,
  annualPageKinds,
  deriveAnnual,
  getSummarySize,
  readAccentHex,
  renderAnnualPage,
  renderAnnualSummary,
  type AnnualAssets,
  type AnnualPageKind,
  type SummaryRatio,
} from "./annualReportRender";
import "./AnnualReport.css";

const SUMMARY_RATIO_OPTIONS: {
  ratio: SummaryRatio;
  label: string;
  hint: string;
  Icon: typeof Square;
}[] = [
  {
    ratio: "9:16",
    label: "9:16",
    hint: "竖版 9:16（1080×1920）",
    Icon: RectangleVertical,
  },
  {
    ratio: "1:1",
    label: "1:1",
    hint: "方形 1:1（1440×1440）",
    Icon: Square,
  },
  {
    ratio: "16:9",
    label: "16:9",
    hint: "横版 16:9（1920×1080）",
    Icon: RectangleHorizontal,
  },
];

interface CoverTarget {
  path: string;
  album: string;
  artist: string;
  title: string;
  /** 年度歌手头像槽：内置封面缺失时按歌手名补图 */
  artistSlot: string;
}

function collectCoverTargets(report: AnnualReport): CoverTarget[] {
  const byPath = new Map<string, CoverTarget>();
  const add = (
    path: string | null | undefined,
    meta?: { album?: string; artist?: string; title?: string },
    artistSlot?: string,
  ) => {
    if (!path) return;
    let t = byPath.get(path);
    if (!t) {
      t = { path, album: "", artist: "", title: "", artistSlot: "" };
      byPath.set(path, t);
    }
    if (!t.album && meta?.album) t.album = meta.album.trim();
    if (!t.artist && meta?.artist) t.artist = meta.artist.trim();
    if (!t.title && meta?.title) t.title = meta.title.trim();
    if (!t.artistSlot && artistSlot) t.artistSlot = artistSlot.trim();
  };
  report.top_tracks.forEach((t) => add(t.path, t));
  report.top_albums.forEach((a) => add(a.path, a));
  add(report.first_event?.path, report.first_event ?? undefined);
  add(report.last_event?.path, report.last_event ?? undefined);
  const topArtist = report.top_artists[0];
  if (topArtist) add(topArtist.path, undefined, topArtist.artist);
  return [...byPath.values()];
}

function loadImage(url: string): Promise<HTMLImageElement> {
  return new Promise((resolve, reject) => {
    const img = new Image();
    img.onload = () => resolve(img);
    img.onerror = () => reject(new Error("封面解码失败"));
    img.src = url;
  });
}

/** 网络盘/失效路径可能长时间不返回；超时按无封面处理，不阻塞整份报告。 */
function withTimeout<T>(promise: Promise<T>, ms: number, fallback: T): Promise<T> {
  return Promise.race([
    promise,
    new Promise<T>((resolve) => window.setTimeout(() => resolve(fallback), ms)),
  ]);
}

/** 年度听歌报告全屏弹层：画布预览 + 逐页/全部导出 PNG。 */
export function AnnualReportOverlay({
  years,
  initialYear,
  onClose,
}: {
  years: ListenYear[];
  initialYear: number;
  onClose: () => void;
}) {
  const [year, setYear] = useState(initialYear);
  const [report, setReport] = useState<AnnualReport | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [covers, setCovers] = useState<AnnualAssets>({ covers: new Map() });
  const [coversLoading, setCoversLoading] = useState(false);
  const [pageIdx, setPageIdx] = useState(0);
  const [savingAll, setSavingAll] = useState(false);
  const [savingOne, setSavingOne] = useState(false);
  const [saveProgress, setSaveProgress] = useState<string | null>(null);
  const [savedInfo, setSavedInfo] = useState<{ dir: string | null; count: number } | null>(null);
  const [summaryOpen, setSummaryOpen] = useState(false);
  const [savingSummary, setSavingSummary] = useState(false);
  const [summarySaved, setSummarySaved] = useState(false);
  const [summaryRatio, setSummaryRatioState] = useState<SummaryRatio>("9:16");
  const canvasRef = useRef<HTMLCanvasElement>(null);
  // 入场动画只在打开总结图后首次绘制时播一次；切换比例等后续重绘直接出完整画面，避免闪动
  const summaryOpenedPaintedRef = useRef(false);
  const accentHex = useMemo(() => readAccentHex(), []);

  const summarySize = useMemo(() => getSummarySize(summaryRatio), [summaryRatio]);

  const setSummaryRatio = useCallback((ratio: SummaryRatio) => {
    setSummaryRatioState(ratio);
    setSummarySaved(false);
  }, []);

  const derived = useMemo(() => (report ? deriveAnnual(report, year) : null), [report, year]);
  const pages = useMemo<AnnualPageKind[]>(
    () => (report && derived ? annualPageKinds(report, derived) : []),
    [report, derived],
  );

  useEffect(() => {
    let alive = true;
    setLoading(true);
    setError(null);
    setReport(null);
    setCovers({ covers: new Map() });
    setCoversLoading(false);
    setPageIdx(0);
    setSavedInfo(null);
    setSummaryOpen(false);
    setSummarySaved(false);
    summaryOpenedPaintedRef.current = false;
    const since = new Date(year, 0, 1).getTime();
    const until = new Date(year + 1, 0, 1).getTime();
    api
      .listenAnnual(since, until)
      .then((r) => {
        if (!alive) return;
        // 与封面加载无缝衔接，避免占位图闪一帧
        setCoversLoading(true);
        setReport(r);
      })
      .catch((e) => {
        if (alive) setError(friendlyErr(e));
      })
      .finally(() => {
        if (alive) setLoading(false);
      });
    return () => {
      alive = false;
    };
  }, [year]);

  // 封面一次预加载完再放动画，避免动画过程中反复重绘；
  // 内嵌封面缺失时按专辑/歌手临时刮削补图（仅本次展示，后端只写临时缓存）
  useEffect(() => {
    if (!report) return;
    const targets = collectCoverTargets(report);
    if (targets.length === 0) {
      setCoversLoading(false);
      return;
    }
    let alive = true;
    const map = new Map<string, HTMLImageElement>();
    setCoversLoading(true);
    const queue = [...targets];
    const scrapes = new Map<string, Promise<string | null>>();
    const decodes = new Map<string, Promise<HTMLImageElement | null>>();
    // 补图要联网：整批最多等 15s，超时先出报告，后端结果留给下次打开
    const deadline = performance.now() + 15000;
    const budget = (cap: number) => Math.max(0, Math.min(cap, deadline - performance.now()));

    const scrape = (kind: "cover" | "artist", target: CoverTarget) => {
      const query =
        kind === "artist"
          ? { artist: target.artistSlot }
          : { album: target.album, artist: target.artist, title: target.title };
      const key =
        kind === "artist"
          ? `artist|${target.artistSlot.toLowerCase()}`
          : target.album
            ? `cover|${target.album.toLowerCase()}|${target.artist.toLowerCase()}`
            : `cover||${target.artist.toLowerCase()}|${target.title.toLowerCase()}`;
      let p = scrapes.get(key);
      if (!p) {
        p = withTimeout(
          api.annualImageLookup(kind, query).catch(() => null),
          budget(8000),
          null,
        );
        scrapes.set(key, p);
      }
      return p;
    };

    const decode = (url: string) => {
      let p = decodes.get(url);
      if (!p) {
        p = withTimeout(loadImage(url).catch(() => null), 5000, null);
        decodes.set(url, p);
      }
      return p;
    };

    const workers = Array.from({ length: Math.min(4, queue.length) }, async () => {
      while (alive) {
        const target = queue.shift();
        if (!target || performance.now() >= deadline) break;
        let url: string | null = null;
        try {
          url = await withTimeout(
            api.trackCoverImage(target.path, 640).catch(() => null),
            budget(5000),
            null,
          );
          if (!url && (target.album || target.title)) {
            url = await scrape("cover", target);
          }
          if (!url && target.artistSlot) {
            url = await scrape("artist", target);
          }
        } catch {
          // 单张补图失败保留首字母占位
        }
        if (!url || !alive) continue;
        const img = await decode(url);
        if (img && alive) map.set(target.path, img);
      }
    });
    void Promise.all(workers).then(() => {
      if (!alive) return;
      setCovers({ covers: map });
      setCoversLoading(false);
    });
    return () => {
      alive = false;
    };
  }, [report]);

  const busy = loading || coversLoading;

  const requestClose = useCallback(() => {
    if (!savingAll) onClose();
  }, [savingAll, onClose]);

  useEffect(() => {
    if (!report || !derived || pages.length === 0 || busy) return;
    const canvas = canvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;
    const kind = summaryOpen ? null : pages[Math.min(pageIdx, pages.length - 1)];
    const reduce = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    const instant = summaryOpen && summaryOpenedPaintedRef.current;
    summaryOpenedPaintedRef.current = summaryOpen;
    const start = performance.now();
    let raf = 0;
    const tick = (now: number) => {
      const t = reduce || instant ? 1 : Math.min(1, (now - start) / 900);
      if (summaryOpen) {
        renderAnnualSummary(ctx, report, derived, covers, accentHex, t, summaryRatio);
      } else if (kind) {
        renderAnnualPage(
          ctx,
          kind,
          report,
          derived,
          covers,
          accentHex,
          pageIdx,
          pages.length,
          t,
        );
      }
      if (t < 1) raf = requestAnimationFrame(tick);
    };
    raf = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(raf);
  }, [report, derived, pages, pageIdx, covers, busy, accentHex, summaryOpen, summaryRatio]);

  const next = useCallback(() => {
    setPageIdx((i) => Math.min(Math.max(0, pages.length - 1), i + 1));
  }, [pages.length]);
  const prev = useCallback(() => {
    setPageIdx((i) => Math.max(0, i - 1));
  }, []);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const tag = (e.target as HTMLElement | null)?.tagName;
      const onControl = tag === "BUTTON" || tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT";
      if (e.key === "Escape") {
        e.preventDefault();
        if (summaryOpen) setSummaryOpen(false);
        else requestClose();
      } else if (summaryOpen) {
        // 总结图是单页，不响应翻页键
      } else if (e.key === " " && onControl) {
        // 空格交给聚焦按钮自身，避免翻页与按钮点击各走一次
      } else if (e.key === "ArrowRight" || e.key === " " || e.key === "PageDown") {
        e.preventDefault();
        next();
      } else if (e.key === "ArrowLeft" || e.key === "PageUp") {
        e.preventDefault();
        prev();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [next, prev, requestClose, summaryOpen]);

  const fileName = useCallback(
    (index: number) =>
      `AxMusic-${year}-年度听歌报告-${String(index + 1).padStart(2, "0")}.png`,
    [year],
  );
  const summaryFileName = useCallback(
    () =>
      summaryRatio === "9:16"
        ? `AxMusic-${year}-年度听歌报告-总结.png`
        : `AxMusic-${year}-年度听歌报告-总结-${summaryRatio === "1:1" ? "方形1x1" : "16x9"}.png`,
    [year, summaryRatio],
  );

  const renderPageDataUrl = useCallback(
    (index: number): string => {
      if (!report || !derived || pages.length === 0) throw new Error("报告还没准备好");
      const canvas = document.createElement("canvas");
      canvas.width = POSTER_W;
      canvas.height = POSTER_H;
      const ctx = canvas.getContext("2d");
      if (!ctx) throw new Error("无法创建画布");
      renderAnnualPage(
        ctx,
        pages[index],
        report,
        derived,
        covers,
        accentHex,
        index,
        pages.length,
        1,
      );
      return canvas.toDataURL("image/png");
    },
    [report, derived, pages, covers, accentHex],
  );

  const renderSummaryDataUrl = useCallback((): string => {
    if (!report || !derived) throw new Error("报告还没准备好");
    const size = getSummarySize(summaryRatio);
    const canvas = document.createElement("canvas");
    canvas.width = size.w;
    canvas.height = size.h;
    const ctx = canvas.getContext("2d");
    if (!ctx) throw new Error("无法创建画布");
    renderAnnualSummary(ctx, report, derived, covers, accentHex, 1, summaryRatio);
    return canvas.toDataURL("image/png");
  }, [report, derived, covers, accentHex, summaryRatio]);

  async function saveOnePage() {
    if (savingAll || savingOne || busy || pages.length === 0) return;
    setSavingOne(true);
    try {
      const target = await save({
        defaultPath: fileName(pageIdx),
        filters: [{ name: "PNG 图片", extensions: ["png"] }],
      });
      if (!target) return;
      const dataUrl = renderPageDataUrl(pageIdx);
      await api.savePngFile(target, dataUrl.slice(dataUrl.indexOf(",") + 1));
      setSavedInfo({ dir: null, count: 1 });
    } catch (e) {
      await alertText(`保存失败：${friendlyErr(e)}`);
    } finally {
      setSavingOne(false);
    }
  }

  async function saveSummaryImage() {
    if (savingSummary || busy) return;
    setSavingSummary(true);
    try {
      const target = await save({
        defaultPath: summaryFileName(),
        filters: [{ name: "PNG 图片", extensions: ["png"] }],
      });
      if (!target) return;
      const dataUrl = renderSummaryDataUrl();
      await api.savePngFile(target, dataUrl.slice(dataUrl.indexOf(",") + 1));
      setSummarySaved(true);
    } catch (e) {
      await alertText(`保存失败：${friendlyErr(e)}`);
    } finally {
      setSavingSummary(false);
    }
  }

  async function saveAllPages() {
    if (savingAll || busy || pages.length === 0) return;
    const picked = await open({ directory: true, multiple: false, title: "选择保存文件夹" });
    if (!picked || typeof picked !== "string") return;
    setSavingAll(true);
    setSavedInfo(null);
    const total = pages.length + 1;
    try {
      for (let i = 0; i < pages.length; i++) {
        setSaveProgress(`正在生成 ${i + 1} / ${total}`);
        const dataUrl = renderPageDataUrl(i);
        await api.savePngFile(`${picked}/${fileName(i)}`, dataUrl.slice(dataUrl.indexOf(",") + 1));
      }
      setSaveProgress(`正在生成 ${total} / ${total}（总结图）`);
      const summaryDataUrl = renderSummaryDataUrl();
      await api.savePngFile(
        `${picked}/${summaryFileName()}`,
        summaryDataUrl.slice(summaryDataUrl.indexOf(",") + 1),
      );
      setSavedInfo({ dir: picked, count: total });
    } catch (e) {
      await alertText(`保存失败：${friendlyErr(e)}`);
    } finally {
      setSavingAll(false);
      setSaveProgress(null);
    }
  }

  function openSummary() {
    setSummarySaved(false);
    summaryOpenedPaintedRef.current = false;
    setSummaryOpen(true);
  }

  function restartReport() {
    setSummaryOpen(false);
    setSavedInfo(null);
    setPageIdx(0);
  }

  function handleStageClick(e: React.MouseEvent<HTMLDivElement>) {
    if (busy || summaryOpen) return;
    const rect = e.currentTarget.getBoundingClientRect();
    const ratio = (e.clientX - rect.left) / Math.max(1, rect.width);
    if (ratio < 0.34) prev();
    else next();
  }

  const currentKind = pages[Math.min(pageIdx, pages.length - 1)];
  const atEnd =
    !summaryOpen && pageIdx === pages.length - 1 && pages.length > 0 && !busy && !savingAll;

  return (
    <div
      className="annual-overlay"
      role="dialog"
      aria-modal="true"
      aria-label={`${year} 年度听歌报告`}
    >
      <header className="annual-top">
        <div className="annual-heading">
          <span className="annual-brand-dot" aria-hidden />
          <span>{summaryOpen ? "年度总结图" : "年度听歌报告"}</span>
        </div>
        <div className="annual-years" role="tablist" aria-label="年份">
          {years.map((y) => (
            <button
              key={y.year}
              type="button"
              role="tab"
              aria-selected={y.year === year}
              className={`annual-year${y.year === year ? " active" : ""}`}
              disabled={savingAll}
              onClick={() => {
                setSummaryOpen(false);
                setYear(y.year);
              }}
            >
              {y.year}
            </button>
          ))}
        </div>
        <button
          type="button"
          className="annual-close"
          onClick={requestClose}
          disabled={savingAll}
          title="关闭（Esc）"
          aria-label="关闭"
        >
          <X size={18} />
        </button>
      </header>

      <div className="annual-stage" onClick={handleStageClick}>
        <div
          className={`annual-frame${busy ? " loading" : ""}${
            summaryOpen && summaryRatio === "1:1"
              ? " ratio-square"
              : summaryOpen && summaryRatio === "16:9"
                ? " ratio-wide"
                : ""
          }`}
        >
          <canvas
            ref={canvasRef}
            width={summaryOpen ? summarySize.w : POSTER_W}
            height={summaryOpen ? summarySize.h : POSTER_H}
            aria-label={
              summaryOpen
                ? `${year} 年度总结图`
                : currentKind
                  ? `年度报告第 ${pageIdx + 1} 页：${ANNUAL_PAGE_LABELS[currentKind]}`
                  : "年度报告"
            }
          />
          {busy && (
            <div className="annual-loading">
              <Loader2 size={28} className="annual-spin" />
              <span>{loading ? "正在整理这一年的回忆…" : "正在补全封面…"}</span>
            </div>
          )}
          {!busy && error && <div className="annual-error">{error}</div>}
          {!busy && !error && pages.length === 0 && (
            <div className="annual-error">这一年还没有听歌记录。</div>
          )}
        </div>
      </div>

      <button
        type="button"
        className="annual-nav annual-nav-prev"
        onClick={prev}
        disabled={busy || summaryOpen || pageIdx <= 0}
        title="上一页（←）"
        aria-label="上一页"
      >
        <ChevronLeft size={24} />
      </button>
      <button
        type="button"
        className="annual-nav annual-nav-next"
        onClick={next}
        disabled={busy || summaryOpen || pages.length === 0 || pageIdx >= pages.length - 1}
        title="下一页（→）"
        aria-label="下一页"
      >
        <ChevronRight size={24} />
      </button>

      <footer className="annual-bottom">
        {summaryOpen ? (
          <>
            <div className="annual-save-group">
              <button type="button" className="annual-btn" onClick={() => setSummaryOpen(false)}>
                返回报告
              </button>
              <button
                type="button"
                className="annual-btn primary"
                onClick={() => void saveSummaryImage()}
                disabled={busy || savingSummary}
              >
                <Download size={15} /> {savingSummary ? "生成中…" : "保存这张图"}
              </button>
              {summarySaved && <span className="annual-summary-saved">已保存</span>}
            </div>
            <div className="annual-ratio-switch" role="group" aria-label="总结图比例">
              {SUMMARY_RATIO_OPTIONS.map(({ ratio, label, hint, Icon }) => (
                <button
                  key={ratio}
                  type="button"
                  className={`annual-ratio-btn${summaryRatio === ratio ? " active" : ""}`}
                  aria-pressed={summaryRatio === ratio}
                  title={hint}
                  disabled={savingSummary || savingAll}
                  onClick={() => setSummaryRatio(ratio)}
                >
                  <Icon size={14} /> {label}
                </button>
              ))}
            </div>
            <div className="annual-page-label">
              {`全部内容总结 · ${summarySize.w}×${summarySize.h}`}
            </div>
          </>
        ) : (
          <>
            <div className="annual-save-group">
              <button
                type="button"
                className="annual-btn"
                onClick={() => void saveOnePage()}
                disabled={busy || savingAll || savingOne || pages.length === 0}
              >
                <Download size={15} /> 保存本页
              </button>
              <button
                type="button"
                className="annual-btn primary"
                onClick={() => void saveAllPages()}
                disabled={busy || savingAll || pages.length === 0}
              >
                <Images size={15} /> {savingAll ? (saveProgress ?? "生成中…") : "保存全部图片"}
              </button>
            </div>
            <div className="annual-dots" role="tablist" aria-label="报告页面">
              {pages.map((p, i) => (
                <button
                  key={p}
                  type="button"
                  role="tab"
                  aria-selected={i === pageIdx}
                  aria-label={ANNUAL_PAGE_LABELS[p]}
                  className={`annual-dot${i === pageIdx ? " active" : ""}`}
                  onClick={() => setPageIdx(i)}
                />
              ))}
            </div>
            <div className="annual-page-label">
              {currentKind ? `${ANNUAL_PAGE_LABELS[currentKind]} · ${pageIdx + 1} / ${pages.length}` : ""}
            </div>
          </>
        )}
      </footer>

      {atEnd && (
        <div className="annual-finish">
          <span className="annual-finish-text">看完了？</span>
          <button type="button" className="annual-finish-btn" onClick={restartReport}>
            <RotateCcw size={13} /> 重新观看
          </button>
          <button type="button" className="annual-finish-btn accent" onClick={openSummary}>
            <ScrollText size={13} /> 总结图
          </button>
        </div>
      )}

      {savedInfo && !summaryOpen && (
        <div className={`annual-saved${atEnd ? " above-finish" : ""}`} role="status">
          <span>{savedInfo.dir ? `已保存 ${savedInfo.count} 张图片` : "图片已保存"}</span>
          {savedInfo.dir && (
            <button
              type="button"
              className="annual-link"
              onClick={() => void api.openPath(savedInfo.dir as string)}
            >
              <FolderOpen size={14} /> 打开文件夹
            </button>
          )}
          <button type="button" className="annual-link" onClick={() => setSavedInfo(null)}>
            知道了
          </button>
        </div>
      )}
    </div>
  );
}
