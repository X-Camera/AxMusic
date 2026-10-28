import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { isNil, notNil } from "../../lib/nil";
import { friendlyErr } from "../../lib/errors";
import { confirmText } from "../../lib/dialog";
import { FileInput, FolderCheck, FolderOpen, ImagePlus, Languages, Loader2, RefreshCw, Search, Gauge, Trash2 } from "lucide-react";
import { api } from "../../lib/api";
import type {
  ArchiveStatus,
  CatalogRow,
  FieldChange,
  ReplayGainScan,
  ReplayGainTags,
  TrackRow,
} from "../../lib/types";
import { useFavorites } from "../../state/useFavorites";
import { CoverPicker } from "./CoverPicker";
import "./ComparePanel.css";

const FIELD_LABEL: Record<string, string> = {
  title: "曲名",
  artist: "歌手",
  album: "专辑",
  album_artist: "专辑艺人",
  year: "年份",
  track_no: "轨号",
  release_type: "专辑类型",
  musicbrainz_recording: "MB 录音",
  musicbrainz_release: "MB 发行",
};

const FIELD_ORDER = [
  "title",
  "artist",
  "album",
  "album_artist",
  "year",
  "track_no",
  "release_type",
  "musicbrainz_recording",
  "musicbrainz_release",
];

/** 紧凑排版分组：一行两个字段；剩余字段单独一行 */
const FIELD_GROUPS: string[][] = [
  ["title", "album"],
  ["artist", "album_artist"],
  ["year", "track_no"],
  ["release_type"],
  ["musicbrainz_recording"],
  ["musicbrainz_release"],
];

/** 未关联时可编辑的文件标签字段（与 catalog 双列同构；不放专辑类型） */
const EDIT_GROUPS: readonly (readonly string[])[] = [
  ["title", "album"],
  ["artist", "album_artist"],
  ["year", "track_no"],
];
const EDIT_FIELDS: readonly string[] = EDIT_GROUPS.flat();

export interface CompareData {
  track: TrackRow;
  catalog: CatalogRow | null;
  /** 全部匹配候选（MBID/字段），可切换后按指定条写入 */
  matches?: CatalogRow[];
  changes: FieldChange[];
  /** catalog 缓存封面（data URL），未刮取为 null */
  cover_data: string | null;
  /** 本次比较刚写入 catalog_id（列表需刷新绿字） */
  linked_now?: boolean;
}

