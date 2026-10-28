//! 归档状态检查与规范化 + 库根杂项扫描。
//!
//! 歌曲规范：`<库根>/archived/{artist}[/{年份} - {专辑}]/{artist} - {title}{version}.{ext}`
//! （专辑层为歌手级可选开关；缺年份时不建专辑层，直接放歌手目录）
//! 歌词规范：`<库根>/lrc/{artist} - {title}{version}.lrc`（version 与音频一致）
//! 库根白名单外的直接子项视为杂项，整理进 `Unarchived/`。
//!
//! 详见 docs/歌曲归档.md。

use std::path::{Path, PathBuf};

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};

use crate::library::TrackRow;
use crate::paths;
use crate::scanner::{self, AUDIO_EXTS};

/// 一项归档问题
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchiveIssue {
    /// "song_location" | "song_name" | "song_strip_version" | "lyrics_location" | "lyrics_name"
    pub kind: String,
    /// 中文描述
    pub message: String,
    /// 当前路径（不存在为空串）
    pub current: String,
    /// 期望路径
    pub expected: String,
    /// true = 可选建议（如去除末尾版本括号），不影响规范判定
    pub optional: bool,
}

/// 单曲归档状态
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchiveStatus {
    pub ok: bool,
    pub issues: Vec<ArchiveIssue>,
}

/// 单曲整理结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NormalizeResult {
    /// 整理后的音频路径
    pub song_path: String,
    /// 整理后的歌词路径（无外挂歌词为 None）
    pub lrc_path: Option<String>,
    pub message: String,
}

// ── 命名 ───────────────────────────────────────────────────────────

/// 从文件主名末尾提取版本括号，如 `晴天(Live)` → `(Live)`。
/// 只认末尾一层 `(...)`；空括号或嵌套括号不提取。
pub fn extract_version_suffix(stem: &str) -> Option<String> {
    let t = stem.trim_end();
    let rest = t.strip_suffix(')')?;
    let open = rest.rfind('(')?;
    let inner = &rest[open + 1..];
    if inner.is_empty() || inner.contains(['(', ')']) {
        return None;
    }
    Some(format!("({inner})"))
}

fn norm_artist(artist: &str) -> String {
    let a = artist.trim();
    if a.is_empty() {
        "Unknown Artist".into()
    } else {
        scanner::sanitize_segment(a)
    }
}

fn norm_title(title: &str, fallback_stem: &str) -> String {
    let t = title.trim();
    if t.is_empty() {
        if fallback_stem.trim().is_empty() {
            "Unknown".into()
        } else {
            scanner::sanitize_segment(fallback_stem)
        }
    } else {
        scanner::sanitize_segment(t)
    }
}

fn file_ext(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default()
}

/// Windows 路径比较（忽略大小写）。
fn path_eq(a: &Path, b: &Path) -> bool {
    a.to_string_lossy()
        .eq_ignore_ascii_case(&b.to_string_lossy())
}

/// 标签歌名本身已以该版本括号结尾（忽略 ASCII 大小写）。
/// 用 `get` 切片避免 UTF-8 非字符边界 panic。
fn title_ends_with_version(title: &str, version: &str) -> bool {
    let t = title.trim_end();
    t.get(t.len().saturating_sub(version.len())..)
        .map(|tail| tail.eq_ignore_ascii_case(version))
        .unwrap_or(false)
}

/// 定出版本说明：标签歌名已带同一括号时不重复追加
/// （否则 `歌(国语)` 标签 + `歌(国语).flac` 的期望名会变 `歌(国语)(国语).flac`）。
fn resolve_version(title: &str, version: Option<String>) -> Option<String> {
    version.filter(|v| !title_ends_with_version(title, v))
}

/// 期望文件主名（不含扩展名）：`{artist} - {title}{version}`
pub fn expected_stem(artist: &str, title: &str, version: Option<&str>) -> String {
    let v = version.unwrap_or("");
    format!("{} - {}{}", norm_artist(artist), norm_title(title, ""), v)
}

/// 期望歌曲文件名：`{artist} - {title}{version}.{ext}`
pub fn expected_song_filename(
    artist: &str,
    title: &str,
    version: Option<&str>,
    ext: &str,
) -> String {
    let ext = if ext.is_empty() {
        "bin".to_string()
    } else {
        ext.to_ascii_lowercase()
    };
    format!("{}.{}", expected_stem(artist, title, version), ext)
}

/// 专辑子文件夹名：`{年份} - {专辑}`；年份为空返回 None（缺年份时不建专辑层），
/// 专辑为空回退 `Unknown Album`。整段过 `sanitize_segment`。
fn album_dir_name(year: &str, album: &str) -> Option<String> {
    let year = year.trim();
    if year.is_empty() {
        return None;
    }
    let album = album.trim();
    let album = if album.is_empty() { "Unknown Album" } else { album };
    Some(scanner::sanitize_segment(&format!("{year} - {album}")))
}

/// 歌曲目标目录：`archived/{artist}/`，按专辑归档且年份非空时再进一层 `{年份} - {专辑}/`。
fn expected_song_dir(
    library_root: &Path,
    artist: &str,
    by_album: bool,
    year: &str,
    album: &str,
) -> PathBuf {
    let dir = paths::library_archived_dir(library_root).join(norm_artist(artist));
    if !by_album {
        return dir;
    }
    match album_dir_name(year, album) {
        Some(name) => dir.join(name),
        None => dir,
    }
}

/// 期望歌曲路径：`<库根>/archived/{artist}[/{年份} - {专辑}]/{artist} - {title}{version}.{ext}`
/// version 取自当前音频文件名末尾括号；是否多专辑层看歌手级设置（TrackRow 有效值）。
pub fn expected_song_path(library_root: &Path, track: &TrackRow) -> PathBuf {
    let audio = Path::new(&track.path);
    let stem = audio
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let version = extract_version_suffix(&stem);
    let title = title_with_fallback(track, &stem, version.as_deref());
    let version = resolve_version(&title, version);
    let name = expected_song_filename(&track.artist, &title, version.as_deref(), &file_ext(audio));
    expected_song_dir(
        library_root,
        &track.artist,
        track.archive_by_album,
        &track.year,
        &track.album,
    )
    .join(name)
}

