//! 年度报告临时补图：按专辑/歌手元数据多源搜索最匹配的图片。
//! 只服务报告展示：不写数据库、不改音频文件；下载结果的缓存由命令层负责。

use std::sync::OnceLock;
use std::time::Duration;

use anyhow::{bail, Result};
use serde::{de::DeserializeOwned, Deserialize};

use crate::lyrics::encode;
use crate::text_norm::{match_key, title_match_key};

const UA_BROWSER: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36";

/// 报告补图不该拖住整份报告：单请求 6s 封顶（各源正常都在 1s 内）。
fn client() -> &'static reqwest::blocking::Client {
    static CLIENT: OnceLock<reqwest::blocking::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::blocking::Client::builder()
            .user_agent(UA_BROWSER)
            .timeout(Duration::from_secs(6))
            .connect_timeout(Duration::from_secs(3))
            .build()
            .expect("annual art client")
    })
}

fn get_json<T: DeserializeOwned>(url: &str, referer: &str) -> Result<T> {
    let resp = client()
        .get(url)
        .header("Referer", referer)
        .header("Accept", "application/json")
        .send()?;
    if !resp.status().is_success() {
        bail!("HTTP {}", resp.status());
    }
    Ok(resp.json()?)
}

/// 下载并校验图片，沿用封面采纳的白名单/魔数规则。
fn download(url: &str) -> Result<Vec<u8>> {
    if !crate::net_util::is_allowed_image_url(url) {
        bail!("图片地址不在白名单内");
    }
    let resp = client().get(url).send()?;
    if !resp.status().is_success() {
        bail!("图片下载失败：HTTP {}", resp.status());
    }
    if !crate::net_util::content_type_is_image(
        resp.headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
    ) {
        bail!("图片下载失败：响应不是图片");
    }
    let bytes = resp.bytes()?;
    if bytes.len() > 20 * 1024 * 1024 || crate::net_util::sniff_image_mime(&bytes).is_none() {
        bail!("图片数据无效");
    }
    Ok(bytes.to_vec())
}

fn download_first(urls: &[String]) -> Option<Vec<u8>> {
    urls.iter().take(3).find_map(|url| download(url).ok())
}

// ── 候选与打分 ──────────────────────────────────────────────────────

struct AlbumCandidate {
    url: String,
    album: String,
    artist: String,
    /// 3 网易云 / 2 QQ音乐 / 1 iTunes
    source: u8,
}

struct TrackCandidate {
    url: String,
    title: String,
    artist: String,
    source: u8,
}

struct ArtistCandidate {
    url: String,
    name: String,
    aliases: Vec<String>,
    source: u8,
}

/// 歌手比较键相等才算命中（简繁/大小写/标点已折叠）。
fn artist_ok(our_key: &str, cand: &str) -> bool {
    !our_key.is_empty() && match_key(cand) == our_key
}

/// 专辑名精确命中即可；仅包含关系时要求歌手也对上，避免同名精选集串图。
fn album_score(album_key: &str, artist_key: &str, c: &AlbumCandidate) -> Option<i32> {
    let cand_key = match_key(&c.album);
    if cand_key.is_empty() {
        return None;
    }
    let artist_hit = artist_key.is_empty() || artist_ok(artist_key, &c.artist);
    if cand_key == album_key {
        return Some(100 + if artist_hit { 30 } else { 0 });
    }
    if album_key.chars().count() >= 2
        && cand_key.chars().count() >= 2
        && (cand_key.contains(album_key) || album_key.contains(&cand_key))
        && artist_ok(artist_key, &c.artist)
    {
        return Some(55);
    }
    None
}

/// 曲名兜底必须歌手对上（同名单曲太多）；曲名比较忽略 Live/Remaster 等版本后缀。
fn track_score(title_key: &str, artist_key: &str, c: &TrackCandidate) -> Option<i32> {
    if title_key.is_empty() || !artist_ok(artist_key, &c.artist) {
        return None;
    }
    let cand_key = title_match_key(&c.title);
    if cand_key == title_key {
        return Some(90);
    }
    if title_key.chars().count() >= 2
        && cand_key.chars().count() >= 2
        && (cand_key.contains(title_key) || title_key.contains(&cand_key))
    {
        return Some(50);
    }
    None
}

/// 歌手图只认主名/别名精确命中，宁可留空也不放错人。
fn artist_score(name_key: &str, c: &ArtistCandidate) -> Option<i32> {
    if name_key.is_empty() {
        return None;
    }
    if match_key(&c.name) == name_key {
        return Some(100);
    }
    if c.aliases.iter().any(|a| match_key(a) == name_key) {
        return Some(85);
    }
    None
}

