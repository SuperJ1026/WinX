//! 抖音页面/封面后台抓取实现（在独立线程中执行，不阻塞媒体轮询）。

use std::sync::Arc;
use std::time::Instant;

use super::parse;
use super::{merge_metadata_hints, metadata_from_hints, DouyinContent, DouyinHints, FetchResult};
use crate::native::support::http;

/// 抖音分享页只在移动端 UA 下返回含 `_ROUTER_DATA` 的服务端渲染 HTML。
const MOBILE_USER_AGENT: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1";
const DOUYIN_REFERER: &str = "https://www.douyin.com/";
const LIVE_REFERER: &str = "https://live.douyin.com/";
/// 直播页 HTML 约 1.1MB，留出余量限制在 6MB。
const MAX_PAGE_BYTES: usize = 6 * 1024 * 1024;

pub(super) fn fetch_payload(
    key: &str,
    content: &DouyinContent,
    hints: &DouyinHints,
    cached_cover_url: Option<&str>,
) -> FetchResult {
    let (metadata, cover) = match content {
        DouyinContent::Video { aweme_id } => fetch_video(aweme_id, hints, cached_cover_url),
        DouyinContent::Live { web_rid } => fetch_live(web_rid, hints, cached_cover_url),
        DouyinContent::Page { .. } => (None, None),
    };
    let cover_attempted = metadata
        .as_ref()
        .and_then(|metadata| metadata.cover_url.as_ref())
        .is_some();
    let cover_succeeded = cover.is_some();
    let cover_source_url = metadata
        .as_ref()
        .and_then(|metadata| metadata.cover_url.clone());
    FetchResult {
        key: key.to_string(),
        metadata,
        cover,
        cover_source_url,
        cover_attempted,
        cover_succeeded,
        finished_at: Instant::now(),
    }
}

/// 仅下载页面提示的封面（用于提示型页面/快捷窗口读取到的 poster 或 og:image）。
pub(super) fn fetch_hint_cover(key: &str, cover_url: &str) -> FetchResult {
    let cover = http::client()
        .and_then(|client| {
            http::fetch_bytes_limited(
                &client,
                cover_url,
                Some(DOUYIN_REFERER),
                http::MAX_COVER_BYTES,
            )
        })
        .map(Arc::from);
    let metadata = super::DouyinMetadata {
        cover_url: Some(cover_url.to_string()),
        ..Default::default()
    };
    FetchResult {
        key: key.to_string(),
        metadata: Some(metadata),
        cover: cover.clone(),
        cover_source_url: Some(cover_url.to_string()),
        cover_attempted: true,
        cover_succeeded: cover.is_some(),
        finished_at: Instant::now(),
    }
}

/// 通过公开用户信息接口拉取作者高清头像，作为没有视频/直播 ID 的页面兜底封面。
pub(super) fn fetch_profile_cover(key: &str, sec_uid: &str) -> FetchResult {
    let source = format!("profile:{sec_uid}");
    let mut avatar_url = None;
    let mut cover = None;
    if let Some(client) = http::client_with_user_agent(MOBILE_USER_AGENT) {
        let url = format!("https://www.iesdouyin.com/web/api/v2/user/info/?sec_uid={sec_uid}");
        if let Some(text) =
            http::fetch_text_limited(&client, &url, Some(DOUYIN_REFERER), 512 * 1024)
        {
            let candidates = parse::parse_profile_avatar_response(&text);
            avatar_url = candidates.first().cloned();
            if let Some(cover_client) = http::client() {
                cover = fetch_first_cover(&cover_client, &candidates, DOUYIN_REFERER);
            }
        }
    }
    let metadata = super::DouyinMetadata {
        cover_url: avatar_url,
        ..Default::default()
    };
    FetchResult {
        key: key.to_string(),
        metadata: Some(metadata),
        cover: cover.clone(),
        cover_source_url: Some(source),
        cover_attempted: true,
        cover_succeeded: cover.is_some(),
        finished_at: Instant::now(),
    }
}

