//! Lyrics aggregation: LRCLIB + 网易云 + QQ音乐.
//! Each source searches independently; the command layer fans out and streams
//! results to the frontend as each source returns (lyrics://results events).
//!
//! Candidate ids are source-prefixed: "lrclib:123" / "netease:456" / "qq:xxx".
//! Default delivery stays sidecar `.lrc`.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};

use crate::paths;

pub mod lrclib;
pub mod netease;
pub mod qqmusic;

pub const SOURCE_LRCLIB: &str = "lrclib";
pub const SOURCE_NETEASE: &str = "netease";
pub const SOURCE_QQ: &str = "qq";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LyricsCandidate {
    /// source-prefixed id, e.g. "lrclib:3394906"
    pub id: String,
    pub source: String,
    pub track_name: String,
    pub artist_name: String,
    pub album_name: String,
    /// seconds (0 = unknown)
    pub duration: f64,
    pub has_synced: bool,
    pub has_plain: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LyricsContent {
    /// synced LRC text (with [mm:ss.xx] timestamps), if any
    pub synced: Option<String>,
    /// plain text fallback
    pub plain: Option<String>,
    /// 翻译歌词（LRC），如果源提供
    pub translation: Option<String>,
}

/// Shared blocking client（App UA，进程级复用连接池）。
pub(crate) fn http_client() -> &'static reqwest::blocking::Client {
    crate::scraper::http_client()
}

/// Minimal percent-encoding for query params.
pub(crate) fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push_str("%20"),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// Dispatch fetch by source-prefixed candidate id.
pub fn fetch(id: &str) -> Result<LyricsContent> {
    let (source, rest) = id
        .split_once(':')
        .ok_or_else(|| anyhow!("候选 id 缺少来源前缀: {id}"))?;
    match source {
        SOURCE_LRCLIB => lrclib::fetch(rest),
        SOURCE_NETEASE => netease::fetch(rest),
        SOURCE_QQ => qqmusic::fetch(rest),
        other => Err(anyhow!("未知歌词来源: {other}")),
    }
}

/// Pick the text to persist: synced LRC preferred, plain fallback.
pub fn best_text(c: &LyricsContent) -> Option<&str> {
    c.synced.as_deref().or(c.plain.as_deref())
}

// ── lrc 路径解析 ────────────────────────────────────────────────────
//
// 优先级：库内规范化命名 `{artist} - {title}.lrc` → 库内 stem 命名 `{stem}.lrc`
//       → 音频旁同名 .lrc
// 库外文件或未设置库目录时只走音频旁 sidecar。

/// 清洗文件名非法字符（Windows）
fn sanitize_filename(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| match c {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if (c as u32) < 0x20 => '_',
            c => c,
        })
        .collect();
    cleaned.trim_end_matches(['.', ' ']).to_string()
}

/// 规范化文件名：`{artist} - {title}.lrc`
pub fn normalized_lrc_filename(artist: &str, title: &str) -> String {
    format!("{} - {}.lrc", sanitize_filename(artist), sanitize_filename(title))
}

/// 音频旁 sidecar 路径（同目录同主名、扩展名 .lrc）
pub fn sidecar_lrc_path(audio_path: &Path) -> PathBuf {
    audio_path.with_extension("lrc")
}

/// 库内 stem 命名 lrc 路径：`<库根>/lrc/{音频文件主名}.lrc`
fn library_lrc_stem_path(library_root: &Path, audio_path: &Path) -> PathBuf {
    let mut name = audio_path.file_stem().unwrap_or_default().to_os_string();
    name.push(".lrc");
    paths::library_lrc_dir(library_root).join(name)
}

/// 库内规范化命名 lrc 路径：`<库根>/lrc/{artist} - {title}.lrc`
fn library_lrc_normalized_path(library_root: &Path, artist: &str, title: &str) -> PathBuf {
    paths::library_lrc_dir(library_root).join(normalized_lrc_filename(artist, title))
}