/// 由歌手/歌名/源文件推期望歌曲路径（纳入库管理等无完整 TrackRow 的场景）。
pub fn expected_song_path_from(
    library_root: &Path,
    artist: &str,
    title: &str,
    src: &Path,
) -> PathBuf {
    let stem = src
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let version = extract_version_suffix(&stem);
    let title = if title.trim().is_empty() {
        let mut s = stem.as_str();
        if let Some(v) = version.as_deref() {
            if let Some(stripped) = s.strip_suffix(v) {
                s = stripped.trim_end();
            }
        }
        s.to_string()
    } else {
        title.to_string()
    };
    let version = resolve_version(&title, version);
    let name = expected_song_filename(artist, &title, version.as_deref(), &file_ext(src));
    expected_song_dir(library_root, artist, false, "", "").join(name)
}

/// 期望歌词路径：`<库根>/lrc/{artist} - {title}{version}.lrc`
pub fn expected_lrc_path(library_root: &Path, track: &TrackRow) -> PathBuf {
    let audio = Path::new(&track.path);
    let stem = audio
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let version = extract_version_suffix(&stem);
    let title = title_with_fallback(track, &stem, version.as_deref());
    let version = resolve_version(&title, version);
    let name = format!(
        "{}.lrc",
        expected_stem(&track.artist, &title, version.as_deref())
    );
    paths::library_lrc_dir(library_root).join(name)
}

/// 标题空时用原主名（去掉版本括号）回退。
fn title_with_fallback(track: &TrackRow, stem: &str, version: Option<&str>) -> String {
    if !track.title.trim().is_empty() {
        return track.title.clone();
    }
    let mut s = stem;
    if let Some(v) = version {
        if let Some(stripped) = s.strip_suffix(v) {
            s = stripped.trim_end();
        }
    }
    s.to_string()
}

// ── 检查 ───────────────────────────────────────────────────────────

/// 找到当前外挂歌词实际位置：规范化命名 → stem 命名 → 音频旁 sidecar → 音频旁规范化名。
fn find_current_lrc(library_root: &Path, track: &TrackRow) -> Option<PathBuf> {
    let audio_path = Path::new(&track.path);
    let normalized = expected_lrc_path(library_root, track);
    if normalized.is_file() {
        return Some(normalized);
    }
    let stem = audio_path.file_stem().unwrap_or_default();
    let mut name = stem.to_os_string();
    name.push(".lrc");
    let stem_path = paths::library_lrc_dir(library_root).join(&name);
    if stem_path.is_file() {
        return Some(stem_path);
    }
    let sidecar = audio_path.with_extension("lrc");
    if sidecar.is_file() {
        return Some(sidecar);
    }
    // 音频旁规范化名（命名整理后、尚未进 lrc/ 时）
    if let (Some(parent), Some(fname)) = (audio_path.parent(), normalized.file_name()) {
        let beside = parent.join(fname);
        if beside.is_file() {
            return Some(beside);
        }
    }
    None
}

/// 挪/改名音频时，把旁边的同主名 `.lrc` 一起带走（保持 sidecar 关系）。
/// 不把歌词送进 lrc/，避免「修歌曲」顺手修掉歌词归档意见。
fn move_sidecar_with_audio(src_audio: &Path, dest_audio: &Path) {
    let src_lrc = src_audio.with_extension("lrc");
    if !src_lrc.is_file() {
        return;
    }
    let dest_lrc = dest_audio.with_extension("lrc");
    if path_eq(&src_lrc, &dest_lrc) || dest_lrc.exists() {
        return;
    }
    if let Some(dir) = dest_lrc.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::rename(&src_lrc, &dest_lrc);
}

/// 可选建议：文件名末尾版本括号在标签歌名中不存在时，建议去除
/// （如标签歌名「陪你度过漫长岁月」+ 文件 `…陪你度过漫长岁月(国语).flac`）。
/// 保留括号同样是合法命名，故仅为建议、不影响规范判定。
fn strip_version_suggestion(track: &TrackRow, current: &Path) -> Option<ArchiveIssue> {
    let stem = current.file_stem()?.to_string_lossy().to_string();
    let version = extract_version_suffix(&stem)?;
    let title = title_with_fallback(track, &stem, Some(&version));
    if title_ends_with_version(&title, &version) {
        return None; // 括号来自标签歌名本身，不是多余的
    }
    let name = expected_song_filename(&track.artist, &title, None, &file_ext(current));
    // 动作为就地改名，期望路径用当前目录（位置规范与否由 song_location 独立负责）
    let expected = current.parent()?.join(name);
    Some(ArchiveIssue {
        kind: "song_strip_version".into(),
        message: format!("可去除末尾版本括号 {version}"),
        current: current.to_string_lossy().into(),
        expected: expected.to_string_lossy().into(),
        optional: true,
    })
}

// ── 繁体检查/替换 ──────────────────────────────────────────────────

/// 繁体检查/替换的标签字段：TrackRow 字段名 → 中文标签。
const TRAD_FIELDS: [(&str, &str); 6] = [
    ("title", "曲名"),
    ("artist", "歌手"),
    ("album", "专辑"),
    ("album_artist", "专辑艺人"),
    ("year", "年份"),
    ("release_type", "专辑类型"),
];

fn track_field<'a>(track: &'a TrackRow, field: &str) -> &'a str {
    match field {
        "title" => &track.title,
        "artist" => &track.artist,
        "album" => &track.album,
        "album_artist" => &track.album_artist,
        "year" => &track.year,
        "release_type" => &track.release_type,
        _ => "",
    }
}

/// 当前音频文件名（路径优先，缺省退回 tracks.filename）。
fn current_filename(track: &TrackRow) -> String {
    Path::new(&track.path)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| track.filename.clone())
}

/// 一处繁体（中文标签、当前原文、简体结果）。
type TradPart = (String, String, String);

fn trad_part(label: &str, value: &str) -> Option<TradPart> {
    let hans = crate::text_norm::to_hans(value);
    if hans == value {
        return None;
    }
    Some((
        label.to_string(),
        format!("{label}：{value}"),
        format!("{label}：{hans}"),
    ))
}