/// 标签里的占位名不做补图：搜出来多半是无关的野生账号/同名专辑。
fn is_placeholder(s: &str) -> bool {
    matches!(
        match_key(s).as_str(),
        "unknown"
            | "unknown artist"
            | "unknown artists"
            | "unknown album"
            | "unknown title"
            | "various"
            | "various artists"
            | "no artist"
            | "no album"
            | "未知"
            | "未知歌手"
            | "未知艺术家"
            | "未知专辑"
            | "未知曲目"
            | "未知专辑艺人"
            | "群星"
            | "佚名"
    )
}

fn ranked_by<T>(
    cands: Vec<T>,
    score: impl Fn(&T) -> Option<i32>,
    source: impl Fn(&T) -> u8,
) -> Vec<T> {
    let mut scored: Vec<(i32, u8, T)> = cands
        .into_iter()
        .filter_map(|c| score(&c).map(|s| (s, source(&c), c)))
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    scored.into_iter().map(|(_, _, c)| c).collect()
}

fn ranked_urls<T>(
    cands: Vec<T>,
    score: impl Fn(&T) -> Option<i32>,
    source: impl Fn(&T) -> u8,
    url: impl Fn(&T) -> &str,
) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    ranked_by(cands, score, source)
        .into_iter()
        .map(|c| url(&c).to_string())
        .filter(|u| seen.insert(u.clone()))
        .collect()
}

// ── 对外入口 ────────────────────────────────────────────────────────

/// 封面补图：优先按专辑找，专辑无匹配再按曲名+歌手兜底。
pub fn cover_image(album: &str, artist: &str, title: &str) -> Option<Vec<u8>> {
    download_first(&cover_urls(album, artist, title))
}

/// 歌手图：整串名字找不到时，再拆合作歌手名（「A/B」「A feat. B」）兜底。
pub fn artist_image(artist: &str) -> Option<Vec<u8>> {
    if is_placeholder(artist) {
        return None;
    }
    for variant in artist_variants(artist) {
        let key = match_key(&variant);
        let mut cands = Vec::new();
        std::thread::scope(|s| {
            let handles = [
                s.spawn(|| search_netease_artist(&variant)),
                s.spawn(|| search_qq_artist(&variant)),
            ];
            for h in handles {
                if let Ok(mut v) = h.join() {
                    cands.append(&mut v);
                }
            }
        });
        let urls = ranked_urls(cands, |c| artist_score(&key, c), |c| c.source, |c| &c.url);
        if let Some(bytes) = download_first(&urls) {
            return Some(bytes);
        }
    }
    None
}

fn cover_urls(album: &str, artist: &str, title: &str) -> Vec<String> {
    let album = if is_placeholder(album) {
        ""
    } else {
        album.trim()
    };
    let artist = artist.trim();
    let title = if is_placeholder(title) {
        ""
    } else {
        title.trim()
    };
    if !album.is_empty() {
        let album_key = match_key(album);
        let artist_key = match_key(artist);
        let mut cands = Vec::new();
        std::thread::scope(|s| {
            let handles = [
                s.spawn(|| search_itunes_album(album, artist)),
                s.spawn(|| search_netease_album(album, artist)),
                s.spawn(|| search_qq_album(album, artist)),
            ];
            for h in handles {
                if let Ok(mut v) = h.join() {
                    cands.append(&mut v);
                }
            }
        });
        let urls = ranked_urls(
            cands,
            |c| album_score(&album_key, &artist_key, c),
            |c| c.source,
            |c| &c.url,
        );
        if !urls.is_empty() {
            return urls;
        }
    }
    if title.is_empty() || artist.is_empty() {
        return Vec::new();
    }
    let title_key = title_match_key(title);
    let artist_key = match_key(artist);
    let mut cands = Vec::new();
    std::thread::scope(|s| {
        let handles = [
            s.spawn(|| search_netease_track(title, artist)),
            s.spawn(|| search_qq_track(title, artist)),
        ];
        for h in handles {
            if let Ok(mut v) = h.join() {
                cands.append(&mut v);
            }
        }
    });
    ranked_urls(
        cands,
        |c| track_score(&title_key, &artist_key, c),
        |c| c.source,
        |c| &c.url,
    )
}