/// 解析写入目标：有库目录 → 库内规范化命名（有 artist/title）或 stem 命名；否则音频旁 sidecar。
/// 库内写入前自动创建 `lrc/` 目录。
fn lrc_write_path(audio_path: &Path, artist: Option<&str>, title: Option<&str>) -> PathBuf {
    if let Some(root) = paths::library_root() {
        let dest = match (artist, title) {
            (Some(a), Some(t)) if !a.is_empty() && !t.is_empty() => {
                library_lrc_normalized_path(&root, a, t)
            }
            _ => library_lrc_stem_path(&root, audio_path),
        };
        if let Some(dir) = dest.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        return dest;
    }
    sidecar_lrc_path(audio_path)
}

/// 解析读取路径：规范化命名 → stem 命名 → 音频旁 sidecar；都不存在返回 None。
fn lrc_read_path(audio_path: &Path, artist: Option<&str>, title: Option<&str>) -> Option<PathBuf> {
    if let Some(root) = paths::library_root() {
        // 规范化命名优先（整理后）
        if let (Some(a), Some(t)) = (artist, title) {
            if !a.is_empty() && !t.is_empty() {
                let p = library_lrc_normalized_path(&root, a, t);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
        // stem 命名
        let p = library_lrc_stem_path(&root, audio_path);
        if p.is_file() {
            return Some(p);
        }
    }
    // 音频旁 sidecar
    let sidecar = sidecar_lrc_path(audio_path);
    if sidecar.is_file() {
        return Some(sidecar);
    }
    None
}

/// 检查是否存在外挂歌词（任一位置即可）。
pub fn lrc_exists(audio_path: &Path, artist: Option<&str>, title: Option<&str>) -> bool {
    lrc_read_path(audio_path, artist, title).is_some()
}

/// Write sidecar .lrc（库内规范化/stem 命名优先）。Refuses to overwrite unless `overwrite`.
pub fn write_sidecar(
    audio_path: &Path,
    text: &str,
    overwrite: bool,
    artist: Option<&str>,
    title: Option<&str>,
) -> Result<PathBuf> {
    let dest = lrc_write_path(audio_path, artist, title);
    if dest.exists() && !overwrite {
        return Err(anyhow!("外挂歌词已存在: {}", dest.display()));
    }
    // 原子写：先写同目录临时文件再 rename，写入中途失败不会毁掉已有歌词
    paths::write_atomic(&dest, text.as_bytes())
        .with_context(|| format!("写入失败 {}", dest.display()))?;
    Ok(dest)
}

/// Read sidecar .lrc（规范化命名 → stem → 音频旁）。
pub fn read_sidecar(audio_path: &Path, artist: Option<&str>, title: Option<&str>) -> Result<String> {
    let p = lrc_read_path(audio_path, artist, title)
        .ok_or_else(|| anyhow!("外挂歌词不存在: {}", sidecar_lrc_path(audio_path).display()))?;
    // GBK/ANSI 的 .lrc 在中文 Windows 曲库里很常见：UTF-8 失败回退 GB18030，而不是报错
    paths::read_text_lossy(&p).with_context(|| format!("读取失败 {}", p.display()))
}

// ── embedded lyrics (via lofty) ────────────────────────────────────
//
// 写读契约（以库内车机可显示的《晴天》为基准，最保守形态）：
// - FLAC/Ogg/MP4 用 `LYRICS`（MP4 为 ©lyr）；MP3/ID3v2 必须用 USLT 帧
//   （lofty 的 `ItemKey::UnsyncLyrics`——`Lyrics` 键在 ID3v2 会被静默丢弃）
// - 文本统一 LF、去 BOM、时间戳归一为 `[mm:ss.xx]`（冒号/三位小数自动转换）
// - 同一文件只保留一个歌词项；写入前清掉 LYRICS/UNSYNCEDLYRICS 旧键

use lofty::file::TaggedFileExt;
use lofty::probe::Probe;
use lofty::tag::{ItemKey, Tag, TagType};

fn is_lyrics_key(key: ItemKey) -> bool {
    matches!(key, ItemKey::Lyrics | ItemKey::UnsyncLyrics)
}

/// 规范写入时使用的歌词键：ID3v2 用 USLT（UnsyncLyrics），其余格式用 LYRICS/©lyr。
fn canonical_lyrics_key(tag_type: TagType) -> ItemKey {
    match tag_type {
        TagType::Id3v2 => ItemKey::UnsyncLyrics,
        _ => ItemKey::Lyrics,
    }
}

/// 标签里的歌词原文（优先 LYRICS，其次 USLT/UNSYNCEDLYRICS；空串视为没有）。
pub(crate) fn tag_lyrics_text(tag: &Tag) -> Option<&str> {
    [ItemKey::Lyrics, ItemKey::UnsyncLyrics]
        .into_iter()
        .filter_map(|k| tag.get_string(k))
        .find(|s| !s.trim().is_empty())
}

/// 标签里现存的歌词项键（两项都可能出现，用于清除与规范判断）。
pub(crate) fn tag_lyrics_keys(tag: &Tag) -> Vec<ItemKey> {
    tag.items()
        .map(|i| i.key())
        .filter(|k| is_lyrics_key(*k))
        .collect()
}

/// 内嵌歌词现状：原文 + 是否已完全规范（键名规范、单一项、文本可直接给车机用）。
#[derive(Debug)]
pub struct EmbeddedLyrics {
    pub text: String,
    pub standard: bool,
}

/// 读取内嵌歌词并判定格式是否规范。
pub fn embedded_lyrics(audio_path: &Path) -> Result<Option<EmbeddedLyrics>> {
    let tagged = Probe::open(audio_path)?.read()?;
    let Some(tag) = tagged.primary_tag().or_else(|| tagged.first_tag()) else {
        return Ok(None);
    };
    let Some(text) = tag_lyrics_text(tag) else {
        return Ok(None);
    };
    let keys = tag_lyrics_keys(tag);
    let keys_ok = keys.len() == 1 && keys[0] == canonical_lyrics_key(tag.tag_type());
    Ok(Some(EmbeddedLyrics {
        standard: keys_ok && normalize_lrc(text) == text,
        text: text.to_string(),
    }))
}

/// Read embedded lyrics text (LYRICS / USLT / ©lyr) if present.
pub fn read_embedded(audio_path: &Path) -> Result<Option<String>> {
    let tagged = Probe::open(audio_path)?.read()?;
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag());
    Ok(tag.and_then(tag_lyrics_text).map(|s| s.to_string()))
}

// ── LRC 规范化 ─────────────────────────────────────────────────────

/// 识别行首（给定位置）的 `[mm:ss(.|:)ff]` 时间戳，返回（消耗字节数, 规范形式）。
/// 秒必须两位；小数 1-3 位，三位按四舍五入折到百分秒并进位。
fn parse_time_tag(s: &str) -> Option<(usize, String)> {
    let b = s.as_bytes();
    if b.first() != Some(&b'[') {
        return None;
    }
    let mut i = 1;
    let mm_start = i;
    while i < b.len() && b[i].is_ascii_digit() && i - mm_start < 2 {
        i += 1;
    }
    if i == mm_start || b.get(i) != Some(&b':') {
        return None;
    }
    let mm: u32 = s[mm_start..i].parse().ok()?;
    i += 1;
    let ss_start = i;
    while i < b.len() && b[i].is_ascii_digit() && i - ss_start < 2 {
        i += 1;
    }
    if i - ss_start != 2 {
        return None;
    }
    let mut ss: u32 = s[ss_start..i].parse().ok()?;
    if ss >= 60 {
        return None;
    }
    let mut cs: u32 = 0;
    if matches!(b.get(i), Some(b'.') | Some(b':')) {
        i += 1;
        let f_start = i;
        while i < b.len() && b[i].is_ascii_digit() && i - f_start < 3 {
            i += 1;
        }
        let n = i - f_start;
        if n == 0 {
            return None;
        }
        let f: u32 = s[f_start..i].parse().ok()?;
        cs = match n {
            1 => f * 10,
            2 => f,
            _ => (f + 5) / 10,
        };
    }
    if b.get(i) != Some(&b']') {
        return None;
    }
    i += 1;
    let mut mm = mm;
    if cs >= 100 {
        cs -= 100;
        ss += 1;
        if ss >= 60 {
            ss -= 60;
            mm += 1;
        }
    }
    Some((i, format!("[{mm:02}:{ss:02}.{cs:02}]")))
}

/// 把一行里所有可识别的时间戳替换为规范形式，其余原样保留。
fn canonicalize_timestamps(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(pos) = rest.find('[') {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos..];
        if let Some((used, canon)) = parse_time_tag(tail) {
            out.push_str(&canon);
            rest = &tail[used..];
        } else {
            out.push('[');
            rest = &tail[1..];
        }
    }
    out.push_str(rest);
    out
}