/// 繁体提示：文件名 + 文本字段含繁体/异体字时报一条（可选建议，不影响规范判定）。
/// 与 catalog 关联无关，未关联曲目也查。
fn traditional_issue(track: &TrackRow) -> Option<ArchiveIssue> {
    let parts: Vec<TradPart> = std::iter::once(trad_part("文件名", &current_filename(track)))
        .chain(
            TRAD_FIELDS
                .iter()
                .map(|(field, label)| trad_part(label, track_field(track, field))),
        )
        .flatten()
        .collect();
    if parts.is_empty() {
        return None;
    }
    let labels: Vec<&str> = parts.iter().map(|(l, _, _)| l.as_str()).collect();
    Some(ArchiveIssue {
        kind: "trad_chars".into(),
        message: format!("含繁体字符（{}）", labels.join("、")),
        current: parts.iter().map(|(_, c, _)| c.clone()).collect::<Vec<_>>().join("；"),
        expected: parts.iter().map(|(_, _, e)| e.clone()).collect::<Vec<_>>().join("；"),
        optional: true,
    })
}

/// 含繁体的非空标签字段 → 简体替换计划（写文件标签用）。
fn trad_field_changes(track: &TrackRow) -> Vec<crate::scraper::FieldChange> {
    TRAD_FIELDS
        .iter()
        .filter_map(|(field, _)| {
            let cur = track_field(track, field);
            let hans = crate::text_norm::to_hans(cur);
            if cur.trim().is_empty() || hans == cur {
                return None;
            }
            Some(crate::scraper::FieldChange {
                field: (*field).into(),
                old: cur.into(),
                new: hans,
            })
        })
        .collect()
}

/// 检查单曲归档状态（歌曲文件 + 外挂歌词 + 繁体提示）。
/// **归档要求仅已关联 catalog 的曲目**；未关联不报位置/命名问题（前端提示先刮削）。
/// 繁体提示（`trad_chars`）与缺年份提示（`missing_year`）与关联无关，未关联也查。
/// 歌词仅在有外挂歌词时查。
pub fn check_track(library_root: &Path, track: &TrackRow) -> ArchiveStatus {
    let mut issues = vec![];
    // 繁体提示：文件名 + 文本字段，任意曲目都查
    if let Some(issue) = traditional_issue(track) {
        issues.push(issue);
    }
    // 歌手按专辑归档但缺年份：不建专辑层、直接放歌手目录，提示补年份（可选，不影响规范判定）
    if track.archive_by_album && track.year.trim().is_empty() {
        issues.push(ArchiveIssue {
            kind: "missing_year".into(),
            message: "缺少年份信息，归档时直接放在歌手目录；建议先补年份".into(),
            current: String::new(),
            expected: String::new(),
            optional: true,
        });
    }
    if track.catalog_id.is_none() {
        return ArchiveStatus {
            ok: issues.iter().all(|i| i.optional),
            issues,
        };
    }

    // ── 歌曲文件 ──
    let expected = expected_song_path(library_root, track);
    let current = Path::new(&track.path);
    if !current.is_file() {
        issues.push(ArchiveIssue {
            kind: "song_location".into(),
            message: "歌曲文件丢失".into(),
            current: track.path.clone(),
            expected: expected.to_string_lossy().into(),
            optional: false,
        });
    } else {
        let expected_parent = expected.parent();
        let current_parent = current.parent();
        let in_place = match (current_parent, expected_parent) {
            (Some(c), Some(e)) => path_eq(c, e),
            _ => false,
        };
        if !in_place {
            issues.push(ArchiveIssue {
                kind: "song_location".into(),
                message: "歌曲不在归档目录".into(),
                current: current.to_string_lossy().into(),
                expected: expected.to_string_lossy().into(),
                optional: false,
            });
        }

        let expected_name = expected.file_name().unwrap_or_default();
        let current_name = current.file_name().unwrap_or_default();
        let name_ok = current_name
            .to_string_lossy()
            .eq_ignore_ascii_case(&expected_name.to_string_lossy());
        if !name_ok {
            issues.push(ArchiveIssue {
                kind: "song_name".into(),
                message: "歌曲命名不规范".into(),
                current: current.to_string_lossy().into(),
                expected: expected.to_string_lossy().into(),
                optional: false,
            });
        } else if let Some(suggestion) = strip_version_suggestion(track, current) {
            issues.push(suggestion);
        }
    }

    // ── 歌词 ──（能找到就查；has_lrc 滞后时也按磁盘实况报）
    let expected_lrc = expected_lrc_path(library_root, track);
    match find_current_lrc(library_root, track) {
        Some(current) => {
            let lrc_dir = paths::library_lrc_dir(library_root);
            let in_lrc_dir = current.parent().map(|p| p == lrc_dir).unwrap_or(false);
            if !in_lrc_dir {
                issues.push(ArchiveIssue {
                    kind: "lyrics_location".into(),
                    message: "歌词不在库 lrc/ 目录".into(),
                    current: current.to_string_lossy().into(),
                    expected: expected_lrc.to_string_lossy().into(),
                    optional: false,
                });
            }
            let expected_name = expected_lrc.file_name().unwrap_or_default();
            let current_name = current.file_name().unwrap_or_default();
            if current_name != expected_name {
                issues.push(ArchiveIssue {
                    kind: "lyrics_name".into(),
                    message: "歌词命名不规范".into(),
                    current: current.to_string_lossy().into(),
                    expected: expected_lrc.to_string_lossy().into(),
                    optional: false,
                });
            }
        }
        None => {
            if track.has_lrc {
                issues.push(ArchiveIssue {
                    kind: "lyrics_location".into(),
                    message: "外挂歌词文件丢失".into(),
                    current: String::new(),
                    expected: expected_lrc.to_string_lossy().into(),
                    optional: false,
                });
            }
        }
    }

    ArchiveStatus {
        ok: issues.iter().all(|i| i.optional),
        issues,
    }
}

// ── 规范化 ─────────────────────────────────────────────────────────

/// 单条归档意见的整理结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IssueFixResult {
    pub message: String,
    /// 歌曲路径若变化
    pub song_path: Option<String>,
    /// 歌词路径若变化
    pub lrc_path: Option<String>,
}

fn move_file(src: &Path, dest: &Path) -> Result<()> {
    if path_eq(src, dest) {
        return Ok(());
    }
    if dest.exists() {
        return Err(anyhow!(
            "目标已存在，请改名或改版本说明后重试: {}",
            dest.display()
        ));
    }
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::rename(src, dest).map_err(|e| anyhow!("移动失败 {}: {e}", src.display()))?;
    Ok(())
}

