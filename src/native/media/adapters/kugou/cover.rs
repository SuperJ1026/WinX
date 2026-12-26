//! 酷狗音乐专辑封面补充来源：本地 `ImagesCache/AlbumImg` 缓存优先，在线搜索封面接口兜底。
//!
//! 酷狗有时在切歌/封面尚未就绪时向 SMTC 返回客户端默认占位图，或者迟迟不填充缩略图。
//! 这里作为媒体线程之外的独立后台加载器：
//! 1. 优先读取酷狗本机 `%APPDATA%\KuGou*\ImagesCache\AlbumImg\<专辑名>_<album_id>\480\` 缓存
//!    （酷狗播放时通常已写入 480×480 封面，离线可用且清晰度高于 SMTC 的 120×120 缩略图）；
//! 2. 本地缓存未命中时回退酷狗公开搜索接口（按标题 + 歌手匹配同一版本），读取
//!    `trans_param.union_cover` 封面模板并下载 480px 图片；
//! 3. 失败结果按曲目缓存并在间隔后自动重试；网络/文件读取失败静默返回 `None`，
//!    不阻塞媒体轮询或 UI 线程。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::native::support::http;
use crate::native::support::text::{artist_matches, normalize_text, strip_title_qualifiers};

const REFERER: &str = "https://www.kugou.com/";
const KUGOU_SEARCH_URL: &str = "http://mobilecdn.kugou.com/api/v3/search/song";
/// 封面获取失败后的后台重试间隔（酷狗封面缓存可能稍晚写入）。
const COVER_RETRY_INTERVAL: Duration = Duration::from_secs(6);
/// 本地封面目录名匹配分数阈值（标题/专辑/专辑艺人精确匹配）。
const MIN_LOCAL_MATCH_SCORE: i32 = 20;

/// 判断 SMTC `SourceAppUserModelId` 是否属于酷狗音乐。
pub(crate) fn is_kugou_aumid(aumid: &str) -> bool {
    let lower = aumid.to_ascii_lowercase();
    lower.contains("kugou") || aumid.contains("酷狗")
}

/// 解析本地封面缓存目录名 `<专辑名>_<album_id>`。
pub(crate) fn parse_album_cache_dir_name(folder_name: &str) -> Option<(&str, &str)> {
    let (name, album_id) = folder_name.rsplit_once('_')?;
    let name = name.trim();
    if name.is_empty() || album_id.is_empty() || !album_id.chars().all(|ch| ch.is_ascii_digit()) {
        return None;
    }
    Some((name, album_id))
}

/// 扫描 `%APPDATA%` / `%LOCALAPPDATA%` 下所有 KuGou 数据目录的 `ImagesCache/AlbumImg`。
fn album_cache_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for env_key in ["APPDATA", "LOCALAPPDATA"] {
        let Some(base) = std::env::var_os(env_key) else {
            continue;
        };
        let Ok(entries) = fs::read_dir(base) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if !name.starts_with("kugou") {
                continue;
            }
            let album = path.join("ImagesCache").join("AlbumImg");
            if album.is_dir() && !roots.contains(&album) {
                roots.push(album);
            }
        }
    }
    roots
}

fn local_cover_score(folder_name: &str, title: &str, album: &str, album_artist: &str) -> i32 {
    let folder = normalize_text(folder_name);
    if folder.is_empty() {
        return 0;
    }
    let album_norm = normalize_text(album);
    let album_artist_norm = normalize_text(album_artist);
    let title_norm = normalize_text(title);
    let mut score = 0;
    if !album_norm.is_empty() && folder == album_norm {
        score = score.max(30);
    }
    if !album_artist_norm.is_empty() && folder == album_artist_norm {
        score = score.max(28);
    }
    if !title_norm.is_empty() && folder == title_norm {
        score = score.max(20);
    }
    score
}

fn file_modified(path: &Path) -> SystemTime {
    fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .unwrap_or(UNIX_EPOCH)
}

fn cover_file_extension_ok(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "jpg" | "jpeg" | "webp" | "png"
            )
        })
        .unwrap_or(false)
}

fn read_cover_from_folder(folder: &Path) -> Option<Vec<u8>> {
    // 480 目录清晰度更高（58px 封面在 2.5x DPI 下约需 145px），缺失时回退 120。
    for subdir in ["480", "120", ""] {
        let dir = if subdir.is_empty() {
            folder.to_path_buf()
        } else {
            folder.join(subdir)
        };
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut candidates: Vec<(SystemTime, PathBuf)> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_file() && cover_file_extension_ok(path))
            .map(|path| (file_modified(&path), path))
            .collect();
        candidates.sort_by_key(|left| std::cmp::Reverse(left.0));
        for (_, path) in candidates {
            let Ok(bytes) = fs::read(&path) else {
                continue;
            };
            if !bytes.is_empty() && bytes.len() <= http::MAX_COVER_BYTES {
                return Some(bytes);
            }
        }
    }
    None
}