fn artist_variants(artist: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut push = |s: &str| {
        let t = s.trim();
        let key = match_key(t);
        if !key.is_empty() && !is_placeholder(t) && seen.insert(key) {
            out.push(t.to_string());
        }
    };
    push(artist);
    for sep in ["/", "、", ";", "；", " feat. ", " ft. ", " & ", "×"] {
        if let Some((head, _)) = artist.split_once(sep) {
            push(head);
            break;
        }
    }
    out
}

// ── iTunes ─────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct ItunesAlbums {
    results: Vec<ItunesAlbum>,
}

#[derive(Deserialize)]
struct ItunesAlbum {
    #[serde(rename = "collectionName")]
    album: Option<String>,
    #[serde(rename = "artistName")]
    artist: Option<String>,
    #[serde(rename = "artworkUrl100")]
    art100: Option<String>,
    #[serde(rename = "artworkUrl60")]
    art60: Option<String>,
}

fn search_itunes_album(album: &str, artist: &str) -> Vec<AlbumCandidate> {
    let q = format!("{} {}", album.trim(), artist.trim())
        .trim()
        .to_string();
    if q.is_empty() {
        return Vec::new();
    }
    let url = format!(
        "https://itunes.apple.com/search?media=music&entity=album&limit=5&term={}",
        encode(&q)
    );
    let Ok(data) = get_json::<ItunesAlbums>(&url, "https://itunes.apple.com") else {
        return Vec::new();
    };
    data.results
        .into_iter()
        .filter_map(|a| {
            let art = a.art100.or(a.art60)?;
            let full = art
                .replace("100x100bb", "600x600bb")
                .replace("60x60bb", "600x600bb");
            Some(AlbumCandidate {
                url: full,
                album: a.album.unwrap_or_default(),
                artist: a.artist.unwrap_or_default(),
                source: 1,
            })
        })
        .collect()
}

// ── 网易云 ─────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct NeAlbumResp {
    result: Option<NeAlbumResult>,
}

#[derive(Deserialize)]
struct NeAlbumResult {
    albums: Option<Vec<NeAlbum>>,
}

#[derive(Deserialize)]
struct NeAlbum {
    name: Option<String>,
    #[serde(rename = "picUrl")]
    pic_url: Option<String>,
    artist: Option<NeArtistName>,
}

#[derive(Deserialize)]
struct NeArtistName {
    name: Option<String>,
}

fn search_netease_album(album: &str, artist: &str) -> Vec<AlbumCandidate> {
    let q = format!("{} {}", album.trim(), artist.trim())
        .trim()
        .to_string();
    if q.is_empty() {
        return Vec::new();
    }
    let url = format!(
        "https://music.163.com/api/search/get/web?type=10&limit=5&s={}",
        encode(&q)
    );
    let Ok(data) = get_json::<NeAlbumResp>(&url, "https://music.163.com") else {
        return Vec::new();
    };
    data.result
        .and_then(|r| r.albums)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|a| {
            let pic = a.pic_url?.replace("http://", "https://");
            Some(AlbumCandidate {
                url: format!("{pic}?param=1000y1000"),
                album: a.name.unwrap_or_default(),
                artist: a.artist.and_then(|x| x.name).unwrap_or_default(),
                source: 3,
            })
        })
        .collect()
}

#[derive(Deserialize)]
struct NeSongResp {
    result: Option<NeSongResult>,
}

#[derive(Deserialize)]
struct NeSongResult {
    songs: Option<Vec<NeSong>>,
}

#[derive(Deserialize)]
struct NeSong {
    name: Option<String>,
    al: Option<NeAlbum>,
    ar: Option<Vec<NeArtistName>>,
}

fn search_netease_track(title: &str, artist: &str) -> Vec<TrackCandidate> {
    let q = format!("{} {}", title.trim(), artist.trim())
        .trim()
        .to_string();
    if q.is_empty() {
        return Vec::new();
    }
    let url = format!(
        "https://music.163.com/api/cloudsearch/pc?s={}&type=1&limit=5",
        encode(&q)
    );
    let Ok(data) = get_json::<NeSongResp>(&url, "https://music.163.com") else {
        return Vec::new();
    };
    data.result
        .and_then(|r| r.songs)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|s| {
            let pic = s.al.and_then(|a| a.pic_url)?.replace("http://", "https://");
            Some(TrackCandidate {
                url: format!("{pic}?param=1000y1000"),
                title: s.name.unwrap_or_default(),
                artist: s
                    .ar
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|x| x.name)
                    .collect::<Vec<_>>()
                    .join("/"),
                source: 3,
            })
        })
        .collect()
}