/// 规范化单曲：先歌词后歌曲，返回整理后路径。
/// 目标已存在则整项失败，不覆盖。
pub fn normalize_track(library_root: &Path, track: &TrackRow) -> Result<NormalizeResult> {
    let audio_src = PathBuf::from(&track.path);
    if !audio_src.is_file() {
        return Err(anyhow!("歌曲文件不存在: {}", track.path));
    }

    let song_dest = expected_song_path(library_root, track);
    let lrc_dest = expected_lrc_path(library_root, track);
    let current_lrc = if track.has_lrc {
        find_current_lrc(library_root, track)
    } else {
        None
    };

    // 预检目标冲突（歌词目标 / 歌曲目标），避免半途失败
    if let Some(cur) = current_lrc.as_ref() {
        if !path_eq(cur, &lrc_dest) && lrc_dest.exists() {
            return Err(anyhow!(
                "歌词目标已存在，请改名或改版本说明后重试: {}",
                lrc_dest.display()
            ));
        }
    }
    if !path_eq(&audio_src, &song_dest) && song_dest.exists() {
        return Err(anyhow!(
            "目标已存在，请改名或改版本说明后重试: {}",
            song_dest.display()
        ));
    }

    // 1) 歌词（依赖旧音频路径找 sidecar，必须先做）
    let mut lrc_out = None;
    if let Some(cur) = current_lrc {
        if !path_eq(&cur, &lrc_dest) {
            move_file(&cur, &lrc_dest)?;
            lrc_out = Some(lrc_dest.clone());
        } else {
            lrc_out = Some(cur);
        }
    }

    // 2) 歌曲
    let mut song_moved = false;
    if !path_eq(&audio_src, &song_dest) {
        move_file(&audio_src, &song_dest)?;
        // 若歌词仍是 sidecar，跟到新位置（规范化歌词已在步骤 1 挪走时不会进这里）
        move_sidecar_with_audio(&audio_src, &song_dest);
        song_moved = true;
    }

    let message = if song_moved && lrc_out.is_some() {
        format!("歌曲已整理到 {}", song_dest.display())
    } else if song_moved {
        format!("歌曲已整理到 {}", song_dest.display())
    } else if lrc_out.is_some() {
        "歌词已整理".to_string()
    } else {
        "已规范".to_string()
    };

    Ok(NormalizeResult {
        song_path: song_dest.to_string_lossy().into(),
        lrc_path: lrc_out.map(|p| p.to_string_lossy().into()),
        message,
    })
}

/// 只修一条归档意见（kind: song_location | song_name | song_strip_version | lyrics_location | lyrics_name | trad_chars）。
/// 位置类：挪到目标目录、**保留当前文件名**；命名类：就地改成期望名；
/// song_strip_version：就地改成无版本括号的期望名；
/// trad_chars：含繁体的标签字段写回简体，文件名/歌词名就地转简体（目录不动）。
pub fn normalize_issue(
    library_root: &Path,
    track: &TrackRow,
    kind: &str,
) -> Result<IssueFixResult> {
    match kind {
        "song_strip_version" => {
            let src = PathBuf::from(&track.path);
            if !src.is_file() {
                return Err(anyhow!("歌曲文件不存在: {}", track.path));
            }
            let stem = src
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .ok_or_else(|| anyhow!("无法读取文件名"))?;
            let version = extract_version_suffix(&stem)
                .ok_or_else(|| anyhow!("文件名没有末尾版本括号，无需去除"))?;
            let title = title_with_fallback(track, &stem, Some(&version));
            let name = expected_song_filename(&track.artist, &title, None, &file_ext(&src));
            let dest = src
                .parent()
                .ok_or_else(|| anyhow!("无法解析当前目录"))?
                .join(name);
            move_file(&src, &dest)?;
            // sidecar 歌词跟走（歌名对齐新主名；lrc/ 里的不受影响）
            move_sidecar_with_audio(&src, &dest);
            Ok(IssueFixResult {
                message: format!("已去除版本括号，重命名为 {}", dest.display()),
                song_path: Some(dest.to_string_lossy().into()),
                lrc_path: None,
            })
        }
        "song_location" | "song_name" => {
            let src = PathBuf::from(&track.path);
            if !src.is_file() {
                return Err(anyhow!("歌曲文件不存在: {}", track.path));
            }
            let expected = expected_song_path(library_root, track);
            let dest = if kind == "song_location" {
                // 只改目录，文件名暂不动
                let name = src
                    .file_name()
                    .ok_or_else(|| anyhow!("无法读取文件名"))?;
                expected
                    .parent()
                    .ok_or_else(|| anyhow!("无法解析目标目录"))?
                    .join(name)
            } else {
                // 只改文件名，目录暂不动
                let name = expected
                    .file_name()
                    .ok_or_else(|| anyhow!("无法解析目标文件名"))?;
                src.parent()
                    .ok_or_else(|| anyhow!("无法解析当前目录"))?
                    .join(name)
            };
            move_file(&src, &dest)?;
            // sidecar 歌词跟着走，避免 has_lrc 丢失导致歌词意见被“假修复”
            move_sidecar_with_audio(&src, &dest);
            Ok(IssueFixResult {
                message: if kind == "song_location" {
                    format!("已移到 {}", dest.display())
                } else {
                    format!("已重命名为 {}", dest.display())
                },
                song_path: Some(dest.to_string_lossy().into()),
                lrc_path: None,
            })
        }
        "lyrics_location" | "lyrics_name" => {
            let Some(src) = find_current_lrc(library_root, track) else {
                return Err(anyhow!("找不到外挂歌词文件"));
            };
            let expected = expected_lrc_path(library_root, track);
            let dest = if kind == "lyrics_location" {
                let name = src
                    .file_name()
                    .ok_or_else(|| anyhow!("无法读取歌词文件名"))?;
                paths::library_lrc_dir(library_root).join(name)
            } else {
                let name = expected
                    .file_name()
                    .ok_or_else(|| anyhow!("无法解析目标歌词名"))?;
                src.parent()
                    .ok_or_else(|| anyhow!("无法解析当前目录"))?
                    .join(name)
            };
            move_file(&src, &dest)?;
            Ok(IssueFixResult {
                message: if kind == "lyrics_location" {
                    format!("歌词已移到 {}", dest.display())
                } else {
                    format!("歌词已重命名为 {}", dest.display())
                },
                song_path: None,
                lrc_path: Some(dest.to_string_lossy().into()),
            })
        }
        "trad_chars" => {
            let src = PathBuf::from(&track.path);
            if !src.is_file() {
                return Err(anyhow!("歌曲文件不存在: {}", track.path));
            }
            // 1) 标签字段：含繁体的非空字段写回简体（只写有变化的字段）
            let changes = trad_field_changes(track);

            // 2) 目标名：文件名/歌词名就地转简体，目录不动
            let dir = src
                .parent()
                .ok_or_else(|| anyhow!("无法解析当前目录"))?;
            let name = src
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .ok_or_else(|| anyhow!("无法读取文件名"))?;
            let new_name = crate::text_norm::to_hans(&name);
            let rename_song = new_name != name;
            let song_dest = dir.join(&new_name);

            let lrc_before = find_current_lrc(library_root, track);
            let lrc_dest: Option<PathBuf> = lrc_before.as_ref().and_then(|p| {
                let n = p.file_name()?.to_string_lossy().to_string();
                let nn = crate::text_norm::to_hans(&n);
                if nn == n {
                    None
                } else {
                    Some(p.parent()?.join(nn))
                }
            });

            // 预检目标冲突，避免标签写完/改到一半失败
            if rename_song && song_dest.exists() {
                return Err(anyhow!(
                    "目标已存在，请手动处理后重试: {}",
                    song_dest.display()
                ));
            }
            if let Some(dest) = &lrc_dest {
                if dest.exists() {
                    return Err(anyhow!(
                        "歌词目标已存在，请手动处理后重试: {}",
                        dest.display()
                    ));
                }
            }

            // 3) 写标签
            if !changes.is_empty() {
                crate::tagger::write_track(&src, &changes, None, "", "")
                    .map_err(|e| anyhow!("写入简体标签失败: {e}"))?;
            }

            // 4) 歌词改名（先于歌曲，避免 sidecar 跟走逻辑重复处理）
            let mut lrc_out = None;
            if let (Some(before), Some(dest)) = (lrc_before.as_ref(), lrc_dest.as_ref()) {
                move_file(before, dest)?;
                lrc_out = Some(dest.clone());
            }

            // 5) 歌曲就地改名；sidecar 歌词跟走
            let mut song_out = None;
            if rename_song {
                move_file(&src, &song_dest)?;
                move_sidecar_with_audio(&src, &song_dest);
                song_out = Some(song_dest.clone());
            }

            let message = match (!changes.is_empty(), rename_song) {
                (true, true) => format!("字段与文件名已替换为简体（{new_name}）"),
                (true, false) => "标签字段已替换为简体".to_string(),
                (false, true) => format!("文件名已替换为简体（{new_name}）"),
                (false, false) => "已是简体，无需替换".to_string(),
            };
            Ok(IssueFixResult {
                message,
                song_path: song_out.map(|p| p.to_string_lossy().into()),
                lrc_path: lrc_out.map(|p| p.to_string_lossy().into()),
            })
        }
        other => Err(anyhow!("未知归档意见类型: {other}")),
    }
}