fn find_local_cover_in_roots(
    roots: &[PathBuf],
    title: &str,
    album: &str,
    album_artist: &str,
) -> Option<Vec<u8>> {
    let mut best: Option<(i32, SystemTime, PathBuf)> = None;
    for root in roots {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(folder_name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            let Some((base_name, _album_id)) = parse_album_cache_dir_name(&folder_name) else {
                continue;
            };
            let score = local_cover_score(base_name, title, album, album_artist);
            if score < MIN_LOCAL_MATCH_SCORE {
                continue;
            }
            let modified = file_modified(&path);
            let replace = match &best {
                Some((best_score, best_modified, _)) => {
                    score > *best_score || (score == *best_score && modified > *best_modified)
                }
                None => true,
            };
            if replace {
                best = Some((score, modified, path));
            }
        }
    }
    let (_, _, folder) = best?;
    read_cover_from_folder(&folder)
}

/// 从酷狗本地专辑封面缓存按标题/专辑/专辑艺人查找当前曲目封面字节。
pub(crate) fn load_local_cover(title: &str, album: &str, album_artist: &str) -> Option<Vec<u8>> {
    let roots = album_cache_roots();
    if roots.is_empty() {
        return None;
    }
    find_local_cover_in_roots(&roots, title, album, album_artist)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct KugouSearchTrack {
    title: String,
    artist: String,
    album: String,
    duration_ms: u64,
    cover_template: Option<String>,
}

fn parse_search_response(text: &str) -> Vec<KugouSearchTrack> {
    let Ok(json) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    let Some(data) = json.get("data") else {
        return Vec::new();
    };
    let items = data
        .get("info")
        .and_then(Value::as_array)
        .or_else(|| data.get("lists").and_then(Value::as_array));
    let Some(items) = items else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let title = item
                .get("songname")
                .or_else(|| item.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if title.is_empty() {
                return None;
            }
            let artist = item
                .get("singername")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let album = item
                .get("album_name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let duration_ms = item
                .get("duration")
                .and_then(Value::as_u64)
                .map(|seconds| seconds.saturating_mul(1000))
                .or_else(|| item.get("duration_ms").and_then(Value::as_u64))
                .unwrap_or(0);
            let cover_template = item
                .get("trans_param")
                .and_then(|value| value.get("union_cover"))
                .and_then(Value::as_str)
                .or_else(|| item.get("imgurl").and_then(Value::as_str))
                .or_else(|| item.get("cover").and_then(Value::as_str))
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string);
            Some(KugouSearchTrack {
                title,
                artist,
                album,
                duration_ms,
                cover_template,
            })
        })
        .collect()
}

fn find_best_track(
    tracks: &[KugouSearchTrack],
    title: &str,
    artist: &str,
    album: &str,
    album_artist: &str,
    duration_ms: u64,
) -> Option<KugouSearchTrack> {
    let title_norm = normalize_text(title);
    if title_norm.is_empty() {
        return None;
    }
    let stripped_norm = normalize_text(&strip_title_qualifiers(title));
    let album_norms: Vec<String> = [album, album_artist]
        .iter()
        .map(|value| normalize_text(value))
        .filter(|value| !value.is_empty())
        .collect();
    let mut best: Option<(i32, &KugouSearchTrack)> = None;
    for track in tracks {
        let track_title = normalize_text(&track.title);
        let title_score = if track_title == title_norm {
            10
        } else if !stripped_norm.is_empty() && track_title == stripped_norm {
            5
        } else {
            continue;
        };
        if !artist_matches(artist, &track.artist) {
            continue;
        }
        let mut score = title_score;
        let track_album = normalize_text(&track.album);
        if !track_album.is_empty() && album_norms.contains(&track_album) {
            score += 8;
        }
        if duration_ms > 0 && track.duration_ms > 0 {
            let diff = duration_ms.abs_diff(track.duration_ms);
            if diff <= 5_000 {
                score += 4;
            } else if diff <= 15_000 {
                score += 1;
            }
        }
        if track.cover_template.is_none() {
            continue;
        }
        if best.is_some_and(|(best_score, _)| score <= best_score) {
            continue;
        }
        best = Some((score, track));
    }
    best.map(|(_, track)| track.clone())
}

fn cover_url_from_template(template: &str) -> Option<String> {
    let url = template.trim().replace("\\/", "/");
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return None;
    }
    if url.contains("{size}") {
        Some(url.replace("{size}", "480"))
    } else {
        Some(url)
    }
}