export function ComparePanel({
  trackId,
  onWritten,
  onArchiveModeChanged,
  onSearchLyrics,
  onScrape,
}: {
  trackId: number;
  /** 写操作完成后刷新列表并重挂载本面板；可带提示文案（toast） */
  onWritten: (message?: string) => void;
  /** 按专辑归档开关变化：刷新列表/归档列状态（不重挂载本面板） */
  onArchiveModeChanged: () => void;
  /** 打开当前曲目的搜索歌词面板 */
  onSearchLyrics: () => void;
  /** 打开当前曲目的刮削向导 */
  onScrape: () => void;
}) {
  const [data, setData] = useState<CompareData | null>(null);
  /** 多候选时当前选用的 catalog id（写入字段按这条） */
  const [activeCatId, setActiveCatId] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [writingField, setWritingField] = useState<string | null>(null);
  const [writingCover, setWritingCover] = useState(false);
  const [writingTags, setWritingTags] = useState(false);
  const [rematching, setRematching] = useState(false);
  const [draft, setDraft] = useState<Record<string, string>>({});
  const [fileCover, setFileCover] = useState<string | null>(null);
  const [catalogCover, setCatalogCover] = useState<string | null>(null);
  const [coverOpen, setCoverOpen] = useState(false);
  const [archive, setArchive] = useState<ArchiveStatus | null>(null);
  const [byAlbum, setByAlbum] = useState(false);
  const [togglingAlbum, setTogglingAlbum] = useState(false);
  const [normalizing, setNormalizing] = useState<string | null>(null);
  const [deletingCatId, setDeletingCatId] = useState<number | null>(null);
  const [deletingRelease, setDeletingRelease] = useState(false);
  const [rgScan, setRgScan] = useState<ReplayGainScan | null>(null);
  const [rgTags, setRgTags] = useState<ReplayGainTags | null>(null);
  const [scanningRg, setScanningRg] = useState(false);
  const [writingRg, setWritingRg] = useState(false);

  /** 任一写操作在途即锁住全部写按钮：它们最终都写同一个音频文件，并发会相互覆盖 */
  const writing =
    writingField !== null ||
    writingCover ||
    writingTags ||
    normalizing !== null ||
    writingRg ||
    togglingAlbum ||
    deletingCatId !== null ||
    deletingRelease;

  // onWritten 身份随父组件重渲染变化；用 ref 保持加载 effect 稳定
  const onWrittenRef = useRef(onWritten);
  useEffect(() => {
    onWrittenRef.current = onWritten;
  }, [onWritten]);

  useEffect(() => {
    let cancelled = false;
    setData(null);
    setError(null);
    setFileCover(null);
    setCatalogCover(null);
    setDraft({});
    setArchive(null);
    setByAlbum(false);
    setRgScan(null);
    setRgTags(null);
    (async () => {
      try {
        const d = await api.catalogCompare(trackId);
        if (!cancelled) {
          setData(d);
          setByAlbum(d.track.archive_by_album);
          setActiveCatId(d.catalog?.id ?? d.matches?.[0]?.id ?? null);
          setCatalogCover(d.cover_data);
          setDraft({
            title: d.track.title || "",
            artist: d.track.artist || "",
            album: d.track.album || "",
            album_artist: d.track.album_artist || "",
            year: d.track.year || "",
            track_no: notNil(d.track.track_no) ? String(d.track.track_no) : "",
          });
          if (d.track.has_cover) {
            const thumb = await api.trackCoverThumb(d.track.path).catch(() => null);
            if (!cancelled) setFileCover(thumb);
          }
          // 归档状态（含繁体提示）：全部曲目都查；位置/命名要求仅已关联 catalog 时有意义
          {
            const map = await api.archiveCheckBatch([trackId]).catch(() => null);
            if (!cancelled && map && notNil(map[trackId])) setArchive(map[trackId]);
          }
          // 已有 REPLAYGAIN 标签：选中即显示，不必先扫描
          const tags = await api.replaygainTags(trackId).catch(() => null);
          if (!cancelled && tags) setRgTags(tags);
          // 本次比较补上了关联 → 刷列表，让绿字/未关联筛选立刻更新
          if (!cancelled && d.linked_now) onWrittenRef.current();
        }
      } catch (e) {
        if (!cancelled) setError(friendlyErr(e));
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [trackId]);

  const title = useMemo(() => {
    if (!data) return "";
    const artist = data.catalog?.artist || data.track.artist || "未知歌手";
    const title = data.catalog?.title || data.track.title || data.track.filename;
    return `${artist} - ${title}`;
  }, [data]);

  /** 在资源管理器中打开当前歌曲所在文件夹 */
  const openSongFolder = useCallback(() => {
    if (!data) return;
    const path = data.track.path;
    const sep = Math.max(path.lastIndexOf("\\"), path.lastIndexOf("/"));
    if (sep <= 0) return;
    void api.openPath(path.slice(0, sep)).catch((e) => setError(friendlyErr(e)));
  }, [data]);

  /** 当前选用的 catalog（多候选切换）；无 matches 时退回关联行 */
  const activeCatalog = useMemo(() => {
    if (!data) return null;
    const list = data.matches ?? (data.catalog ? [data.catalog] : []);
    if (activeCatId != null) {
      const hit = list.find((m) => m.id === activeCatId);
      if (hit) return hit;
    }
    return data.catalog ?? list[0] ?? null;
  }, [data, activeCatId]);

  const matches = useMemo(() => {
    if (!data) return [] as CatalogRow[];
    const list = data.matches ?? (data.catalog ? [data.catalog] : []);
    // 去重，保持顺序
    const seen = new Set<number>();
    return list.filter((m) => (seen.has(m.id) ? false : (seen.add(m.id), true)));
  }, [data]);

  const fields = useMemo(() => {
    const cat = activeCatalog;
    const track = data?.track;
    if (!cat || !track) return [];
    const oldOf: Record<string, string> = {
      title: track.title,
      artist: track.artist,
      album: track.album,
      album_artist: track.album_artist,
      year: track.year,
      track_no: notNil(track.track_no) ? String(track.track_no) : "",
      release_type: track.release_type,
      musicbrainz_recording: track.mb_recording_mbid,
      musicbrainz_release: track.mb_release_mbid,
    };
    const newOf: Record<string, string> = {
      title: cat.title,
      artist: cat.artist,
      album: cat.album,
      album_artist: cat.album_artist,
      year: cat.year,
      track_no: notNil(cat.track_no) ? String(cat.track_no) : "",
      release_type: cat.release_type,
      musicbrainz_recording: cat.mbid,
      musicbrainz_release: cat.release_mbid,
    };
    return FIELD_ORDER.map((field) => {
      const value = newOf[field] ?? "";
      const old = oldOf[field] ?? "";
      const changed = old.trim() !== value.trim();
      const writable = value.trim() !== "";
      return {
        field,
        label: FIELD_LABEL[field] ?? field,
        value,
        changed,
        writable: changed && writable,
      };
    }).filter((f) => f.value.trim() !== "" || f.field === "track_no");
  }, [activeCatalog, data]);

  /** 繁体提示（文件名/字段含繁体字）；有则显示「替换为简体」按钮 */
  const tradIssue = useMemo(
    () => archive?.issues.find((i) => i.kind === "trad_chars") ?? null,
    [archive],
  );
  const yearIssue = useMemo(
    () => archive?.issues.find((i) => i.kind === "missing_year") ?? null,
    [archive],
  );

  const writeField = useCallback(
    async (field: string) => {
      setWritingField(field);
      setError(null);
      try {
        await api.catalogApplyToTrack(trackId, [field], false, activeCatId ?? undefined);
        onWritten();
      } catch (e) {
        setError(friendlyErr(e));
      } finally {
        setWritingField(null);
      }
    },
    [trackId, onWritten, activeCatId],
  );

  const writeCover = useCallback(async () => {
    setWritingCover(true);
    setError(null);
    try {
      await api.catalogApplyToTrack(trackId, [], true, activeCatId ?? undefined);
      onWritten();
    } catch (e) {
      setError(friendlyErr(e));
    } finally {
      setWritingCover(false);
    }
  }, [trackId, onWritten, activeCatId]);

  const dirtyFields = useMemo(() => {
    if (!data) return [] as { field: string; old: string; new: string }[];
    const t = data.track;
    const base: Record<string, string> = {
      title: t.title || "",
      artist: t.artist || "",
      album: t.album || "",
      album_artist: t.album_artist || "",
      year: t.year || "",
      track_no: notNil(t.track_no) ? String(t.track_no) : "",
    };
    return EDIT_FIELDS.map((field) => ({
      field,
      old: base[field] ?? "",
      new: draft[field] ?? "",
      // 「与旧值不同即变更」：清空也是变更（写入文件 = 显式删除该标签）
    })).filter((c) => c.old.trim() !== c.new.trim());
  }, [data, draft]);

  const writeTags = useCallback(async () => {
    if (dirtyFields.length === 0) return;
    setWritingTags(true);
    setError(null);
    try {
      await api.trackWriteTags(trackId, dirtyFields);
      onWritten();
    } catch (e) {
      setError(friendlyErr(e));
    } finally {
      setWritingTags(false);
    }
  }, [trackId, dirtyFields, onWritten]);

  /** 重新匹配 catalog：忽略当前关联按文件字段重找（MBID 优先）；命中改绑，未命中解除关联 */
  const rematch = useCallback(async () => {
    setRematching(true);
    setError(null);
    try {
      const before = data?.track.catalog_id ?? null;
      const id = await api.catalogRematch(trackId);
      let msg: string;
      if (id == null) {
        msg = notNil(before) ? "未匹配到 catalog，已解除关联" : "未匹配到 catalog";
      } else if (id === before) {
        msg = "重新匹配结果不变";
      } else {
        msg = notNil(before) ? "已改绑到新的 catalog 记录" : "已匹配到 catalog";
      }
      onWritten(msg);
    } catch (e) {
      setError(friendlyErr(e));
    } finally {
      setRematching(false);
    }
  }, [trackId, data, onWritten]);

  /** 删除一条刮削记录：解除引用它的曲目关联；不改音频文件 */
  const deleteCatalog = useCallback(
    async (cat: CatalogRow) => {
      const label = [cat.source, cat.album || cat.title, cat.year]
        .filter((s) => s && s.trim())
        .join(" · ");
      const ok = await confirmText(
        "删除刮削记录",
        `确定删除这条 catalog 记录（${label || "未命名"}）？引用它的曲目会解除关联；不会修改音频文件，同专辑其他曲目的记录不受影响。`,
      );
      if (!ok) return;
      setDeletingCatId(cat.id);
      setError(null);
      try {
        const unlinked = await api.catalogDelete(cat.id);
        onWritten(unlinked > 0 ? `已删除刮削记录，${unlinked} 首曲目解除关联` : "已删除刮削记录");
      } catch (e) {
        setError(friendlyErr(e));
      } finally {
        setDeletingCatId(null);
      }
    },
    [onWritten],
  );

  /** 删除整张专辑的刮削记录：同一 source + release 的全部行，解除曲目关联；不改音频 */
  const deleteCatalogRelease = useCallback(
    async (cat: CatalogRow) => {
      const label = [cat.artist, cat.album || cat.title, cat.year]
        .filter((s) => s && s.trim())
        .join(" · ");
      const ok = await confirmText(
        "删除整张专辑记录",
        `确定删除「${label || "这张专辑"}」在本地的全部刮削记录？引用这些记录的曲目会解除关联；不会修改音频文件。`,
      );
      if (!ok) return;
      setDeletingRelease(true);
      setError(null);
      try {
        const r = await api.catalogDeleteRelease(cat.id);
        onWritten(`已删除整张专辑记录（${r.deleted} 条），${r.unlinked} 首曲目解除关联`);
      } catch (e) {
        setError(friendlyErr(e));
      } finally {
        setDeletingRelease(false);
      }
    },
    [onWritten],
  );

  const normalizeIssue = useCallback(
    async (kind: string) => {
      setNormalizing(kind);
      setError(null);
      try {
        await api.archiveNormalizeIssue(trackId, kind);
        // 重新检查归档状态
        const map = await api.archiveCheckBatch([trackId]);
        if (notNil(map[trackId])) setArchive(map[trackId]);
        // 路径变了：喜爱/歌单条目靠兜底重匹配自愈，这里刷心形对照键
        void useFavorites.getState().reload();
        onWritten();
      } catch (e) {
        setError(friendlyErr(e));
      } finally {
        setNormalizing(null);
      }
    },
    [trackId, onWritten],
  );

  const toggleByAlbum = useCallback(
    async (next: boolean) => {
      if (!data) return;
      // 先跟手勾选，取消/失败再回滚，避免受控 checkbox 停在原生切换态
      setByAlbum(next);
      const artist = data.track.artist.trim() || "未知歌手";
      const ok = await confirmText(
        next ? "按专辑归档（该歌手）" : "取消按专辑归档（该歌手）",
        next
          ? `将对歌手「${artist}」的全部歌曲启用按专辑归档：整理时在歌手文件夹下再建一层「年份 - 专辑名」（缺年份的歌曲直接放歌手目录）。已在歌手目录的歌曲需再点「整理」才会移入。确定启用？`
          : `将对歌手「${artist}」的全部歌曲取消按专辑归档：整理时只放到歌手文件夹。已在专辑文件夹的歌曲需再点「整理」才会移出。确定取消？`,
      );
      if (!ok) {
        setByAlbum(!next);
        return;
      }
      setTogglingAlbum(true);
      setError(null);
      try {
        await api.archiveSetByAlbum(trackId, next);
      } catch (e) {
        setByAlbum(!next);
        setError(friendlyErr(e));
        setTogglingAlbum(false);
        return;
      }
      // 开关已落库；后续只是刷新状态，失败不回滚开关
      const map = await api.archiveCheckBatch([trackId]).catch(() => null);
      if (map && notNil(map[trackId])) setArchive(map[trackId]);
      onArchiveModeChanged();
      setTogglingAlbum(false);
    },
    [data, trackId, onArchiveModeChanged],
  );

  const scanReplayGain = useCallback(async () => {
    setScanningRg(true);
    setError(null);
    try {
      const r = await api.replaygainAnalyze(trackId);
      setRgScan(r);
    } catch (e) {
      setError(friendlyErr(e));
    } finally {
      setScanningRg(false);
    }
  }, [trackId]);

  const writeReplayGain = useCallback(async () => {
    // 0 是合法增益；只排除 null/undefined，与按钮渲染条件同口径
    if (isNil(rgScan?.track_gain_db)) return;
    setWritingRg(true);
    setError(null);
    try {
      await api.replaygainWrite(trackId, rgScan.track_gain_db, rgScan.track_peak);
      // 面板会因 onWritten 换 key 重挂载并重新读标签；这里只通知刷新列表
      onWritten();
    } catch (e) {
      setError(friendlyErr(e));
    } finally {
      setWritingRg(false);
    }
  }, [trackId, rgScan, onWritten]);

  const formatDb = (db: number | null | undefined) => {
    if (db === null || db === undefined) return "—";
    const sign = db >= 0 ? "+" : "";
    return `${sign}${db.toFixed(2)} dB`;
  };

  return (
    <aside className="cmp-panel" role="complementary" aria-label="catalog 字段">
      <header className="cmp-head">
        <h2 title={title}>{title}</h2>
        <div className="cmp-head-actions">
          <button className="btn" title="MusicBrainz 单曲刮削（写入 catalog）" onClick={onScrape}>
            刮削
          </button>
          <button
            className="btn"
            onClick={onSearchLyrics}
            title="在线搜索歌词（LRCLIB / 网易云 / QQ音乐）"
          >
            <Search size={14} /> 歌词
          </button>
          <button
            className="btn"
            title="在资源管理器中打开歌曲所在文件夹"
            disabled={!data}
            onClick={openSongFolder}
          >
            <FolderOpen size={14} /> 目录
          </button>
        </div>
      </header>
      {error && <div className="error-line cmp-error">{error}</div>}
      {!data && !error && <div className="tertiary cmp-empty">加载中…</div>}
      {/* 封面展示与刮取不依赖 catalog：未刮削也能看文件封面、刮封面 */}
      {data && (
        <div className="cmp-covers">
          <figure className="cmp-cover">
            {catalogCover ? (
              <img src={catalogCover} alt="封面" />
            ) : fileCover ? (
              <img src={fileCover} alt="封面" />
            ) : (
              <div className="cmp-cover-empty tertiary">无封面，可刮取</div>
            )}
            <figcaption className="muted">
              {(() => {
                if (catalogCover) return "库封面";
                if (fileCover) return "文件封面";
                return "封面";
              })()}
            </figcaption>
          </figure>
          <div className="cmp-cover-actions">
            <button
              className="btn"
              title="多源搜索封面（CAA / iTunes / 网易云 / QQ音乐），点选一张采纳到库 covers/"
              onClick={() => setCoverOpen(true)}
            >
              <ImagePlus size={14} />
              {catalogCover ? "重新刮取封面" : "刮取封面"}
            </button>
            <button
              className="btn"
              disabled={!catalogCover || writing}
              title="将库封面写入歌曲文件"
              onClick={() => void writeCover()}
            >
              {writingCover ? <Loader2 size={14} className="spin" /> : <FileInput size={14} />}
              写入封面
            </button>
          </div>
        </div>
      )}
      {data && !data.catalog && matches.length === 0 && (
        <>
          <div className="tertiary cmp-hint">
            尚未关联 catalog。可改正文件标签后写入，有助于刮削/匹配；把字段清空再写入 = 删除该标签。
          </div>
          <div className="cmp-fields">
            <div className="cmp-fields-title">文件字段（可编辑）</div>
            {EDIT_GROUPS.map((group, gi) => (
              <div
                key={gi}
                className={`cmp-field-row${group.length === 1 ? " single" : ""}`}
              >
                {group.map((field) => (
                  <label key={field} className="cmp-field-compact cmp-field-edit">
                    <span className="cmp-field-label">{FIELD_LABEL[field] ?? field}</span>
                    <input
                      value={draft[field] ?? ""}
                      onChange={(e) => setDraft((d) => ({ ...d, [field]: e.target.value }))}
                      placeholder="—"
                    />
                  </label>
                ))}
              </div>
            ))}
            <div className="cmp-edit-actions">
              <button
                className="btn btn-primary"
                disabled={writing || dirtyFields.length === 0}
                title="将修改写入歌曲文件标签（清空某字段 = 删除该标签）"
                onClick={() => void writeTags()}
              >
                {writingTags ? <Loader2 size={14} className="spin" /> : <FileInput size={14} />}
                写入文件
                {dirtyFields.length > 0 ? `（${dirtyFields.length}）` : ""}
              </button>
            </div>
          </div>
        </>
      )}
      {data && (data.catalog || matches.length > 0) && (
        <div className="cmp-fields">
          <div className="cmp-fields-title">
            catalog 字段
            {matches.length > 1 && (
              <span className="tertiary cmp-match-hint"> · {matches.length} 条匹配，点选切换</span>
            )}
            <button
              className="icon-btn cmp-rematch"
              title="按当前文件字段重新匹配 catalog（匹配不到会解除关联）"
              aria-label="重新匹配"
              disabled={writing || rematching}
              onClick={() => void rematch()}
            >
              {rematching ? <Loader2 size={12} className="spin" /> : <RefreshCw size={12} />}
            </button>
          </div>
          {matches.length > 1 && (
            <div className="cmp-match-list" role="group" aria-label="catalog 匹配候选">
              {matches.map((m, i) => {
                const active = activeCatalog?.id === m.id;
                return (
                  <div key={m.id} className="cmp-match-row">
                    <button
                      type="button"
                      aria-pressed={active}
                      className={`cmp-match-chip${active ? " active" : ""}`}
                      title={`${m.source} · ${m.album || "—"}${m.year ? ` · ${m.year}` : ""}`}
                      onClick={() => setActiveCatId(m.id)}
                    >
                      <span className="cmp-match-n">{i + 1}</span>
                      <span className="ellipsis">
                        {m.title || "—"}
                        {m.album ? ` · ${m.album}` : ""}
                      </span>
                    </button>
                    <button
                      type="button"
                      className="icon-btn cmp-match-del"
                      title="删除这条刮削记录"
                      aria-label={`删除第 ${i + 1} 条刮削记录`}
                      disabled={writing}
                      onClick={() => void deleteCatalog(m)}
                    >
                      {deletingCatId === m.id ? (
                        <Loader2 size={12} className="spin" />
                      ) : (
                        <Trash2 size={12} />
                      )}
                    </button>
                  </div>
                );
              })}
            </div>
          )}
          {matches.length > 1 && activeCatalog?.release_mbid && (
            <button
              type="button"
              className="cmp-album-del"
              disabled={writing || rematching}
              title={`删除同一发行的全部刮削记录（${activeCatalog.source} · ${activeCatalog.album || activeCatalog.title}），不改音频文件`}
              onClick={() => void deleteCatalogRelease(activeCatalog)}
            >
              {deletingRelease ? (
                <Loader2 size={11} className="spin" />
              ) : (
                <Trash2 size={11} />
              )}
              删除整张专辑记录
            </button>
          )}
          {FIELD_GROUPS.map((group, gi) => {
            const items = group
              .map((field) => fields.find((f) => f.field === field))
              .filter(Boolean) as typeof fields;
            if (items.length === 0) return null;
            return (
              <div key={gi} className={`cmp-field-row${items.length === 1 ? " single" : ""}`}>
                {items.map((f) => (
                  <div key={f.field} className={`cmp-field-compact${f.changed ? " changed" : ""}`}>
                    <span className="cmp-field-label">{f.label}</span>
                    <span className="cmp-field-value" title={f.value || "—"}>
                      {f.value || "—"}
                    </span>
                    {f.writable ? (
                      <button
                        className="icon-btn"
                        title="写入歌曲文件"
                        disabled={writing}
                        onClick={() => void writeField(f.field)}
                      >
                        {writingField === f.field ? (
                          <Loader2 size={14} className="spin" />
                        ) : (
                          <FileInput size={14} />
                        )}
                      </button>
                    ) : (
                      <span className="icon-btn-placeholder" />
                    )}
                  </div>
                ))}
              </div>
            );
          })}
          <div className="tertiary cmp-hint">
            带写入按钮的字段与文件不一致；catalog 空值不写入。
            {matches.length > 1 ? "切换上方匹配可写入不同记录的字段；点垃圾桶可删除该条记录。" : ""}
          </div>
        </div>
      )}
      {/* 归档状态：位置/命名要求仅已关联 catalog（未关联提示先刮削）；繁体提示所有曲目都有 */}
      {data && (
        <div className="cmp-archive">
          <div className="cmp-fields-title">
            归档状态
            {notNil(data.track.catalog_id) &&
              archive &&
              (archive.ok ? (
                <span className="cmp-archive-ok">✓ 规范</span>
              ) : (
                <span className="cmp-archive-bad">
                  ? {archive.issues.filter((i) => !i.optional).length} 项不规范
                </span>
              ))}
            {tradIssue && <span className="cmp-archive-trad">含繁体</span>}
            {yearIssue && <span className="cmp-archive-year">缺年份</span>}
          </div>
          <label
            className="cmp-archive-mode"
            title="按歌手生效：同歌手（简繁/大小写/标点等价）全部歌曲一起切换；勾选后归档到 archived/{歌手}/{年份} - {专辑}/（缺年份时直接放歌手目录）"
          >
            <input
              type="checkbox"
              checked={byAlbum}
              disabled={writing}
              onChange={(e) => void toggleByAlbum(e.target.checked)}
            />
            按专辑归档
            <span className="tertiary">该歌手全部歌曲</span>
          </label>
          {byAlbum && !data.track.year.trim() && (
            <div className="tertiary cmp-hint">
              缺少年份信息：整理时直接放在歌手目录（不建专辑文件夹）；建议先补年份。
            </div>
          )}
          {byAlbum && data.track.year.trim() && !data.track.album.trim() && (
            <div className="tertiary cmp-hint">
              专辑为空，会归到「{data.track.year.trim()} - Unknown Album」；建议先补专辑。
            </div>
          )}
          {isNil(data.track.catalog_id) && (
            <div className="tertiary cmp-hint">先要刮削，关联 catalog 后再整理归档</div>
          )}
          {archive && archive.issues.length > 0 && (
            <ul className="cmp-archive-issues">
              {archive.issues.map((issue, i) => (
                <li
                  key={`${issue.kind}-${i}`}
                  className={`cmp-archive-issue${issue.optional ? " optional" : ""}${issue.kind === "trad_chars" ? " trad" : ""}`}
                >
                  <div className="cmp-archive-issue-row">
                    <span className="cmp-archive-msg">{issue.message}</span>
                    {issue.kind !== "missing_year" && (
                      <button
                        className="btn btn-sm"
                        disabled={writing}
                        title={
                          issue.kind === "trad_chars"
                            ? "文件名与标签字段中的繁体字替换为简体（写入标签、就地改名，不挪目录）"
                            : issue.kind === "song_strip_version"
                              ? "就地重命名为 歌手 - 歌名.ext，目录不动"
                              : issue.kind.endsWith("location")
                                ? "只挪位置，保留当前文件名"
                                : "只改命名，留在当前目录"
                        }
                        onClick={() => void normalizeIssue(issue.kind)}
                      >
                        {normalizing === issue.kind ? (
                          <Loader2 size={12} className="spin" />
                        ) : issue.kind === "trad_chars" ? (
                          <Languages size={12} />
                        ) : (
                          <FolderCheck size={12} />
                        )}
                        {issue.kind === "trad_chars"
                          ? "替换为简体"
                          : issue.kind === "song_strip_version"
                            ? "去括号"
                            : "整理"}
                      </button>
                    )}
                  </div>
                  {issue.current && (
                    <span className="cmp-archive-path tertiary" title={issue.current}>
                      当前：{issue.current}
                    </span>
                  )}
                  {issue.expected && (
                    <span className="cmp-archive-path tertiary" title={issue.expected}>
                      期望：{issue.expected}
                    </span>
                  )}
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
      {/* 响度增益：已有标签常显；扫描估算 → 确认写入（不自动改文件） */}
      {data && (
        <div className="cmp-rg">
          <div className="cmp-fields-title">响度增益</div>
          <div className="tertiary cmp-hint">
            文件标签常显；扫描可估算建议增益。写入后播放按「响度均衡」自动拉平音量。
          </div>
          <div className="cmp-rg-result">
            <div className="cmp-field-row">
              <div className="cmp-field-compact">
                <span className="cmp-field-label">曲目增益</span>
                <span className="cmp-field-value mono" title={formatDb(rgTags?.track_gain_db)}>
                  {formatDb(rgTags?.track_gain_db)}
                </span>
              </div>
              <div className="cmp-field-compact">
                <span className="cmp-field-label">曲目峰值</span>
                <span className="cmp-field-value mono">
                  {notNil(rgTags?.track_peak) ? rgTags.track_peak.toFixed(4) : "—"}
                </span>
              </div>
            </div>
            <div className="cmp-field-row">
              <div className="cmp-field-compact">
                <span className="cmp-field-label">专辑增益</span>
                <span className="cmp-field-value mono" title="单曲扫描不写专辑增益">
                  {formatDb(rgTags?.album_gain_db)}
                </span>
              </div>
              <div className="cmp-field-compact">
                <span className="cmp-field-label">专辑峰值</span>
                <span className="cmp-field-value mono">
                  {notNil(rgTags?.album_peak) ? rgTags.album_peak.toFixed(4) : "—"}
                </span>
              </div>
            </div>
          </div>
          <div className="cmp-rg-row">
            <button
              className="btn btn-sm"
              disabled={scanningRg || writing}
              title="解码分析响度与峰值，不修改文件"
              onClick={() => void scanReplayGain()}
            >
              {scanningRg ? <Loader2 size={12} className="spin" /> : <Gauge size={12} />}
              {rgScan ? "重新扫描" : "扫描增益"}
            </button>
            {rgScan && notNil(rgScan.track_gain_db) && (
              <button
                className="btn btn-sm btn-primary"
                disabled={writing || scanningRg}
                title="写入 REPLAYGAIN_TRACK_GAIN / TRACK_PEAK（已有曲目增益会被覆盖）"
                onClick={() => void writeReplayGain()}
              >
                {writingRg ? <Loader2 size={12} className="spin" /> : <FileInput size={12} />}
                写入标签
              </button>
            )}
          </div>
          {rgScan && (
            <div className="cmp-rg-result">
              <div className="cmp-field-row">
                <div className="cmp-field-compact">
                  <span className="cmp-field-label">测量响度</span>
                  <span className="cmp-field-value mono">
                    {notNil(rgScan.measured_lufs)
                      ? `${rgScan.measured_lufs.toFixed(1)} LUFS`
                      : "—"}
                  </span>
                </div>
                <div className="cmp-field-compact">
                  <span className="cmp-field-label">建议增益</span>
                  <span className="cmp-field-value mono">{formatDb(rgScan.track_gain_db)}</span>
                </div>
              </div>
              <div className="cmp-field-row">
                <div className="cmp-field-compact">
                  <span className="cmp-field-label">测量峰值</span>
                  <span className="cmp-field-value mono">
                    {notNil(rgScan.track_peak) ? rgScan.track_peak.toFixed(4) : "—"}
                  </span>
                </div>
                <div className="cmp-field-compact">
                  <span className="cmp-field-label">写入说明</span>
                  <span className="cmp-field-value" title="峰值用于播放端防削波">
                    增益+峰值
                  </span>
                </div>
              </div>
            </div>
          )}
        </div>
      )}
      {coverOpen && (
        <CoverPicker
          trackId={trackId}
          onClose={() => setCoverOpen(false)}
          onApplied={(coverData) => {
            setCatalogCover(coverData);
            setCoverOpen(false);
          }}
        />
      )}
    </aside>
  );
}