// ── 库根杂项扫描 ───────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryRootItem {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    /// "audio" | "lyrics" | "other_file" | "other_dir"
    pub kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryRootScan {
    pub ok: bool,
    pub items: Vec<LibraryRootItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrganizeResult {
    pub moved: Vec<String>,
    pub failed: Vec<String>,
}

fn is_whitelisted_name(name: &str) -> bool {
    if paths::LIBRARY_ROOT_DIRS
        .iter()
        .any(|d| d.eq_ignore_ascii_case(name))
    {
        return true;
    }
    if paths::LIBRARY_ROOT_FILES
        .iter()
        .any(|f| f.eq_ignore_ascii_case(name))
    {
        return true;
    }
    // 同目录临时文件 `.xxx.axtmp-*` 忽略
    if name.starts_with('.') && name.contains(".axtmp-") {
        return true;
    }
    false
}

fn classify_item(path: &Path, is_dir: bool) -> String {
    if is_dir {
        return "other_dir".into();
    }
    let ext = file_ext(path);
    if AUDIO_EXTS.contains(&ext.as_str()) {
        "audio".into()
    } else if ext == "lrc" {
        "lyrics".into()
    } else {
        "other_file".into()
    }
}

/// 扫描库根直接子项，列出白名单外杂项。
pub fn scan_library_root(library_root: &Path) -> Result<LibraryRootScan> {
    let mut items = Vec::new();
    let rd = std::fs::read_dir(library_root)
        .map_err(|e| anyhow!("无法读取库根目录: {e}"))?;
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if is_whitelisted_name(&name) {
            continue;
        }
        let path = entry.path();
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        items.push(LibraryRootItem {
            kind: classify_item(&path, is_dir),
            name,
            path: path.to_string_lossy().into(),
            is_dir,
        });
    }
    items.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    Ok(LibraryRootScan {
        ok: items.is_empty(),
        items,
    })
}