fn search_cover_url(
    client: &reqwest::blocking::Client,
    title: &str,
    artist: &str,
    album: &str,
    album_artist: &str,
    duration_ms: u64,
) -> Option<String> {
    let stripped = strip_title_qualifiers(title);
    let mut queries = Vec::new();
    for query in [
        format!("{title} {artist}"),
        format!("{stripped} {artist}"),
        title.to_string(),
    ] {
        let query = query.trim().to_string();
        if !query.is_empty() && !queries.contains(&query) {
            queries.push(query);
        }
    }
    for query in queries {
        let Ok(response) = client
            .get(KUGOU_SEARCH_URL)
            .query(&[
                ("format", "json"),
                ("keyword", query.as_str()),
                ("page", "1"),
                ("pagesize", "5"),
            ])
            .header("Referer", REFERER)
            .send()
        else {
            continue;
        };
        if !response.status().is_success() {
            continue;
        }
        let Ok(text) = response.text() else {
            continue;
        };
        let tracks = parse_search_response(&text);
        if let Some(track) =
            find_best_track(&tracks, title, artist, album, album_artist, duration_ms)
        {
            if let Some(url) = track
                .cover_template
                .as_deref()
                .and_then(cover_url_from_template)
            {
                return Some(url);
            }
        }
    }
    None
}

fn fetch_cover_bytes(client: &reqwest::blocking::Client, url: &str) -> Option<Vec<u8>> {
    http::fetch_bytes_limited(client, url, Some(REFERER), http::MAX_COVER_BYTES)
}

fn load_payload(
    title: &str,
    artist: &str,
    album: &str,
    album_artist: &str,
    duration_ms: u64,
) -> Option<Arc<[u8]>> {
    if let Some(bytes) = load_local_cover(title, album, album_artist) {
        return Some(Arc::from(bytes));
    }
    if let Some(client) = http::client() {
        if let Some(url) =
            search_cover_url(&client, title, artist, album, album_artist, duration_ms)
        {
            if let Some(bytes) = fetch_cover_bytes(&client, &url) {
                return Some(Arc::from(bytes));
            }
        }
    }
    // 刚切歌时酷狗可能稍晚才写入本地封面缓存，短暂重试后放弃（之后由服务间隔重试）。
    for _ in 0..3 {
        thread::sleep(Duration::from_millis(250));
        if let Some(bytes) = load_local_cover(title, album, album_artist) {
            return Some(Arc::from(bytes));
        }
    }
    None
}

/// 酷狗封面后台加载器：本地专辑缓存优先，在线搜索兜底，内存按曲目缓存。
pub struct KugouCoverService {
    tx: Sender<(String, Option<Arc<[u8]>>)>,
    rx: Receiver<(String, Option<Arc<[u8]>>)>,
    pending: HashSet<String>,
    failed: HashMap<String, Instant>,
    cache: HashMap<String, Arc<[u8]>>,
}