#[derive(Deserialize)]
struct NeArtistResp {
    result: Option<NeArtistResult>,
}

#[derive(Deserialize)]
struct NeArtistResult {
    artists: Option<Vec<NeArtist>>,
}

#[derive(Deserialize)]
struct NeArtist {
    name: Option<String>,
    alias: Option<Vec<String>>,
    alia: Option<Vec<String>>,
    #[serde(rename = "picUrl")]
    pic_url: Option<String>,
}

fn search_netease_artist(artist: &str) -> Vec<ArtistCandidate> {
    let q = artist.trim();
    if q.is_empty() {
        return Vec::new();
    }
    let url = format!(
        "https://music.163.com/api/search/get/web?type=100&limit=5&s={}",
        encode(q)
    );
    let Ok(data) = get_json::<NeArtistResp>(&url, "https://music.163.com") else {
        return Vec::new();
    };
    data.result
        .and_then(|r| r.artists)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|a| {
            let pic = a.pic_url?.replace("http://", "https://");
            let mut aliases = a.alias.unwrap_or_default();
            aliases.extend(a.alia.unwrap_or_default());
            Some(ArtistCandidate {
                url: pic,
                name: a.name.unwrap_or_default(),
                aliases,
                source: 3,
            })
        })
        .collect()
}

// ── QQ音乐 ─────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct QqSearchResp {
    data: Option<QqSearchData>,
}

#[derive(Deserialize)]
struct QqSearchData {
    song: Option<QqSongList>,
}

#[derive(Deserialize)]
struct QqSongList {
    list: Option<Vec<QqSong>>,
}

#[derive(Deserialize)]
struct QqSong {
    songname: Option<String>,
    albumname: Option<String>,
    albummid: Option<String>,
    singer: Option<Vec<NeArtistName>>,
}

fn qq_songs(query: &str, limit: usize) -> Vec<QqSong> {
    let q = query.trim();
    if q.is_empty() {
        return Vec::new();
    }
    let url = format!(
        "https://c.y.qq.com/soso/fcgi-bin/client_search_cp?format=json&n={limit}&p=1&t=0&w={}",
        encode(q)
    );
    let Ok(data) = get_json::<QqSearchResp>(&url, "https://y.qq.com") else {
        return Vec::new();
    };
    data.data
        .and_then(|d| d.song)
        .and_then(|s| s.list)
        .unwrap_or_default()
}

fn qq_album_url(mid: &str) -> Option<String> {
    if !crate::net_util::is_token_id(mid) {
        return None;
    }
    Some(format!(
        "https://y.gtimg.cn/music/photo_new/T002R500x500M000{mid}.jpg"
    ))
}

fn qq_song_artist(s: &QqSong) -> String {
    s.singer
        .as_ref()
        .map(|v| {
            v.iter()
                .filter_map(|x| x.name.clone())
                .collect::<Vec<_>>()
                .join("/")
        })
        .unwrap_or_default()
}

fn search_qq_album(album: &str, artist: &str) -> Vec<AlbumCandidate> {
    let q = format!("{} {}", album.trim(), artist.trim())
        .trim()
        .to_string();
    qq_songs(&q, 5)
        .into_iter()
        .filter_map(|s| {
            let artist = qq_song_artist(&s);
            let url = qq_album_url(s.albummid.as_deref()?)?;
            let album = s.albumname?;
            if album.trim().is_empty() {
                return None;
            }
            Some(AlbumCandidate {
                url,
                album,
                artist,
                source: 2,
            })
        })
        .collect()
}

fn search_qq_track(title: &str, artist: &str) -> Vec<TrackCandidate> {
    let q = format!("{} {}", title.trim(), artist.trim())
        .trim()
        .to_string();
    qq_songs(&q, 5)
        .into_iter()
        .filter_map(|s| {
            let artist = qq_song_artist(&s);
            let url = qq_album_url(s.albummid.as_deref()?)?;
            Some(TrackCandidate {
                url,
                title: s.songname.unwrap_or_default(),
                artist,
                source: 2,
            })
        })
        .collect()
}

#[derive(Deserialize)]
struct QqSmartbox {
    data: Option<QqSmartboxData>,
}

#[derive(Deserialize)]
struct QqSmartboxData {
    singer: Option<QqSmartboxSinger>,
}

#[derive(Deserialize)]
struct QqSmartboxSinger {
    itemlist: Option<Vec<QqSingerItem>>,
}

#[derive(Deserialize)]
struct QqSingerItem {
    name: Option<String>,
    mid: Option<String>,
}