/// 把库根杂项全部挪进 `Unarchived/`。重名项保留并记入 failed。
pub fn organize_library_root(library_root: &Path) -> Result<OrganizeResult> {
    let scan = scan_library_root(library_root)?;
    let dest_dir = paths::library_unarchived_dir(library_root);
    std::fs::create_dir_all(&dest_dir)?;

    let mut moved = Vec::new();
    let mut failed = Vec::new();
    for item in &scan.items {
        let src = PathBuf::from(&item.path);
        let dest = dest_dir.join(&item.name);
        if dest.exists() {
            failed.push(format!("{}（重名）", item.name));
            continue;
        }
        match std::fs::rename(&src, &dest) {
            Ok(()) => moved.push(item.name.clone()),
            Err(e) => failed.push(format!("{}（{e}）", item.name)),
        }
    }
    Ok(OrganizeResult { moved, failed })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track_at(path: &Path, title: &str, artist: &str) -> TrackRow {
        TrackRow {
            id: 1,
            path: path.to_string_lossy().into(),
            filename: path
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default(),
            title: title.into(),
            artist: artist.into(),
            album: String::new(),
            album_artist: artist.into(),
            year: String::new(),
            track_no: None,
            disc_no: None,
            duration_ms: 1000,
            format: "flac".into(),
            sample_rate: None,
            bit_rate: None,
            has_cover: false,
            has_lyrics: false,
            has_lrc: false,
            has_year: false,
            has_mb_id: false,
            tag_status: "ok".into(),
            missing: String::new(),
            release_type: String::new(),
            mb_recording_mbid: String::new(),
            mb_release_mbid: String::new(),
            catalog_id: Some(1),
            mtime: 0,
            file_size: 1,
            catalog_title: None,
            catalog_artist: None,
            catalog_album: None,
            catalog_year: None,
            catalog_track_no: None,
            archive_by_album: false,
        }
    }

    fn fresh_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("axmusic-arch-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn version_suffix_extract() {
        assert_eq!(extract_version_suffix("晴天(Live)"), Some("(Live)".into()));
        assert_eq!(
            extract_version_suffix("晴天 (2011 Remaster)"),
            Some("(2011 Remaster)".into())
        );
        assert_eq!(extract_version_suffix("晴天"), None);
        assert_eq!(extract_version_suffix("晴天()"), None);
        assert_eq!(extract_version_suffix("晴天(a(b))"), None);
    }

    #[test]
    fn expected_names() {
        assert_eq!(
            expected_song_filename("周杰伦", "晴天", Some("(Live)"), "flac"),
            "周杰伦 - 晴天(Live).flac"
        );
        assert_eq!(
            expected_song_filename("周杰伦", "晴天", None, "MP3"),
            "周杰伦 - 晴天.mp3"
        );
        assert_eq!(expected_stem("", "", None), "Unknown Artist - Unknown");
    }

    #[test]
    fn album_dir_name_fallbacks_and_sanitize() {
        assert_eq!(album_dir_name("2003", "叶惠美").as_deref(), Some("2003 - 叶惠美"));
        assert_eq!(album_dir_name("", "叶惠美"), None);
        assert_eq!(
            album_dir_name("2003", "").as_deref(),
            Some("2003 - Unknown Album")
        );
        assert_eq!(
            album_dir_name("2003", "a/b:c").as_deref(),
            Some("2003 - a_b_c")
        );
    }

    #[test]
    fn missing_year_stays_in_artist_dir() {
        let dir = fresh_dir("album-no-year");
        let artist_dir = dir.join("archived").join("周杰伦");
        std::fs::create_dir_all(&artist_dir).unwrap();
        let audio = artist_dir.join("周杰伦 - 晴天.flac");
        std::fs::write(&audio, b"a").unwrap();

        let mut track = track_at(&audio, "晴天", "周杰伦");
        track.album = "叶惠美".into();
        track.archive_by_album = true; // year 为空

        // 缺年份：不建 `Unknown Year - 叶惠美` 层，直接放歌手目录
        let expected = expected_song_path(&dir, &track);
        assert!(path_eq(&expected, &audio), "{}", expected.display());
        let status = check_track(&dir, &track);
        assert!(
            !status.issues.iter().any(|i| i.kind == "song_location"),
            "缺年份直接放歌手目录应算规范: {:?}",
            status.issues
        );
        let issue = status
            .issues
            .iter()
            .find(|i| i.kind == "missing_year")
            .expect("应提示缺少年份信息");
        assert!(issue.optional, "缺年份是提示，不影响规范判定: {issue:?}");
        assert!(status.ok, "仅缺年份提示时仍算规范: {:?}", status.issues);

        // 当前在专辑目录里 → 报位置不规范，整理后回到歌手目录
        let album_dir = artist_dir.join("Unknown Year - 叶惠美");
        std::fs::create_dir_all(&album_dir).unwrap();
        let moved = album_dir.join("周杰伦 - 晴天.flac");
        std::fs::rename(&audio, &moved).unwrap();
        track.path = moved.to_string_lossy().into();
        let status = check_track(&dir, &track);
        assert!(
            status.issues.iter().any(|i| i.kind == "song_location"),
            "在专辑目录里应报位置不规范: {:?}",
            status.issues
        );
        let fixed = normalize_issue(&dir, &track, "song_location").unwrap();
        let back = fixed.song_path.unwrap();
        assert!(path_eq(Path::new(&back), &audio), "{back}");
        assert!(audio.is_file());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn album_layer_path_check_and_move() {
        use std::ffi::OsStr;

        let dir = fresh_dir("album-layer");
        let artist_dir = dir.join("archived").join("周杰伦");
        std::fs::create_dir_all(&artist_dir).unwrap();
        let audio = artist_dir.join("周杰伦 - 晴天.flac");
        std::fs::write(&audio, b"a").unwrap();

        let mut track = track_at(&audio, "晴天", "周杰伦");
        track.album = "叶惠美".into();
        track.year = "2003".into();

        // 默认不按专辑：当前就是规范路径
        let flat = expected_song_path(&dir, &track);
        assert!(path_eq(&flat, &audio));
        let status = check_track(&dir, &track);
        assert!(
            !status.issues.iter().any(|i| i.kind == "song_location"),
            "{:?}",
            status.issues
        );

        // 打开开关：期望多一层 `年份 - 专辑`
        track.archive_by_album = true;
        let expected = expected_song_path(&dir, &track);
        assert_eq!(
            expected.parent().and_then(|p| p.file_name()),
            Some(OsStr::new("2003 - 叶惠美"))
        );
        assert_eq!(
            expected.file_name(),
            Some(OsStr::new("周杰伦 - 晴天.flac"))
        );
        let status = check_track(&dir, &track);
        let issue = status
            .issues
            .iter()
            .find(|i| i.kind == "song_location")
            .expect("应报位置不规范");
        assert!(issue.expected.contains("2003 - 叶惠美"), "{}", issue.expected);

        // 整理位置：挪进专辑目录，文件名不动
        let fixed = normalize_issue(&dir, &track, "song_location").unwrap();
        let new_path = fixed.song_path.unwrap();
        assert!(Path::new(&new_path).is_file());
        assert_eq!(
            Path::new(&new_path).parent().and_then(|p| p.file_name()),
            Some(OsStr::new("2003 - 叶惠美"))
        );
        track.path = new_path;
        let after = check_track(&dir, &track);
        assert!(
            !after.issues.iter().any(|i| i.kind == "song_location"),
            "{:?}",
            after.issues
        );

        // 关掉开关：报告位置不规范，能挪回歌手目录
        track.archive_by_album = false;
        assert!(check_track(&dir, &track)
            .issues
            .iter()
            .any(|i| i.kind == "song_location"));
        let fixed = normalize_issue(&dir, &track, "song_location").unwrap();
        let back = fixed.song_path.unwrap();
        assert!(path_eq(Path::new(&back), &audio));
        assert!(Path::new(&back).is_file());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn root_whitelist() {
        assert!(is_whitelisted_name("archived"));
        assert!(is_whitelisted_name("Unarchived"));
        assert!(is_whitelisted_name("data"));
        assert!(is_whitelisted_name("axmusic.db-wal"));
        assert!(is_whitelisted_name("axmusic.db-shm"));
        assert!(is_whitelisted_name("axmusic.db-journal"));
        assert!(is_whitelisted_name(".x.axtmp-1-2-3"));
        assert!(!is_whitelisted_name("晴天.flac"));
        assert!(!is_whitelisted_name("misc"));
    }

    #[test]
    fn song_location_fix_keeps_lyrics_issue() {
        let dir = std::env::temp_dir().join(format!("axmusic-arch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Unarchived")).unwrap();
        std::fs::create_dir_all(dir.join("lrc")).unwrap();
        std::fs::create_dir_all(dir.join("archived")).unwrap();

        let audio = dir.join("Unarchived").join("foo.flac");
        let lrc = dir.join("Unarchived").join("foo.lrc");
        std::fs::write(&audio, b"a").unwrap();
        std::fs::write(&lrc, b"[00:00.00]hi").unwrap();

        let mut track = TrackRow {
            id: 1,
            path: audio.to_string_lossy().into(),
            filename: "foo.flac".into(),
            title: "晴天".into(),
            artist: "周杰伦".into(),
            album: "叶惠美".into(),
            album_artist: "周杰伦".into(),
            year: "2003".into(),
            track_no: Some(1),
            disc_no: None,
            duration_ms: 1000,
            format: "flac".into(),
            sample_rate: None,
            bit_rate: None,
            has_cover: false,
            has_lyrics: false,
            has_lrc: true,
            has_year: true,
            has_mb_id: false,
            tag_status: "partial".into(),
            missing: String::new(),
            release_type: String::new(),
            mb_recording_mbid: String::new(),
            mb_release_mbid: String::new(),
            catalog_id: Some(1),
            mtime: 0,
            file_size: 1,
            catalog_title: None,
            catalog_artist: None,
            catalog_album: None,
            catalog_year: None,
            catalog_track_no: None,
            archive_by_album: false,
        };

        let before = check_track(&dir, &track);
        assert!(before.issues.iter().any(|i| i.kind == "song_location"));
        assert!(before.issues.iter().any(|i| i.kind == "lyrics_location"));

        // 只修歌曲位置
        let fixed = normalize_issue(&dir, &track, "song_location").unwrap();
        let new_song = fixed.song_path.unwrap();
        track.path = new_song.clone();
        track.filename = "foo.flac".into();
        // sidecar 应跟到新目录，歌词意见仍在
        assert!(Path::new(&new_song).with_extension("lrc").is_file());
        let after = check_track(&dir, &track);
        assert!(
            !after.issues.iter().any(|i| i.kind == "song_location"),
            "歌曲位置应已修复: {:?}",
            after.issues
        );
        assert!(
            after.issues.iter().any(|i| i.kind == "lyrics_location"),
            "歌词位置不应被顺手修掉: {:?}",
            after.issues
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn title_version_overlap() {
        assert!(title_ends_with_version("陪你度过漫长岁月(国语)", "(国语)"));
        assert!(title_ends_with_version("Song (live)", "(Live)"));
        assert!(!title_ends_with_version("陪你度过漫长岁月", "(国语)"));
        // UTF-8 边界：末尾字节数落在多字节字符中间时不 panic、不匹配
        assert!(!title_ends_with_version("歌", "(Live)"));
        assert!(!title_ends_with_version("abc", "(国语)"));
    }

    #[test]
    fn strip_version_suggested_when_tag_has_no_parens() {
        let dir = fresh_dir("sv-suggest");
        let artist_dir = dir.join("archived").join("陈奕迅");
        std::fs::create_dir_all(&artist_dir).unwrap();
        let audio = artist_dir.join("陈奕迅 - 陪你度过漫长岁月(国语).flac");
        std::fs::write(&audio, b"a").unwrap();

        let track = track_at(&audio, "陪你度过漫长岁月", "陈奕迅");
        let status = check_track(&dir, &track);
        assert!(status.ok, "可选建议不影响规范判定: {:?}", status.issues);
        let opt: Vec<_> = status.issues.iter().filter(|i| i.optional).collect();
        assert_eq!(opt.len(), 1, "应恰有一条可选建议: {:?}", status.issues);
        assert_eq!(opt[0].kind, "song_strip_version");
        assert!(
            opt[0].expected.ends_with("陈奕迅 - 陪你度过漫长岁月.flac"),
            "期望为无括号名: {}",
            opt[0].expected
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn strip_version_not_suggested_when_tag_has_parens() {
        let dir = fresh_dir("sv-tagparens");
        let artist_dir = dir.join("archived").join("陈奕迅");
        std::fs::create_dir_all(&artist_dir).unwrap();
        let audio = artist_dir.join("陈奕迅 - 陪你度过漫长岁月(国语).flac");
        std::fs::write(&audio, b"a").unwrap();

        // 标签歌名自带 (国语)：括号是标签的一部分，期望名不应双重括号，也不报去括号
        let track = track_at(&audio, "陪你度过漫长岁月(国语)", "陈奕迅");
        let status = check_track(&dir, &track);
        assert!(
            status.issues.is_empty(),
            "标签自带括号应完全规范: {:?}",
            status.issues
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn strip_version_normalize_renames_and_moves_sidecar() {
        let dir = fresh_dir("sv-normalize");
        let artist_dir = dir.join("archived").join("陈奕迅");
        std::fs::create_dir_all(&artist_dir).unwrap();
        let audio = artist_dir.join("陈奕迅 - 陪你度过漫长岁月(国语).flac");
        std::fs::write(&audio, b"a").unwrap();
        let lrc = artist_dir.join("陈奕迅 - 陪你度过漫长岁月(国语).lrc");
        std::fs::write(&lrc, b"[00:00.00]hi").unwrap();

        let mut track = track_at(&audio, "陪你度过漫长岁月", "陈奕迅");
        let fixed = normalize_issue(&dir, &track, "song_strip_version").unwrap();
        let new_path = fixed.song_path.unwrap();
        assert!(new_path.ends_with("陈奕迅 - 陪你度过漫长岁月.flac"));
        assert!(Path::new(&new_path).is_file());
        assert!(!audio.exists());
        // sidecar 跟走并改主名
        assert!(artist_dir.join("陈奕迅 - 陪你度过漫长岁月.lrc").is_file());
        assert!(!lrc.exists());

        // 改名后不再报可选建议
        track.path = new_path;
        track.filename = "陈奕迅 - 陪你度过漫长岁月.flac".into();
        let status = check_track(&dir, &track);
        assert!(
            !status.issues.iter().any(|i| i.kind == "song_strip_version"),
            "去括号后建议应消失: {:?}",
            status.issues
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 最小合法 PCM WAV（8kHz 单声道 8bit 静音），供标签写回测试用
    fn make_wav(path: &Path) {
        let data_size = 1600u32;
        let mut v: Vec<u8> = Vec::new();
        v.extend_from_slice(b"RIFF");
        v.extend_from_slice(&(36 + data_size).to_le_bytes());
        v.extend_from_slice(b"WAVEfmt ");
        v.extend_from_slice(&16u32.to_le_bytes());
        v.extend_from_slice(&1u16.to_le_bytes()); // PCM
        v.extend_from_slice(&1u16.to_le_bytes()); // mono
        v.extend_from_slice(&8000u32.to_le_bytes());
        v.extend_from_slice(&8000u32.to_le_bytes()); // byte rate
        v.extend_from_slice(&1u16.to_le_bytes()); // block align
        v.extend_from_slice(&8u16.to_le_bytes()); // bits
        v.extend_from_slice(b"data");
        v.extend_from_slice(&data_size.to_le_bytes());
        v.extend(std::iter::repeat(0u8).take(data_size as usize));
        std::fs::write(path, v).unwrap();
    }

    #[test]
    fn trad_chars_reported_for_filename_and_fields() {
        let dir = fresh_dir("trad-issue");
        let artist_dir = dir.join("archived").join("周杰倫");
        std::fs::create_dir_all(&artist_dir).unwrap();
        let audio = artist_dir.join("周杰倫 - 愛在西元前.wav");
        make_wav(&audio);

        let mut track = track_at(&audio, "愛在西元前", "周杰倫");
        track.album_artist = "周杰倫".into();
        let status = check_track(&dir, &track);
        let trad = status
            .issues
            .iter()
            .find(|i| i.kind == "trad_chars")
            .expect("应报繁体提示");
        assert!(trad.optional, "繁体是提示，不影响规范判定: {trad:?}");
        assert!(status.ok, "仅有繁体提示时仍算规范: {:?}", status.issues);
        assert!(trad.message.contains("文件名"), "{}", trad.message);
        assert!(trad.message.contains("曲名"), "{}", trad.message);
        assert!(trad.message.contains("歌手"), "{}", trad.message);
        assert!(trad.current.contains("周杰倫 - 愛在西元前"), "{}", trad.current);
        assert!(trad.expected.contains("周杰伦 - 爱在西元前"), "{}", trad.expected);

        // 全简体不报
        let clean = fresh_dir("trad-clean");
        let clean_dir = clean.join("archived").join("周杰伦");
        std::fs::create_dir_all(&clean_dir).unwrap();
        let audio2 = clean_dir.join("周杰伦 - 爱在西元前.wav");
        make_wav(&audio2);
        let track2 = track_at(&audio2, "爱在西元前", "周杰伦");
        let status2 = check_track(&clean, &track2);
        assert!(
            !status2.issues.iter().any(|i| i.kind == "trad_chars"),
            "简体不应报繁体: {:?}",
            status2.issues
        );

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&clean);
    }

    #[test]
    fn trad_chars_fix_rewrites_tags_and_renames() {
        let dir = fresh_dir("trad-fix");
        let artist_dir = dir.join("archived").join("周杰倫");
        std::fs::create_dir_all(&artist_dir).unwrap();
        let audio = artist_dir.join("周杰倫 - 愛在西元前.wav");
        make_wav(&audio);
        let lrc = artist_dir.join("周杰倫 - 愛在西元前.lrc");
        std::fs::write(&lrc, b"[00:00.00]hi").unwrap();

        let mut track = track_at(&audio, "愛在西元前", "周杰倫");
        track.album_artist = "周杰倫".into();

        let fixed = normalize_issue(&dir, &track, "trad_chars").unwrap();
        let new_path = fixed.song_path.expect("文件名应转简体改名");
        assert!(
            new_path.ends_with("周杰伦 - 爱在西元前.wav"),
            "改名结果: {new_path}"
        );
        assert!(Path::new(&new_path).is_file());
        assert!(!audio.exists());
        // 歌词跟走并转简体
        assert!(artist_dir.join("周杰伦 - 爱在西元前.lrc").is_file());
        assert!(!lrc.exists());

        // 标签已写回简体
        let row = crate::scanner::read_track(Path::new(&new_path)).unwrap();
        assert_eq!(row.title, "爱在西元前");
        assert_eq!(row.artist, "周杰伦");
        assert_eq!(row.album_artist, "周杰伦");

        // 修后不再报繁体提示
        track.path = new_path;
        track.filename = "周杰伦 - 爱在西元前.wav".into();
        track.title = "爱在西元前".into();
        track.artist = "周杰伦".into();
        track.album_artist = "周杰伦".into();
        let status = check_track(&dir, &track);
        assert!(
            !status.issues.iter().any(|i| i.kind == "trad_chars"),
            "替换后不应再报繁体: {:?}",
            status.issues
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn trad_field_changes_only_touch_trad_fields() {
        let dir = fresh_dir("trad-plan");
        let track = track_at(Path::new(&dir.join("a.wav")), "愛在西元前", "周杰伦");
        let changes = trad_field_changes(&track);
        assert_eq!(changes.len(), 1, "{changes:?}");
        assert_eq!(changes[0].field, "title");
        assert_eq!(changes[0].new, "爱在西元前");

        // 全简体：没有待写字段
        let clean = track_at(Path::new(&dir.join("b.wav")), "爱在西元前", "周杰伦");
        assert!(trad_field_changes(&clean).is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