impl KugouCoverService {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tx,
            rx,
            pending: HashSet::new(),
            failed: HashMap::new(),
            cache: HashMap::new(),
        }
    }

    pub fn reset(&mut self) {
        self.pending.clear();
        self.failed.clear();
        self.cache.clear();
        while self.rx.try_recv().is_ok() {}
    }

    /// 返回当前曲目的封面字节；未命中且无进行中请求/失败间隔时在后台发起一次查找。
    pub fn sync(
        &mut self,
        title: &str,
        artist: &str,
        album: &str,
        album_artist: &str,
        duration_ms: u64,
        key: &str,
    ) -> Option<Arc<[u8]>> {
        loop {
            match self.rx.try_recv() {
                Ok((result_key, cover)) => {
                    self.pending.remove(&result_key);
                    if let Some(cover) = cover {
                        self.failed.remove(&result_key);
                        self.cache.insert(result_key, cover);
                    } else {
                        self.failed.insert(result_key, Instant::now());
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break,
            }
        }
        if let Some(cached) = self.cache.get(key) {
            return Some(Arc::clone(cached));
        }
        if self.pending.contains(key) {
            return None;
        }
        if self
            .failed
            .get(key)
            .is_some_and(|failed_at| failed_at.elapsed() < COVER_RETRY_INTERVAL)
        {
            return None;
        }
        let tx = self.tx.clone();
        let key_owned = key.to_string();
        let title_owned = title.to_string();
        let artist_owned = artist.to_string();
        let album_owned = album.to_string();
        let album_artist_owned = album_artist.to_string();
        self.pending.insert(key.to_string());
        let spawned = thread::Builder::new()
            .name("winx-kugou-cover".to_string())
            .spawn(move || {
                let cover = load_payload(
                    &title_owned,
                    &artist_owned,
                    &album_owned,
                    &album_artist_owned,
                    duration_ms,
                );
                let _ = tx.send((key_owned, cover));
            });
        if spawned.is_err() {
            self.pending.remove(key);
            self.failed.insert(key.to_string(), Instant::now());
        }
        None
    }
}

impl Default for KugouCoverService {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "winx-kugou-cover-{tag}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn recognizes_kugou_aumids() {
        assert!(is_kugou_aumid("kugou"));
        assert!(is_kugou_aumid("KuGou.exe"));
        assert!(is_kugou_aumid("酷狗音乐"));
        assert!(!is_kugou_aumid("cloudmusic.exe"));
        assert!(!is_kugou_aumid("QQMusic.exe"));
    }

    #[test]
    fn parses_album_cache_folder_names() {
        assert_eq!(
            parse_album_cache_dir_name("Ready For Love_1594824"),
            Some(("Ready For Love", "1594824"))
        );
        assert_eq!(
            parse_album_cache_dir_name("此类生物_50158050"),
            Some(("此类生物", "50158050"))
        );
        assert_eq!(
            parse_album_cache_dir_name("A_B_C_123"),
            Some(("A_B_C", "123"))
        );
        assert!(parse_album_cache_dir_name("NoAlbumId").is_none());
        assert!(parse_album_cache_dir_name("_123").is_none());
        assert!(parse_album_cache_dir_name("Album_abc").is_none());
    }

    #[test]
    fn skips_kugou_default_placeholder_track_title_cleanup() {
        assert_eq!(
            strip_title_qualifiers("Lucky + Go Girl (氛围节奏版)"),
            "Lucky + Go Girl"
        );
        assert_eq!(normalize_text("《Ready For Love》"), "readyforlove");
        assert_eq!(normalize_text("Tata Young"), "tatayoung");
    }

    #[test]
    fn prefers_local_album_cache_and_480_cover() {
        let root = unique_temp_dir("local");
        let album_dir = root.join("Ready For Love_1594824");
        fs::create_dir_all(album_dir.join("120")).unwrap();
        fs::create_dir_all(album_dir.join("480")).unwrap();
        fs::write(album_dir.join("120").join("cover.jpg"), b"120-bytes").unwrap();
        fs::write(album_dir.join("480").join("cover.jpg"), b"480-bytes").unwrap();
        let other_dir = root.join("此类生物_50158050");
        fs::create_dir_all(other_dir.join("120")).unwrap();
        fs::write(other_dir.join("120").join("cover.jpg"), b"chinese-bytes").unwrap();
        let roots = vec![root.clone()];

        // 酷狗 SMTC 把带书名号的专辑名放在 AlbumArtist 中，同样应命中本地缓存。
        let cover =
            find_local_cover_in_roots(&roots, "My Bloody Valentine", "", "《Ready For Love》")
                .expect("应命中本地专辑缓存");
        assert_eq!(cover, b"480-bytes");
        let chinese = find_local_cover_in_roots(&roots, "此类生物", "", "《此类生物》")
            .expect("中文专辑名应命中");
        assert_eq!(chinese, b"chinese-bytes");
        // 标题精确匹配但在 AlbumArtist 未匹配时也可作为单曲兜底。
        let title_only =
            find_local_cover_in_roots(&roots, "此类生物", "", "").expect("单曲标题应命中");
        assert_eq!(title_only, b"chinese-bytes");
        assert!(find_local_cover_in_roots(&roots, "Unknown Song", "", "Unknown Album").is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn parses_search_response_and_matches_track_version() {
        let sample = r#"{
            "status": 1,
            "data": {
                "info": [
                    {
                        "songname": "My Bloody Valentine",
                        "singername": "Tata Young",
                        "album_name": "Ready For Love",
                        "duration": 231,
                        "trans_param": {
                            "union_cover": "http:\/\/imge.kugou.com\/stdmusic\/{size}\/20250125\/20250125121834318738.jpg"
                        }
                    },
                    {
                        "songname": "My Bloody Valentine",
                        "singername": "Other Singer",
                        "album_name": "Tribute",
                        "duration": 240
                    }
                ]
            }
        }"#;
        let tracks = parse_search_response(sample);
        assert_eq!(tracks.len(), 2);
        let matched = find_best_track(
            &tracks,
            "My Bloody Valentine",
            "Tata Young",
            "",
            "《Ready For Love》",
            231_000,
        )
        .expect("应匹配目标曲目");
        assert_eq!(matched.album, "Ready For Love");
        assert_eq!(
            matched
                .cover_template
                .as_deref()
                .and_then(cover_url_from_template),
            Some(
                "http://imge.kugou.com/stdmusic/480/20250125/20250125121834318738.jpg".to_string()
            )
        );
        // 不同歌手不应误匹配。
        assert!(find_best_track(
            &tracks,
            "My Bloody Valentine",
            "Totally Different",
            "",
            "",
            231_000
        )
        .is_none());
        // 带限定词标题可回退到主标题匹配。
        assert!(find_best_track(
            &tracks,
            "My Bloody Valentine (Live)",
            "Tata Young",
            "",
            "",
            231_000
        )
        .is_some());
    }
}