/// 规范化 LRC 文本：去 BOM、统一 LF、每行去行尾空白、时间戳归一为 `[mm:ss.xx]`、
/// 去文末空行。对已规范的文本幂等。
pub fn normalize_lrc(text: &str) -> String {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let unified = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::with_capacity(unified.len());
    for (idx, line) in unified.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        out.push_str(&canonicalize_timestamps(line.trim_end()));
    }
    out.trim_end().to_string()
}

/// 文本里是否含至少一个可识别的时间戳（判断纯文本/同步歌词）。
pub fn lrc_has_timestamps(text: &str) -> bool {
    text.lines().any(|line| {
        let mut rest = line;
        while let Some(pos) = rest.find('[') {
            if parse_time_tag(&rest[pos..]).is_some() {
                return true;
            }
            rest = &rest[pos + 1..];
        }
        false
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_lrc_unifies_endings_and_timestamps() {
        let raw = "\u{feff}[ti:晴天]\r\n[ar:周杰伦]\r[00:00.40]晴天 - 周杰伦 \r\n\
                   [00:12.345]词\r\n[00:59.999]曲\n[1:02:05]旧式冒号\n";
        let out = normalize_lrc(raw);
        assert_eq!(
            out,
            "[ti:晴天]\n[ar:周杰伦]\n[00:00.40]晴天 - 周杰伦\n\
             [00:12.35]词\n[01:00.00]曲\n[01:02.05]旧式冒号"
        );
        assert_eq!(normalize_lrc(&out), out, "规范化应幂等");
        assert!(lrc_has_timestamps(&out));
        assert!(!lrc_has_timestamps("[ti:x]\n纯文本"));
    }

    #[test]
    fn normalize_lrc_keeps_plain_text() {
        let raw = "第一行\r\n\r\n第二行  \r\n";
        assert_eq!(normalize_lrc(raw), "第一行\n\n第二行");
    }

    #[test]
    fn time_tag_edge_cases() {
        assert_eq!(canonicalize_timestamps("[00:30]"), "[00:30.00]");
        assert_eq!(canonicalize_timestamps("[00:30.5]"), "[00:30.50]");
        assert_eq!(canonicalize_timestamps("[00:30.345]"), "[00:30.35]");
        assert_eq!(canonicalize_timestamps("[99:59.99]尾"), "[99:59.99]尾");
        // 无法识别的方括号内容原样保留
        assert_eq!(canonicalize_timestamps("[offset:0][ti:x]"), "[offset:0][ti:x]");
        assert_eq!(canonicalize_timestamps("[0:5.00]"), "[0:5.00]");
    }
}
