//! 听歌历史：播放事件日志（独立 SQLite，不写进洗库 `axmusic.db`）。
//!
//! 双路径落盘，展示汇总去重：
//! - 指定了库 → 写 `<库根>/data/listen_history.db`（跟库走）
//! - 未指定库 → 写 `data_root/listen_history.db`（纯听歌）
//! - 查询汇总两边，按 `started_at+path+play_ms` 去重
//!
//! 与工作库分文件即可隔离，库外文件同样统计；导入其他库时读源库
//! `data/listen_history.db` 合并进写入目标。
//! 身份分层：有 `mb_recording_mbid` 用它，否则 `title|artist`（小写去空白）。

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use rusqlite::functions::FunctionFlags;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::library::LibraryDb;
use crate::player::{PlayStatus, PlayerSnapshot};

/// 有效听歌阈值：听满 20 秒即记一笔（用户选择，不再对齐 scrobble 的半首/4 分钟）。
const MIN_PLAY_MS: u64 = 20_000;
/// 播放中定期落库间隔（强杀/崩溃最多丢这么多听歌时长）
const FLUSH_EVERY_MS: u64 = 15_000;
/// 单次 wall-clock 增量上限（休眠/挂起后不虚增）。
/// 轮询间隙超过该值时改用播放位置增量校正（WebView 托盘节流等场景不丢时长）。
const MAX_TICK_DELTA_MS: u64 = 2_000;
/// 间隙超过此值视为「可能被节流」，优先信 position 增量
const THROTTLE_GAP_MS: u64 = 3_000;

pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndReason {
    /// 自然播完
    Natural,
    /// 手动切歌 / 换曲
    Skip,
    /// 退出应用
    Exit,
    /// 进行中/进程被杀的占位（收口前；finalize 会改写成真实原因）
    Interrupted,
}

impl EndReason {
    fn as_str(self) -> &'static str {
        match self {
            EndReason::Natural => "natural",
            EndReason::Skip => "skip",
            EndReason::Exit => "exit",
            EndReason::Interrupted => "interrupted",
        }
    }
}

/// 播放时元数据快照（事件落盘后不再跟随文件/库变化）。
#[derive(Debug, Clone, Default)]
pub struct MetaSnapshot {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_artist: String,
    pub year: String,
    pub track_no: Option<i64>,
    pub mb_recording_mbid: String,
    pub catalog_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListenEvent {
    pub id: i64,
    /// Unix 毫秒
    pub started_at: i64,
    pub ended_at: i64,
    /// 实际听的时长（暂停不计）
    pub play_ms: i64,
    pub track_duration_ms: i64,
    pub path: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_artist: String,
    pub year: String,
    pub track_no: Option<i64>,
    pub mb_recording_mbid: String,
    pub catalog_id: Option<i64>,
    pub source: String,
    pub end_reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListenSummary {
    pub total_plays: i64,
    pub total_ms: i64,
    pub unique_tracks: i64,
    pub unique_artists: i64,
    pub unique_albums: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TopListenItem {
    /// 聚合键（mbid 或 title|artist）
    pub key: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub plays: i64,
    pub total_ms: i64,
    /// 组内代表文件路径（可播 / 取封面）：优先组内仍存活的最近记录；
    /// 全失效时保留快照路径，由上层用库内重匹配兜底
    pub path: String,
    /// 组内曲目时长代表值（入队用）
    pub track_duration_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailyListen {
    /// YYYY-MM-DD（本地时区日切）
    pub date: String,
    pub plays: i64,
    pub total_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnnualAlbum {
    pub album: String,
    pub artist: String,
    pub plays: i64,
    pub total_ms: i64,
    /// 组内代表文件路径（取封面）
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecadePlays {
    /// 1950 / 1960 / … / 2020；0 = 年份未知
    pub decade: i64,
    pub plays: i64,
    pub total_ms: i64,
}

/// 年度报告聚合（前端按本地年界传入 since/until）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnnualReport {
    pub summary: ListenSummary,
    pub top_tracks: Vec<TopListenItem>,
    pub top_artists: Vec<TopListenItem>,
    pub top_albums: Vec<AnnualAlbum>,
    /// 本地小时分布（0–23）
    pub hour_hist: Vec<i64>,
    pub daily: Vec<DailyListen>,
    pub first_event: Option<ListenEvent>,
    pub last_event: Option<ListenEvent>,
    /// 深夜 0–5 点的播放次数 / 时长
    pub late_night_plays: i64,
    pub late_night_ms: i64,
    /// 今年第一次听的曲目数（生涯首播落在本年内）
    pub new_tracks: i64,
    /// 按曲目元数据年份聚合的年代分布
    pub decades: Vec<DecadePlays>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListenYear {
    pub year: i32,
    pub plays: i64,
}

/// 独立听歌库。
pub struct ListenDb {
    conn: Connection,
}

/// 同一首歌的聚合键：优先 recording MBID，否则 title|artist。
/// 整键过 `ax_hans`：简繁差异视为同一首（与库内匹配口径一致）。
fn identity_sql() -> &'static str {
    "ax_hans(COALESCE(NULLIF(mb_recording_mbid, ''), lower(trim(title)) || '|' || lower(trim(artist))))"
}

/// SQLite 标量 `ax_hans(s)`：繁→简（聚合键简繁等价用；映射在 Rust 侧 [`crate::text_norm::to_hans`]）。
fn norm_fn(ctx: &rusqlite::functions::Context<'_>) -> rusqlite::Result<String> {
    let s: String = ctx.get(0)?;
    Ok(crate::text_norm::to_hans(&s))
}

fn register_norm_fn(conn: &Connection) -> Result<()> {
    conn.create_scalar_function(
        "ax_hans",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        norm_fn,
    )?;
    Ok(())
}

impl ListenDb {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("创建听歌库目录失败: {}", parent.display()))?;
        }
        let conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_millis(3_000))?;
        register_norm_fn(&conn)?;
        let db = Self { conn };
        db.migrate()?;
        Ok(db)
    }

    /// 全部事件（展示汇总 / 导入探测共用）。
    pub fn load_all(&self) -> Result<Vec<ListenEvent>> {
        Self::load_all_from(&self.conn)
    }

    /// 启动失败兜底：纯内存库（本次会话仍可记，退出即丢）。
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        register_norm_fn(&conn)?;
        let db = Self { conn };
        db.migrate()?;
        Ok(db)
    }

    fn migrate(&self) -> Result<()> {
        self.conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;

            CREATE TABLE IF NOT EXISTS play_events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                started_at INTEGER NOT NULL,
                ended_at INTEGER NOT NULL,
                play_ms INTEGER NOT NULL DEFAULT 0,
                track_duration_ms INTEGER NOT NULL DEFAULT 0,
                path TEXT NOT NULL DEFAULT '',
                title TEXT NOT NULL DEFAULT '',
                artist TEXT NOT NULL DEFAULT '',
                album TEXT NOT NULL DEFAULT '',
                album_artist TEXT NOT NULL DEFAULT '',
                year TEXT NOT NULL DEFAULT '',
                track_no INTEGER,
                mb_recording_mbid TEXT NOT NULL DEFAULT '',
                catalog_id INTEGER,
                source TEXT NOT NULL DEFAULT '',
                end_reason TEXT NOT NULL DEFAULT 'skip'
            );