fn fetch_video(
    aweme_id: &str,
    hints: &DouyinHints,
    cached_cover_url: Option<&str>,
) -> (Option<super::DouyinMetadata>, Option<Arc<[u8]>>) {
    let Some(client) = http::client_with_user_agent(MOBILE_USER_AGENT) else {
        return (None, None);
    };
    let candidates = [
        format!("https://www.iesdouyin.com/share/video/{aweme_id}/"),
        format!("https://www.iesdouyin.com/share/note/{aweme_id}/"),
    ];
    let mut parsed = None;
    for url in candidates {
        let Some(html) =
            http::fetch_text_limited(&client, &url, Some(DOUYIN_REFERER), MAX_PAGE_BYTES)
        else {
            continue;
        };
        if let Some(result) = parse::parse_share_html_with_covers(&html) {
            parsed = Some(result);
            break;
        }
    }
    let Some((mut metadata, mut cover_candidates)) = parsed else {
        return (None, None);
    };
    merge_metadata_hints(&mut metadata, hints);
    let fallback = metadata_from_hints(
        &DouyinContent::Video {
            aweme_id: aweme_id.to_string(),
        },
        hints,
    );
    if metadata.title.trim().is_empty() {
        metadata.title = fallback.title;
    }
    if metadata.author.trim().is_empty() {
        metadata.author = fallback.author;
    }
    if metadata.aweme_id.is_none() {
        metadata.aweme_id = Some(aweme_id.to_string());
    }
    if metadata.cover_url.is_none() {
        metadata.cover_url = cached_cover_url.map(str::to_string);
    }
    if let Some(url) = metadata.cover_url.as_ref() {
        if !cover_candidates.contains(url) {
            cover_candidates.insert(0, url.clone());
        }
    }
    let cover = download_cover(
        &cover_candidates,
        metadata.cover_url.as_deref(),
        cached_cover_url,
        true,
    );
    (Some(metadata), cover)
}

fn fetch_live(
    web_rid: &str,
    hints: &DouyinHints,
    cached_cover_url: Option<&str>,
) -> (Option<super::DouyinMetadata>, Option<Arc<[u8]>>) {
    let Some(client) = http::client() else {
        return (None, None);
    };
    let candidates = [
        (format!("https://live.douyin.com/{web_rid}"), LIVE_REFERER),
        (
            format!("https://www.douyin.com/root/live/{web_rid}"),
            DOUYIN_REFERER,
        ),
    ];
    let mut parsed = None;
    for (url, referer) in candidates {
        let Some(html) = http::fetch_text_limited(&client, &url, Some(referer), MAX_PAGE_BYTES)
        else {
            continue;
        };
        if let Some(result) = parse::parse_live_html_with_covers(&html) {
            parsed = Some(result);
            break;
        }
    }
    let Some((mut metadata, mut cover_candidates)) = parsed else {
        return (None, None);
    };
    merge_metadata_hints(&mut metadata, hints);
    let fallback = metadata_from_hints(
        &DouyinContent::Live {
            web_rid: web_rid.to_string(),
        },
        hints,
    );
    if metadata.title.trim().is_empty() {
        metadata.title = fallback.title;
    }
    if metadata.author.trim().is_empty() {
        metadata.author = fallback.author;
    }
    if metadata.web_rid.is_none() {
        metadata.web_rid = Some(web_rid.to_string());
    }
    if metadata.cover_url.is_none() {
        metadata.cover_url = cached_cover_url.map(str::to_string);
    }
    if let Some(url) = metadata.cover_url.as_ref() {
        if !cover_candidates.contains(url) {
            cover_candidates.insert(0, url.clone());
        }
    }
    let cover = download_cover(
        &cover_candidates,
        metadata.cover_url.as_deref(),
        cached_cover_url,
        false,
    );
    (Some(metadata), cover)
}

/// 封面下载：若缓存封面与本次元数据封面仅是签名查询串不同则直接复用，避免每次刷新重复下载。
fn download_cover(
    candidates: &[String],
    cover_url: Option<&str>,
    cached_cover_url: Option<&str>,
    use_mobile_client: bool,
) -> Option<Arc<[u8]>> {
    if let (Some(old), Some(new)) = (cached_cover_url, cover_url) {
        if super::cover_identity(old) == super::cover_identity(new) {
            return None;
        }
    }
    if candidates.is_empty() {
        return None;
    }
    let client = if use_mobile_client {
        http::client().or_else(|| http::client_with_user_agent(MOBILE_USER_AGENT))?
    } else {
        http::client()?
    };
    let referer = if use_mobile_client {
        DOUYIN_REFERER
    } else {
        LIVE_REFERER
    };
    fetch_first_cover(&client, candidates, referer)
}

/// 按顺序尝试封面候选 URL（抖音 CDN 多主机签名地址，某个主机连接失败时回退下一个）。
fn fetch_first_cover(
    client: &reqwest::blocking::Client,
    candidates: &[String],
    referer: &str,
) -> Option<Arc<[u8]>> {
    for url in candidates {
        if let Some(bytes) =
            http::fetch_bytes_limited(client, url, Some(referer), http::MAX_COVER_BYTES)
        {
            return Some(Arc::from(bytes));
        }
    }
    None
}