fn search_qq_artist(artist: &str) -> Vec<ArtistCandidate> {
    let q = artist.trim();
    if q.is_empty() {
        return Vec::new();
    }
    let url = format!(
        "https://c.y.qq.com/splcloud/fcgi-bin/smartbox_new.fcg?key={}&format=json",
        encode(q)
    );
    let Ok(data) = get_json::<QqSmartbox>(&url, "https://y.qq.com") else {
        return Vec::new();
    };
    data.data
        .and_then(|d| d.singer)
        .and_then(|s| s.itemlist)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|s| {
            let mid = s.mid?;
            if !crate::net_util::is_token_id(&mid) {
                return None;
            }
            Some(ArtistCandidate {
                url: format!("https://y.gtimg.cn/music/photo_new/T001R500x500M000{mid}.jpg"),
                name: s.name.unwrap_or_default(),
                aliases: Vec::new(),
                source: 2,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn album(url: &str, name: &str, artist: &str, source: u8) -> AlbumCandidate {
        AlbumCandidate {
            url: url.into(),
            album: name.into(),
            artist: artist.into(),
            source,
        }
    }

    #[test]
    fn album_scoring_prefers_exact_and_artist() {
        let album_key = match_key("叶惠美");
        let artist_key = match_key("周杰伦");
        assert_eq!(
            album_score(&album_key, &artist_key, &album("u1", "叶惠美", "周杰伦", 3)),
            Some(130)
        );
        assert_eq!(
            album_score(
                &album_key,
                &artist_key,
                &album("u2", "叶惠美 (Deluxe)", "周杰伦", 2)
            ),
            Some(55)
        );
        assert_eq!(
            album_score(&album_key, &artist_key, &album("u3", "范特西", "周杰伦", 3)),
            None
        );
        // 仅包含关系但歌手对不上：不采纳
        assert_eq!(
            album_score(
                &album_key,
                &artist_key,
                &album("u4", "叶惠美 (Deluxe)", "群星", 3)
            ),
            None
        );
    }

    #[test]
    fn track_scoring_requires_artist() {
        let title_key = title_match_key("晴天");
        let artist_key = match_key("周杰伦");
        let hit = TrackCandidate {
            url: "u1".into(),
            title: "晴天 (Live)".into(),
            artist: "周杰伦".into(),
            source: 3,
        };
        let miss = TrackCandidate {
            url: "u2".into(),
            title: "晴天".into(),
            artist: "别的歌手".into(),
            source: 3,
        };
        assert_eq!(track_score(&title_key, &artist_key, &hit), Some(90));
        assert_eq!(track_score(&title_key, &artist_key, &miss), None);
    }

    #[test]
    fn artist_scoring_matches_alias_only_exactly() {
        let key = match_key("Jay Chou");
        let alias_hit = ArtistCandidate {
            url: "u1".into(),
            name: "周杰伦".into(),
            aliases: vec!["Jay Chou".into()],
            source: 3,
        };
        let partial = ArtistCandidate {
            url: "u2".into(),
            name: "Jay Chou Tribute".into(),
            aliases: vec![],
            source: 3,
        };
        assert_eq!(artist_score(&key, &alias_hit), Some(85));
        assert_eq!(artist_score(&key, &partial), None);
    }

    #[test]
    fn artist_variants_split_collaboration() {
        let v = artist_variants("周杰伦/费玉清");
        assert_eq!(v[0], "周杰伦/费玉清");
        assert!(v.contains(&"周杰伦".to_string()));
        assert_eq!(artist_variants("Simon & Garfunkel").len(), 2);
    }

    #[test]
    fn ranked_keeps_source_priority_on_ties() {
        let cands = vec![
            album("itunes", "叶惠美", "周杰伦", 1),
            album("qq", "叶惠美", "周杰伦", 2),
            album("netease", "叶惠美", "周杰伦", 3),
        ];
        let urls = ranked_urls(
            cands,
            |c| album_score(&match_key("叶惠美"), &match_key("周杰伦"), c),
            |c| c.source,
            |c| &c.url,
        );
        assert_eq!(urls, vec!["netease", "qq", "itunes"]);
    }

    #[test]
    fn placeholder_names_are_skipped() {
        assert!(is_placeholder("Various Artists"));
        assert!(is_placeholder("未知歌手"));
        assert!(is_placeholder("Unknown Album"));
        assert!(!is_placeholder("周杰伦"));
        assert!(!is_placeholder("Taylor Swift"));
    }
}