            CREATE INDEX IF NOT EXISTS idx_play_events_started ON play_events(started_at);
            CREATE INDEX IF NOT EXISTS idx_play_events_mbid ON play_events(mb_recording_mbid);
            CREATE INDEX IF NOT EXISTS idx_play_events_title_artist ON play_events(title, artist);
            "#,
        )?;
        Ok(())
    }

    pub fn insert_event(&self, e: &PendingPlay, end_reason: EndReason) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO play_events (
                started_at, ended_at, play_ms, track_duration_ms,
                path, title, artist, album, album_artist, year, track_no,
                mb_recording_mbid, catalog_id, source, end_reason
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)",
            params![
                e.started_at_ms as i64,
                e.ended_at_ms as i64,
                e.play_ms as i64,
                e.track_duration_ms as i64,
                e.path,
                e.meta.title,
                e.meta.artist,
                e.meta.album,
                e.meta.album_artist,
                e.meta.year,
                e.meta.track_no,
                e.meta.mb_recording_mbid,
                e.meta.catalog_id,
                e.source,
                end_reason.as_str(),
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// 更新已落库的进行中记录（收口或定期刷新）。
    pub fn update_event(&self, id: i64, e: &PendingPlay, end_reason: EndReason) -> Result<()> {
        self.conn.execute(
            "UPDATE play_events SET
                ended_at = ?2, play_ms = ?3, track_duration_ms = ?4,
                end_reason = ?5
             WHERE id = ?1",
            params![
                id,
                e.ended_at_ms as i64,
                e.play_ms as i64,
                e.track_duration_ms as i64,
                end_reason.as_str(),
            ],
        )?;
        Ok(())
    }

    /// 是否达到「算听了一次」阈值：听满 20 秒即记。
    pub fn counts_as_play(e: &PendingPlay) -> bool {
        e.play_ms >= MIN_PLAY_MS
    }

    /// 时间范围过滤：`since` 含下界、`until` 不含上界，NULL 表示不限。
    /// 无 LIMIT 的查询绑 `?1 / ?2`；带 `LIMIT ?1` 的查询顺延为 `?2 / ?3`。
    /// 时段/按日维度按**本地时区**分桶（unixepoch 默认 UTC，差 8 小时会把下午记成早上）。
    const RANGE_SQL: &'static str =
        " AND started_at >= COALESCE(?1, started_at) AND (?2 IS NULL OR started_at < ?2) ";
    const RANGE_SQL_LIMIT: &'static str =
        " AND started_at >= COALESCE(?2, started_at) AND (?3 IS NULL OR started_at < ?3) ";

    pub fn summary(&self, since_ms: Option<i64>) -> Result<ListenSummary> {
        self.summary_range(since_ms, None)
    }

    fn summary_range(
        &self,
        since_ms: Option<i64>,
        until_ms: Option<i64>,
    ) -> Result<ListenSummary> {
        // unique_albums 与 top("album") 同键（album_artist|album），避免两处口径不一致
        // 去重计数过 ax_hans：简繁重复的歌手/曲目/专辑按一个计
        let sql = format!(
            "SELECT COUNT(*), COALESCE(SUM(play_ms),0),
                    COUNT(DISTINCT {id}),
                    COUNT(DISTINCT ax_hans(lower(trim(artist)))),
                    COUNT(DISTINCT ax_hans(lower(trim(album_artist))) || '|' || ax_hans(lower(trim(album))))
             FROM play_events WHERE 1=1 {yf}",
            id = identity_sql(),
            yf = Self::RANGE_SQL
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let row = stmt.query_row(params![since_ms, until_ms], |r| {
            Ok(ListenSummary {
                total_plays: r.get(0)?,
                total_ms: r.get(1)?,
                unique_tracks: r.get(2)?,
                unique_artists: r.get(3)?,
                unique_albums: r.get(4)?,
            })
        })?;
        Ok(row)
    }

    /// kind: `track` | `album` | `artist`（未知值报错，不静默当 track）。
    /// 分组键过 `ax_hans`：简繁重复的条目归为一条（与库内匹配口径一致）。
    /// 注意：title/artist/album 是组内简体代表值（MAX(ax_hans(...))），仅作展示。
    pub fn top(
        &self,
        kind: &str,
        limit: i64,
        since_ms: Option<i64>,
    ) -> Result<Vec<TopListenItem>> {
        self.top_range(kind, limit, since_ms, None)
    }

    fn top_range(
        &self,
        kind: &str,
        limit: i64,
        since_ms: Option<i64>,
        until_ms: Option<i64>,
    ) -> Result<Vec<TopListenItem>> {
        let limit = limit.clamp(1, 500);
        let yf = Self::RANGE_SQL_LIMIT;
        let id = identity_sql();
        let key_expr = match kind {
            "artist" => "ax_hans(lower(trim(artist)))",
            "album" => "ax_hans(lower(trim(album_artist))) || '|' || ax_hans(lower(trim(album)))",
            "track" => id,
            other => anyhow::bail!("未知 kind: {other}（应为 track | album | artist）"),
        };
        // 常听榜按听歌时长排序（用户口径），次数作次序
        let sql = format!(
            "SELECT {key_expr} AS k,
                    MAX(ax_hans(title)) AS title,
                    MAX(ax_hans(artist)) AS artist,
                    MAX(ax_hans(album)) AS album,
                    COUNT(*) AS plays,
                    COALESCE(SUM(play_ms),0) AS total_ms,
                    COALESCE(MAX(path), '') AS path,
                    COALESCE(MAX(track_duration_ms), 0) AS track_duration_ms
             FROM play_events
             WHERE 1=1 {yf}
             GROUP BY k
             ORDER BY total_ms DESC, plays DESC
             LIMIT ?1",
            key_expr = key_expr,
            yf = yf,
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows = stmt
            .query_map(params![limit, since_ms, until_ms], |r| {
                Ok(TopListenItem {
                    key: r.get::<_, String>(0)?,
                    title: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    artist: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    album: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    plays: r.get(4)?,
                    total_ms: r.get(5)?,
                    path: r.get::<_, Option<String>>(6)?.unwrap_or_default(),
                    track_duration_ms: r.get(7)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        // 代表路径优先取组内仍存活的文件：文件被改名/挪动后快照里的旧路径失效，
        // 卡片封面（按 path 提内嵌封面）和直接受益都会扑空
        for item in rows.iter_mut() {
            if item.path.is_empty() || Path::new(&item.path).is_file() {
                continue;
            }
            if let Some(live) = self.live_rep_path(key_expr, &item.key, since_ms, until_ms)? {
                item.path = live;
            }
        }
        Ok(rows)
    }

    /// 组内仍存活的代表路径（最近记录优先）；组内路径全失效返回 None（保留原值）。
    fn live_rep_path(
        &self,
        key_expr: &str,
        key: &str,
        since_ms: Option<i64>,
        until_ms: Option<i64>,
    ) -> Result<Option<String>> {
        let sql = format!(
            "SELECT path FROM play_events
             WHERE {key_expr} = ?1 {yf}
             ORDER BY started_at DESC, id DESC",
            key_expr = key_expr,
            yf = Self::RANGE_SQL_LIMIT
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows = stmt.query(params![key, since_ms, until_ms])?;
        while let Some(row) = rows.next()? {
            let p: String = row.get(0)?;
            if !p.is_empty() && Path::new(&p).is_file() {
                return Ok(Some(p));
            }
        }
        Ok(None)
    }

    pub fn recent(&self, limit: i64, since_ms: Option<i64>) -> Result<Vec<ListenEvent>> {
        self.recent_range(limit, since_ms, None)
    }

    fn recent_range(
        &self,
        limit: i64,
        since_ms: Option<i64>,
        until_ms: Option<i64>,
    ) -> Result<Vec<ListenEvent>> {
        let limit = limit.clamp(1, 500);
        let yf = Self::RANGE_SQL_LIMIT;
        let sql = format!(
            "SELECT id, started_at, ended_at, play_ms, track_duration_ms,
                    path, title, artist, album, album_artist, year, track_no,
                    mb_recording_mbid, catalog_id, source, end_reason
             FROM play_events
             WHERE 1=1 {yf}
             ORDER BY started_at DESC
             LIMIT ?1",
            yf = yf
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map(params![limit, since_ms, until_ms], map_event)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// 导入去重键：同一时刻同一文件同一听歌时长视为同一次。
    pub fn has_event(&self, started_at: i64, path: &str, play_ms: i64) -> Result<bool> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM play_events
             WHERE started_at = ?1 AND path = ?2 AND play_ms = ?3",
            params![started_at, path, play_ms],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    }

    /// 合并另一份听歌史（导入）。返回 (新增, 跳过重复)。
    /// 分块事务（每 500 条）：免逐条 fsync，中途失败不整批回滚到零；块间释放写锁不堵播放落库。
    pub fn merge_events(&self, events: &[ListenEvent]) -> Result<(i64, i64)> {
        const CHUNK: usize = 500;
        let mut added = 0i64;
        let mut skipped = 0i64;
        for chunk in events.chunks(CHUNK) {
            let tx = self.conn.unchecked_transaction()?;
            for e in chunk {
                let n: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM play_events
                     WHERE started_at = ?1 AND path = ?2 AND play_ms = ?3",
                    params![e.started_at, e.path, e.play_ms],
                    |r| r.get(0),
                )?;
                if n > 0 {
                    skipped += 1;
                    continue;
                }
                tx.execute(
                    "INSERT INTO play_events (
                        started_at, ended_at, play_ms, track_duration_ms,
                        path, title, artist, album, album_artist, year, track_no,
                        mb_recording_mbid, catalog_id, source, end_reason
                     ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)",
                    params![
                        e.started_at,
                        e.ended_at,
                        e.play_ms,
                        e.track_duration_ms,
                        e.path,
                        e.title,
                        e.artist,
                        e.album,
                        e.album_artist,
                        e.year,
                        e.track_no,
                        e.mb_recording_mbid,
                        e.catalog_id,
                        e.source,
                        e.end_reason,
                    ],
                )?;
                added += 1;
            }
            tx.commit()?;
        }
        Ok((added, skipped))
    }

    /// 元数据快照繁→简（曲名/歌手/专辑/专辑艺人），把简繁重复的统计条目合并到简体名下。
    /// path/年份/MBID 不动；幂等，无繁体时零改写。返回改写行数。
    pub fn simplify_meta(&self) -> Result<i64> {
        let rows: Vec<(i64, String, String, String, String)> = {
            let mut stmt = self
                .conn
                .prepare("SELECT id, title, artist, album, album_artist FROM play_events")?;
            let mapped = stmt.query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?;
            mapped.collect::<std::result::Result<Vec<_>, _>>()?
        };
        let tx = self.conn.unchecked_transaction()?;
        let mut updated = 0i64;
        for (id, title, artist, album, album_artist) in rows {
            let n_title = crate::text_norm::to_hans(&title);
            let n_artist = crate::text_norm::to_hans(&artist);
            let n_album = crate::text_norm::to_hans(&album);
            let n_album_artist = crate::text_norm::to_hans(&album_artist);
            if n_title == title
                && n_artist == artist
                && n_album == album
                && n_album_artist == album_artist
            {
                continue;
            }
            tx.execute(
                "UPDATE play_events
                 SET title = ?2, artist = ?3, album = ?4, album_artist = ?5
                 WHERE id = ?1",
                params![id, n_title, n_artist, n_album, n_album_artist],
            )?;
            updated += 1;
        }
        tx.commit()?;
        Ok(updated)
    }

    /// 从只读源库读出全部听歌事件（导入预览/执行共用）。
    pub fn load_all_from(conn: &Connection) -> Result<Vec<ListenEvent>> {
        if !table_exists(conn, "play_events")? {
            return Ok(Vec::new());
        }
        let mut stmt = conn.prepare(
            "SELECT id, started_at, ended_at, play_ms, track_duration_ms,
                    path, title, artist, album, album_artist, year, track_no,
                    mb_recording_mbid, catalog_id, source, end_reason
             FROM play_events
             ORDER BY started_at",
        )?;
        let rows = stmt
            .query_map([], map_event)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// 按日听歌量（本地日切），用于趋势/热力。
    pub fn daily(&self, since_ms: Option<i64>) -> Result<Vec<DailyListen>> {
        self.daily_range(since_ms, None)
    }

    fn daily_range(
        &self,
        since_ms: Option<i64>,
        until_ms: Option<i64>,
    ) -> Result<Vec<DailyListen>> {
        let yf = Self::RANGE_SQL;
        let sql = format!(
            "SELECT strftime('%Y-%m-%d', started_at / 1000, 'unixepoch', 'localtime') AS d,
                    COUNT(*) AS plays,
                    COALESCE(SUM(play_ms),0) AS total_ms
             FROM play_events
             WHERE 1=1 {yf}
             GROUP BY d
             ORDER BY d",
            yf = yf
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map(params![since_ms, until_ms], |r| {
                Ok(DailyListen {
                    date: r.get(0)?,
                    plays: r.get(1)?,
                    total_ms: r.get(2)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// 时段分布（0–23，本地小时），年报「几点听歌」。
    pub fn hour_hist(&self, since_ms: Option<i64>) -> Result<Vec<i64>> {
        self.hour_hist_range(since_ms, None)
    }

    fn hour_hist_range(
        &self,
        since_ms: Option<i64>,
        until_ms: Option<i64>,
    ) -> Result<Vec<i64>> {
        let yf = Self::RANGE_SQL;
        let sql = format!(
            "SELECT CAST(strftime('%H', started_at / 1000, 'unixepoch', 'localtime') AS INTEGER) AS h,
                    COUNT(*) AS plays
             FROM play_events
             WHERE 1=1 {yf}
             GROUP BY h",
            yf = yf
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let mut hist = vec![0i64; 24];
        let mut rows = stmt.query(params![since_ms, until_ms])?;
        while let Some(row) = rows.next()? {
            let h: i64 = row.get(0)?;
            let n: i64 = row.get(1)?;
            if (0..24).contains(&h) {
                hist[h as usize] = n;
            }
        }
        Ok(hist)
    }

    /// 年度报告聚合：`since/until` 由前端按本地年界计算（含下界、不含上界）。
    pub fn annual(
        &self,
        since_ms: i64,
        until_ms: i64,
        track_limit: i64,
        artist_limit: i64,
        album_limit: i64,
    ) -> Result<AnnualReport> {
        let (late_night_plays, late_night_ms) = self.late_night(since_ms, until_ms)?;
        Ok(AnnualReport {
            summary: self.summary_range(Some(since_ms), Some(until_ms))?,
            top_tracks: self.top_range("track", track_limit, Some(since_ms), Some(until_ms))?,
            top_artists: self.top_range("artist", artist_limit, Some(since_ms), Some(until_ms))?,
            top_albums: self.top_albums(since_ms, until_ms, album_limit)?,
            hour_hist: self.hour_hist_range(Some(since_ms), Some(until_ms))?,
            daily: self.daily_range(Some(since_ms), Some(until_ms))?,
            first_event: self.edge_event(since_ms, until_ms, true)?,
            last_event: self.edge_event(since_ms, until_ms, false)?,
            late_night_plays,
            late_night_ms,
            new_tracks: self.new_tracks_in(since_ms, until_ms)?,
            decades: self.decades_in(since_ms, until_ms)?,
        })
    }

    /// 年度专辑榜：专辑名 + 专辑艺人（空则退回曲目歌手），只统计有专辑名的记录。
    fn top_albums(
        &self,
        since_ms: i64,
        until_ms: i64,
        limit: i64,
    ) -> Result<Vec<AnnualAlbum>> {
        let limit = limit.clamp(1, 50);
        let key_expr = "ax_hans(lower(trim(COALESCE(NULLIF(album_artist, ''), artist)))) || '|' || ax_hans(lower(trim(album)))";
        let sql = format!(
            "SELECT {key_expr} AS k,
                    ax_hans(MAX(album)) AS album,
                    ax_hans(COALESCE(MAX(NULLIF(album_artist, '')), MAX(artist))) AS artist,
                    COUNT(*) AS plays,
                    COALESCE(SUM(play_ms), 0) AS total_ms,
                    COALESCE(MAX(path), '') AS path
             FROM play_events
             WHERE trim(album) <> ''
               AND started_at >= ?2 AND started_at < ?3
             GROUP BY k
             ORDER BY total_ms DESC, plays DESC
             LIMIT ?1",
            key_expr = key_expr
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows: Vec<(AnnualAlbum, String)> = stmt
            .query_map(params![limit, since_ms, until_ms], |r| {
                Ok((
                    AnnualAlbum {
                        album: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        artist: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                        plays: r.get(3)?,
                        total_ms: r.get(4)?,
                        path: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                    },
                    r.get::<_, String>(0)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        // 与 top() 同口径：组内路径失效时优先取仍存活的代表文件（封面不扑空）
        for (item, key) in rows.iter_mut() {
            if item.path.is_empty() || Path::new(&item.path).is_file() {
                continue;
            }
            if let Some(live) =
                self.live_rep_path(key_expr, key, Some(since_ms), Some(until_ms))?
            {
                item.path = live;
            }
        }
        Ok(rows.into_iter().map(|(item, _)| item).collect())
    }

    /// 年内第一条 / 最后一条记录（首尾曲页）。
    fn edge_event(&self, since_ms: i64, until_ms: i64, first: bool) -> Result<Option<ListenEvent>> {
        let dir = if first { "ASC" } else { "DESC" };
        let sql = format!(
            "SELECT id, started_at, ended_at, play_ms, track_duration_ms,
                    path, title, artist, album, album_artist, year, track_no,
                    mb_recording_mbid, catalog_id, source, end_reason
             FROM play_events
             WHERE started_at >= ?1 AND started_at < ?2
             ORDER BY started_at {dir}, id {dir}
             LIMIT 1"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows = stmt.query(params![since_ms, until_ms])?;
        match rows.next()? {
            Some(row) => Ok(Some(map_event(row)?)),
            None => Ok(None),
        }
    }

    /// 深夜（本地 0–5 点）播放次数与时长。
    fn late_night(&self, since_ms: i64, until_ms: i64) -> Result<(i64, i64)> {
        let row = self.conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(play_ms), 0)
             FROM play_events
             WHERE started_at >= ?1 AND started_at < ?2
               AND CAST(strftime('%H', started_at / 1000, 'unixepoch', 'localtime') AS INTEGER) < 5",
            params![since_ms, until_ms],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok(row)
    }

    /// 生涯首播落在本时间范围内的曲目数（「今年第一次听」）。
    fn new_tracks_in(&self, since_ms: i64, until_ms: i64) -> Result<i64> {
        let sql = format!(
            "SELECT COUNT(*) FROM (
                SELECT {id} AS k, MIN(started_at) AS first_ms
                FROM play_events
                GROUP BY k
             ) WHERE first_ms >= ?1 AND first_ms < ?2",
            id = identity_sql()
        );
        let n: i64 = self
            .conn
            .query_row(&sql, params![since_ms, until_ms], |r| r.get(0))?;
        Ok(n)
    }

    /// 按曲目元数据年份聚合年代（0 = 年份未知或不是四位数年份）。
    fn decades_in(&self, since_ms: i64, until_ms: i64) -> Result<Vec<DecadePlays>> {
        let mut stmt = self.conn.prepare(
            "SELECT CASE WHEN y BETWEEN 1900 AND 2099 THEN (y / 10) * 10 ELSE 0 END AS d,
                    COUNT(*) AS plays,
                    COALESCE(SUM(play_ms), 0) AS total_ms
             FROM (
                SELECT CAST(substr(trim(year), 1, 4) AS INTEGER) AS y, play_ms
                FROM play_events
                WHERE started_at >= ?1 AND started_at < ?2
             )
             GROUP BY d
             ORDER BY d",
        )?;
        let rows = stmt
            .query_map(params![since_ms, until_ms], |r| {
                Ok(DecadePlays {
                    decade: r.get(0)?,
                    plays: r.get(1)?,
                    total_ms: r.get(2)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// 有听歌记录的年份（降序）+ 播放次数，用作年度报告年份选择。
    pub fn years(&self) -> Result<Vec<ListenYear>> {
        let mut stmt = self.conn.prepare(
            "SELECT CAST(strftime('%Y', started_at / 1000, 'unixepoch', 'localtime') AS INTEGER) AS y,
                    COUNT(*)
             FROM play_events
             WHERE started_at > 0
             GROUP BY y
             ORDER BY y DESC",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok(ListenYear {
                    year: r.get(0)?,
                    plays: r.get(1)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows
            .into_iter()
            .filter(|y| (1970..=2200).contains(&y.year))
            .collect())
    }
}

/// 双库听歌史：写入单目标，查询汇总两边去重。
///
/// - `app`：`data_root/listen_history.db`（无库纯听歌写入这里）
/// - `library`：`<库>/data/listen_history.db`（指定库时写入这里）
/// - 查询（summary/top/recent/daily/hour_hist）合并两边，键 `started_at+path+play_ms` 去重
pub struct ListenHub {
    app: ListenDb,
    library: Option<ListenDb>,
}

impl ListenHub {
    pub fn open(library_root: Option<&Path>) -> Result<Self> {
        let app_path = crate::paths::ensure_data_root().join(crate::paths::LISTEN_DB_FILE_NAME);
        let app = ListenDb::open(&app_path)?;
        let library = Self::open_library(library_root)?;
        let hub = Self { app, library };
        // 自动合并简繁重复记录（幂等；失败不阻塞启动）
        hub.simplify_meta_all();
        Ok(hub)
    }

    /// 启动失败兜底：两边都是内存空库（本次会话仍可记，退出即丢）。
    pub fn open_in_memory() -> Result<Self> {
        Ok(Self {
            app: ListenDb::open_in_memory()?,
            library: None,
        })
    }

    fn open_library(library_root: Option<&Path>) -> Result<Option<ListenDb>> {
        match library_root {
            Some(root) => {
                let path = crate::paths::library_listen_db_path(root);
                Ok(Some(ListenDb::open(&path)?))
            }
            None => Ok(None),
        }
    }

    /// 有库写库内，无库写 data_root。
    pub fn writer(&self) -> &ListenDb {
        self.library.as_ref().unwrap_or(&self.app)
    }

    /// 初始化/切换库；不迁移已有数据（展示侧汇总两边）。
    pub fn set_library(&mut self, library_root: Option<&Path>) -> Result<()> {
        self.library = Self::open_library(library_root)?;
        // 自动合并简繁重复记录（幂等；失败不阻塞）
        self.simplify_meta_all();
        Ok(())
    }

    /// 简繁重复记录自动合并：两库元数据快照繁→简（曲名/歌手/专辑/专辑艺人）。
    /// 返回改写行数（失败的库计 0，不阻塞调用方）。
    pub fn simplify_meta_all(&self) -> i64 {
        self.stores()
            .map(|db| db.simplify_meta().unwrap_or(0))
            .sum()
    }

    fn stores(&self) -> impl Iterator<Item = &ListenDb> {
        self.library.iter().chain(std::iter::once(&self.app)).map(|d| d)
    }

    /// 内存合并视图（started_at+path+play_ms 去重），复用单库查询 SQL。
    fn merged_view(&self) -> Result<ListenDb> {
        let mem = ListenDb::open_in_memory()?;
        for db in self.stores() {
            let events = db.load_all()?;
            mem.merge_events(&events)?;
        }
        Ok(mem)
    }

    pub fn summary(&self, since_ms: Option<i64>) -> Result<ListenSummary> {
        self.merged_view()?.summary(since_ms)
    }

    pub fn top(
        &self,
        kind: &str,
        limit: i64,
        since_ms: Option<i64>,
    ) -> Result<Vec<TopListenItem>> {
        self.merged_view()?.top(kind, limit, since_ms)
    }

    pub fn recent(&self, limit: i64, since_ms: Option<i64>) -> Result<Vec<ListenEvent>> {
        self.merged_view()?.recent(limit, since_ms)
    }

    pub fn daily(&self, since_ms: Option<i64>) -> Result<Vec<DailyListen>> {
        self.merged_view()?.daily(since_ms)
    }

    pub fn hour_hist(&self, since_ms: Option<i64>) -> Result<Vec<i64>> {
        self.merged_view()?.hour_hist(since_ms)
    }

    /// 年度报告聚合（双库合并去重后计算）。
    pub fn annual(
        &self,
        since_ms: i64,
        until_ms: i64,
        track_limit: i64,
        artist_limit: i64,
        album_limit: i64,
    ) -> Result<AnnualReport> {
        self.merged_view()?.annual(
            since_ms,
            until_ms,
            track_limit,
            artist_limit,
            album_limit,
        )
    }

    /// 有听歌记录的年份列表（双库合并）。
    pub fn years(&self) -> Result<Vec<ListenYear>> {
        self.merged_view()?.years()
    }

    /// 任一库已有该事件即视为重复（导入去重）。
    pub fn has_event(&self, started_at: i64, path: &str, play_ms: i64) -> Result<bool> {
        for db in self.stores() {
            if db.has_event(started_at, path, play_ms)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// 合并导入事件 → 写入目标库；与预览同口径：任一库已有即跳过。
    /// 返回 (新增, 跳过重复)。
    pub fn merge_events(&self, events: &[ListenEvent]) -> Result<(i64, i64)> {
        let mut skipped = 0i64;
        let mut fresh = Vec::with_capacity(events.len());
        for e in events {
            if self.has_event(e.started_at, &e.path, e.play_ms)? {
                skipped += 1;
            } else {
                fresh.push(e.clone());
            }
        }
        let (added, skipped_writer) = self.writer().merge_events(&fresh)?;
        Ok((added, skipped + skipped_writer))
    }

    /// 测试专用：直接指定两个库（避免 `open` 写真实 data_root）。
    #[cfg(test)]
    fn from_parts(app: ListenDb, library: Option<ListenDb>) -> Self {
        Self { app, library }
    }
}

fn map_event(r: &rusqlite::Row<'_>) -> rusqlite::Result<ListenEvent> {
    Ok(ListenEvent {
        id: r.get(0)?,
        started_at: r.get(1)?,
        ended_at: r.get(2)?,
        play_ms: r.get(3)?,
        track_duration_ms: r.get(4)?,
        path: r.get(5)?,
        title: r.get(6)?,
        artist: r.get(7)?,
        album: r.get(8)?,
        album_artist: r.get(9)?,
        year: r.get(10)?,
        track_no: r.get(11)?,
        mb_recording_mbid: r.get(12)?,
        catalog_id: r.get(13)?,
        source: r.get(14)?,
        end_reason: r.get(15)?,
    })
}

fn table_exists(conn: &Connection, table: &str) -> Result<bool> {
    let found = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1",
            [table],
            |_| Ok(()),
        )
        .optional()?;
    Ok(found.is_some())
}

/// 正在累计的一次听歌。
#[derive(Debug, Clone)]
pub struct PendingPlay {
    pub path: String,
    pub started_at_ms: u64,
    pub ended_at_ms: u64,
    pub play_ms: u64,
    pub track_duration_ms: u64,
    pub meta: MetaSnapshot,
    pub source: String,
    last_wall_ms: u64,
    last_position_ms: u64,
    /// 已落库行 id（听满阈值后写入；None = 还在内存）
    event_id: Option<i64>,
    /// 上次落库时的 play_ms
    persisted_ms: u64,
}

/// 内存中的听歌计时器：切歌/退出收口；播放中每 15s 刷库一次（抗强杀）。
pub struct ListenTracker {
    pending: Option<PendingPlay>,
}

impl Default for ListenTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl ListenTracker {
    pub fn new() -> Self {
        Self { pending: None }
    }

    /// 结束当前 pending（若未达阈值则静默丢弃）。
    pub fn finish_current(&mut self, reason: EndReason, db: Option<&ListenDb>) {
        if self.pending.is_none() {
            return;
        }
        self.finalize(reason, db);
    }

    /// 当前 pending 路径（切歌前预解析元数据用，避免持锁做文件 I/O）。
    pub fn pending_path(&self) -> Option<&str> {
        self.pending.as_ref().map(|p| p.path.as_str())
    }

    /// 观察一次播放器快照：累计时长 / 切歌落库 / 开新 pending。
    /// `meta` 仅在开新 pending 时使用（调用方应在外侧解析好，勿在持锁时读文件）。
    pub fn observe(
        &mut self,
        snap: &PlayerSnapshot,
        db: Option<&ListenDb>,
        meta: Option<MetaSnapshot>,
    ) {
        let now = now_unix_ms();
        let path = snap.track.as_ref().map(|t| t.path.clone());

        let mut same_track = false;
        let track_changed = match self.pending.as_mut() {
            Some(p) => {
                let same = path.as_deref() == Some(p.path.as_str());
                if same {
                    if snap.status == PlayStatus::Playing {
                        let wall = now.saturating_sub(p.last_wall_ms);
                        let pos = snap.position_ms;
                        let pos_delta = pos.saturating_sub(p.last_position_ms);
                        // 正常轮询：认 wall（seek 前跳不会虚增）。
                        // 间隙过大（托盘节流/卡顿）：认 position，休眠时 position 不涨则不虚增。
                        let delta = if wall >= THROTTLE_GAP_MS {
                            pos_delta.min(wall)
                        } else {
                            wall.min(MAX_TICK_DELTA_MS)
                        };
                        p.play_ms += delta;
                        p.last_position_ms = pos;
                    } else {
                        p.last_position_ms = snap.position_ms;
                    }
                    p.last_wall_ms = now;
                    p.ended_at_ms = now;
                    if snap.duration_ms > 0 {
                        p.track_duration_ms = snap.duration_ms;
                    }
                    same_track = true;
                    false
                } else {
                    true
                }
            }
            None => false,
        };
        if same_track {
            // 听满阈值后定期落库：进程被杀最多丢 FLUSH_EVERY_MS
            self.persist_live(db);
            return;
        }
        if track_changed {
            self.finalize(EndReason::Skip, db);
        }

        if let Some(t) = snap.track.as_ref() {
            let meta = meta.unwrap_or_else(|| MetaSnapshot {
                title: t.title.clone(),
                ..Default::default()
            });
            let dur = if snap.duration_ms > 0 {
                snap.duration_ms
            } else {
                t.duration_ms
            };
            self.pending = Some(PendingPlay {
                path: t.path.clone(),
                started_at_ms: now,
                ended_at_ms: now,
                play_ms: 0,
                track_duration_ms: dur,
                meta,
                source: "player".into(),
                last_wall_ms: now,
                last_position_ms: snap.position_ms,
                event_id: None,
                persisted_ms: 0,
            });
        }
    }

    /// 听满阈值后：首次插入，之后每 FLUSH_EVERY_MS 刷一次（抗强杀）。
    /// 占位 end_reason = interrupted；finalize 收口时改成真实原因。
    fn persist_live(&mut self, db: Option<&ListenDb>) {
        let Some(db) = db else { return };
        let Some(p) = self.pending.as_mut() else {
            return;
        };
        if p.play_ms < MIN_PLAY_MS {
            return;
        }
        let due = match p.event_id {
            None => true,
            Some(_) => p.play_ms.saturating_sub(p.persisted_ms) >= FLUSH_EVERY_MS,
        };
        if !due {
            return;
        }
        match p.event_id {
            None => match db.insert_event(p, EndReason::Interrupted) {
                Ok(id) => {
                    p.event_id = Some(id);
                    p.persisted_ms = p.play_ms;
                }
                Err(e) => eprintln!("[AxMusic] 听歌记录写入失败: {e}"),
            },
            Some(id) => {
                if let Err(e) = db.update_event(id, p, EndReason::Interrupted) {
                    eprintln!("[AxMusic] 听歌记录刷新失败: {e}");
                } else {
                    p.persisted_ms = p.play_ms;
                }
            }
        }
    }

    fn finalize(&mut self, reason: EndReason, db: Option<&ListenDb>) {
        let Some(mut p) = self.pending.take() else {
            return;
        };
        p.ended_at_ms = now_unix_ms().max(p.started_at_ms);
        let Some(db) = db else {
            return;
        };
        // 已有落库行：收口更新真实原因；否则达阈值才插入
        if let Some(id) = p.event_id {
            if let Err(e) = db.update_event(id, &p, reason) {
                eprintln!("[AxMusic] 听歌记录收口失败: {e}");
            }
            return;
        }
        if !ListenDb::counts_as_play(&p) {
            return;
        }
        if let Err(e) = db.insert_event(&p, reason) {
            eprintln!("[AxMusic] 听歌记录写入失败: {e}");
        }
    }
}

/// 从库表或音频标签解析元数据快照（可能做文件 I/O，**调用方勿持 listen 锁**）。
pub(crate) fn resolve_meta(path: &str, title_hint: &str, lib: Option<&LibraryDb>) -> MetaSnapshot {
    if let Some(db) = lib {
        if let Ok(Some(row)) = db.get_track_by_path(path) {
            return MetaSnapshot {
                title: non_empty(row.title, title_hint),
                artist: row.artist,
                album: row.album,
                album_artist: row.album_artist,
                year: row.year,
                track_no: row.track_no,
                mb_recording_mbid: row.mb_recording_mbid,
                catalog_id: row.catalog_id,
            };
        }
    }
    // 库外 / 未入库：读标签一次（仅切歌时）
    if let Ok(row) = crate::scanner::read_track(Path::new(path)) {
        return MetaSnapshot {
            title: non_empty(row.title, title_hint),
            artist: row.artist,
            album: row.album,
            album_artist: row.album_artist,
            year: row.year,
            track_no: row.track_no,
            mb_recording_mbid: row.mb_recording_mbid,
            catalog_id: None,
        };
    }
    MetaSnapshot {
        title: title_hint.to_string(),
        ..Default::default()
    }
}

fn non_empty(v: String, fallback: &str) -> String {
    if v.trim().is_empty() {
        fallback.to_string()
    } else {
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pending(play_ms: u64, duration_ms: u64) -> PendingPlay {
        PendingPlay {
            path: "x.flac".into(),
            started_at_ms: 0,
            ended_at_ms: play_ms,
            play_ms,
            track_duration_ms: duration_ms,
            meta: MetaSnapshot::default(),
            source: "player".into(),
            last_wall_ms: 0,
            last_position_ms: 0,
            event_id: None,
            persisted_ms: 0,
        }
    }

    #[test]
    fn threshold_twenty_seconds() {
        assert!(!ListenDb::counts_as_play(&pending(19_000, 180_000)));
        assert!(ListenDb::counts_as_play(&pending(20_000, 180_000)));
        // 长曲同样只要 20s
        assert!(ListenDb::counts_as_play(&pending(21_000, 600_000)));
        // 短于 20s 不记
        assert!(!ListenDb::counts_as_play(&pending(5_000, 8_000)));
        assert!(ListenDb::counts_as_play(&pending(20_000, 8_000)));
    }

    /// 回归：since 参数位（?1 / ?2）与 query 参数个数必须对齐
    #[test]
    fn queries_bind_since_correctly() {
        let db = ListenDb::open_in_memory().unwrap();
        let mut p = pending(30_000, 180_000);
        p.meta.title = "t".into();
        p.meta.artist = "a".into();
        let id = db.insert_event(&p, EndReason::Natural).unwrap();
        assert!(id > 0);
        for since in [None, Some(0i64), Some(i64::MAX)] {
            db.summary(since).unwrap();
            db.top("track", 5, since).unwrap();
            db.top("artist", 5, since).unwrap();
            db.recent(5, since).unwrap();
            db.hour_hist(since).unwrap();
            db.daily(since).unwrap();
        }
    }

    /// 双库汇总：两边同键事件只计一次；写入只进 writer
    #[test]
    fn hub_merges_and_dedups_across_stores() {
        let app = ListenDb::open_in_memory().unwrap();
        let lib_db = ListenDb::open_in_memory().unwrap();

        let mut p1 = pending(100_000, 180_000);
        p1.path = r"D:\a.flac".into();
        p1.meta.title = "a".into();
        p1.meta.artist = "x".into();
        app.insert_event(&p1, EndReason::Natural).unwrap();
        // 同键重复
        lib_db.insert_event(&p1, EndReason::Natural).unwrap();
        // 另一条只在库内
        let mut p2 = pending(200_000, 180_000);
        p2.path = r"D:\b.flac".into();
        p2.meta.title = "b".into();
        p2.meta.artist = "y".into();
        lib_db.insert_event(&p2, EndReason::Natural).unwrap();

        let hub = ListenHub::from_parts(app, Some(lib_db));
        let s = hub.summary(None).unwrap();
        assert_eq!(s.total_plays, 2, "同键去重后应为 2 条");
        assert_eq!(s.unique_tracks, 2);
    }

    fn listen_event(path: &str, started_at: i64, title: &str) -> ListenEvent {
        ListenEvent {
            id: 0,
            started_at,
            ended_at: started_at + 100_000,
            play_ms: 100_000,
            track_duration_ms: 180_000,
            path: path.into(),
            title: title.into(),
            artist: "art".into(),
            album: String::new(),
            album_artist: String::new(),
            year: String::new(),
            track_no: None,
            mb_recording_mbid: String::new(),
            catalog_id: None,
            source: "import".into(),
            end_reason: "natural".into(),
        }
    }

    /// 导入合并与预览同口径：任一库已有即跳过；只把新事件写进 writer
    #[test]
    fn hub_merge_skips_events_in_either_store() {
        let app = ListenDb::open_in_memory().unwrap();
        let lib = ListenDb::open_in_memory().unwrap();

        // A：只在 app（data_root）
        let a = listen_event(r"D:\a.flac", 1_000, "a");
        app.merge_events(&[a.clone()]).unwrap();

        // B：只在 library
        let b = listen_event(r"D:\b.flac", 2_000, "b");
        lib.merge_events(&[b.clone()]).unwrap();

        // D：两边都有
        let d = listen_event(r"D:\d.flac", 4_000, "d");
        app.merge_events(&[d.clone()]).unwrap();
        lib.merge_events(&[d.clone()]).unwrap();

        let hub = ListenHub::from_parts(app, Some(lib));

        // C：新事件。导入源把 A/B/C/D 都带来
        let c = listen_event(r"D:\c.flac", 3_000, "c");
        let (added, skipped) = hub
            .merge_events(&[a.clone(), b.clone(), c.clone(), d.clone()])
            .unwrap();
        assert_eq!(added, 1, "只有 C 是新的");
        assert_eq!(skipped, 3, "A/B/D 任一库已有即跳过");

        // 关键回归：A 在 app 里，不能被拷进 writer
        assert!(
            !hub.writer().has_event(a.started_at, &a.path, a.play_ms).unwrap(),
            "只在 data_root 的事件不应写入库内 writer"
        );
        assert!(
            hub.has_event(a.started_at, &a.path, a.play_ms).unwrap(),
            "汇总侧仍能看到 A"
        );
        assert!(hub.writer().has_event(c.started_at, &c.path, c.play_ms).unwrap());
        assert_eq!(hub.summary(None).unwrap().total_plays, 4);
        // 再导一遍应全跳过
        let (added2, skipped2) = hub
            .merge_events(&[a.clone(), b.clone(), c.clone(), d.clone()])
            .unwrap();
        assert_eq!(added2, 0);
        assert_eq!(skipped2, 4);
    }

    /// 简繁重复条目在统计口径里归为一条，展示用简体名
    #[test]
    fn top_merges_trad_and_simplified() {
        let db = ListenDb::open_in_memory().unwrap();
        let mut p1 = pending(30_000, 180_000);
        p1.path = r"D:\a.flac".into();
        p1.meta.title = "愛在西元前".into();
        p1.meta.artist = "周杰倫".into();
        db.insert_event(&p1, EndReason::Natural).unwrap();
        let mut p2 = pending(40_000, 180_000);
        p2.path = r"D:\b.flac".into();
        p2.meta.title = "爱在西元前".into();
        p2.meta.artist = "周杰伦".into();
        db.insert_event(&p2, EndReason::Natural).unwrap();

        let top = db.top("artist", 5, None).unwrap();
        assert_eq!(top.len(), 1, "简繁应归为同一条: {top:?}");
        assert_eq!(top[0].plays, 2);
        assert_eq!(top[0].artist, "周杰伦", "展示用简体名");
        assert_eq!(db.summary(None).unwrap().unique_artists, 1);

        // 曲目榜同理（无 mbid 时按 title|artist 归组）
        let tracks = db.top("track", 5, None).unwrap();
        assert_eq!(tracks.len(), 1, "{tracks:?}");
        assert_eq!(tracks[0].title, "爱在西元前");
        assert_eq!(db.summary(None).unwrap().unique_tracks, 1);
    }

    /// 记录合并：快照繁→简，幂等
    #[test]
    fn simplify_meta_rewrites_trad_snapshots() {
        let db = ListenDb::open_in_memory().unwrap();
        let mut p = pending(30_000, 180_000);
        p.path = r"D:\a.flac".into();
        p.meta.title = "愛在西元前".into();
        p.meta.artist = "周杰倫".into();
        p.meta.album = "葉惠美".into();
        p.meta.album_artist = "周杰倫".into();
        db.insert_event(&p, EndReason::Natural).unwrap();
        // 简体记录无需改写
        let mut q = pending(60_000, 180_000);
        q.path = r"D:\b.flac".into();
        q.meta.title = "晴天".into();
        q.meta.artist = "周杰伦".into();
        db.insert_event(&q, EndReason::Natural).unwrap();

        assert_eq!(db.simplify_meta().unwrap(), 1);
        assert_eq!(db.simplify_meta().unwrap(), 0, "幂等：第二次零改写");

        let rows = db.load_all().unwrap();
        assert_eq!(rows.len(), 2);
        let a = rows.iter().find(|e| e.path.contains("a.flac")).unwrap();
        assert_eq!(a.title, "爱在西元前");
        assert_eq!(a.artist, "周杰伦");
        assert_eq!(a.album, "叶惠美");
        assert_eq!(a.album_artist, "周杰伦");
    }

    /// 启动/切换库自动合并：两库快照都转简体
    #[test]
    fn hub_simplifies_both_stores() {
        let app = ListenDb::open_in_memory().unwrap();
        let lib = ListenDb::open_in_memory().unwrap();
        let mut p = pending(30_000, 180_000);
        p.path = r"D:\a.flac".into();
        p.meta.title = "愛在西元前".into();
        p.meta.artist = "周杰倫".into();
        app.insert_event(&p, EndReason::Natural).unwrap();
        let mut p2 = pending(30_000, 180_000);
        p2.started_at_ms = 1_000;
        p2.path = r"D:\a.flac".into();
        p2.meta.title = "愛在西元前".into();
        p2.meta.artist = "周杰倫".into();
        lib.insert_event(&p2, EndReason::Natural).unwrap();

        let hub = ListenHub::from_parts(app, Some(lib));
        assert_eq!(hub.simplify_meta_all(), 2);
        let top = hub.top("artist", 5, None).unwrap();
        assert_eq!(top.len(), 1);
        assert_eq!(top[0].artist, "周杰伦");
        assert_eq!(top[0].plays, 2);
    }

    /// 代表路径优先取组内仍存活的文件（快照路径被改名/挪动失效时封面不丢）
    #[test]
    fn top_rep_path_prefers_existing_file() {
        let dir = std::env::temp_dir().join(format!("axmusic-listen-rep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let live = dir.join("live.flac");
        std::fs::write(&live, b"x").unwrap();
        // 不存在，且字典序更大（纯 MAX(path) 会选它）
        let gone = dir.join("zz-gone.flac");

        let db = ListenDb::open_in_memory().unwrap();
        let mut old = pending(30_000, 180_000);
        old.path = gone.to_string_lossy().into();
        old.meta.artist = "周杰伦".into();
        db.insert_event(&old, EndReason::Natural).unwrap();
        let mut new = pending(40_000, 180_000);
        new.path = live.to_string_lossy().into();
        new.meta.artist = "周杰伦".into();
        db.insert_event(&new, EndReason::Natural).unwrap();

        let top = db.top("artist", 5, None).unwrap();
        assert_eq!(top.len(), 1);
        assert_eq!(top[0].path, live.to_string_lossy().to_string());

        // 组内路径全失效：保留原值，由上层用库内重匹配兜底
        let missing = dir.join("zz-missing.flac");
        let db2 = ListenDb::open_in_memory().unwrap();
        let mut p = pending(30_000, 180_000);
        p.path = missing.to_string_lossy().into();
        p.meta.artist = "周杰伦".into();
        db2.insert_event(&p, EndReason::Natural).unwrap();
        let top2 = db2.top("artist", 5, None).unwrap();
        assert_eq!(top2[0].path, missing.to_string_lossy().to_string());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 年度报告只统计 [since, until) 区间；首尾曲按时间取边界内记录
    #[test]
    fn annual_respects_half_open_range() {
        let db = ListenDb::open_in_memory().unwrap();
        let events = [
            ("a", 999_000i64, "2001", 100_000u64),
            ("b", 1_000_000, "2004", 100_000),
            ("c", 1_999_999, "1999", 100_000),
            ("d", 2_000_000, "2020", 100_000),
        ];
        for (title, started, year, play_ms) in events {
            let mut p = pending(play_ms, 180_000);
            p.path = format!(r"D:\{title}.flac");
            p.started_at_ms = started as u64;
            p.ended_at_ms = started as u64 + play_ms;
            p.meta.title = title.into();
            p.meta.artist = "art".into();
            p.meta.album = "alb".into();
            p.meta.year = year.into();
            db.insert_event(&p, EndReason::Natural).unwrap();
        }

        let r = db.annual(1_000_000, 2_000_000, 5, 5, 3).unwrap();
        assert_eq!(r.summary.total_plays, 2, "边界：含下界、不含上界");
        assert_eq!(r.top_tracks.len(), 2);
        assert_eq!(r.top_albums.len(), 1);
        assert_eq!(r.top_albums[0].plays, 2);
        assert_eq!(r.first_event.as_ref().unwrap().title, "b");
        assert_eq!(r.last_event.as_ref().unwrap().title, "c");
        assert_eq!(r.new_tracks, 2, "a 首次听在区间外、d 不在区间内");
        assert_eq!(r.hour_hist.len(), 24);
        assert_eq!(r.daily.iter().map(|d| d.plays).sum::<i64>(), 2);
        // 年代：b=2000 年代、c=1990 年代各一笔
        let decades: Vec<(i64, i64)> = r.decades.iter().map(|d| (d.decade, d.plays)).collect();
        assert_eq!(decades, vec![(1990, 1), (2000, 1)]);

        // since 早于全部：全部 4 条；until 早于全部：0 条
        assert_eq!(db.annual(0, i64::MAX, 5, 5, 3).unwrap().summary.total_plays, 4);
        assert_eq!(db.annual(0, 1, 5, 5, 3).unwrap().summary.total_plays, 0);
    }

    /// 年份列表：当前年出现在第一位（按年降序）
    #[test]
    fn years_lists_years_with_plays() {
        let db = ListenDb::open_in_memory().unwrap();
        let mut p = pending(30_000, 180_000);
        p.started_at_ms = now_unix_ms();
        p.ended_at_ms = p.started_at_ms + 30_000;
        p.meta.title = "t".into();
        db.insert_event(&p, EndReason::Natural).unwrap();

        let expected: i32 = db
            .conn
            .query_row(
                "SELECT CAST(strftime('%Y', 'now', 'localtime') AS INTEGER)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let years = db.years().unwrap();
        assert_eq!(years[0].year, expected);
        assert_eq!(years[0].plays, 1);
    }

    /// 年度报告双库合并：两库同键事件只计一次
    #[test]
    fn hub_annual_merges_stores() {
        let app = ListenDb::open_in_memory().unwrap();
        let lib = ListenDb::open_in_memory().unwrap();
        let mut p = pending(30_000, 180_000);
        p.started_at_ms = 1_000_000;
        p.ended_at_ms = 1_030_000;
        p.path = r"D:\a.flac".into();
        p.meta.title = "a".into();
        p.meta.artist = "x".into();
        app.insert_event(&p, EndReason::Natural).unwrap();
        lib.insert_event(&p, EndReason::Natural).unwrap();

        let hub = ListenHub::from_parts(app, Some(lib));
        let r = hub.annual(0, 2_000_000, 5, 5, 3).unwrap();
        assert_eq!(r.summary.total_plays, 1);
        assert_eq!(hub.years().unwrap().len(), 1);
    }
}
