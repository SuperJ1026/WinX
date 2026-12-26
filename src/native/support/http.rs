//! 媒体歌词/封面适配器共用的阻塞式 HTTP 客户端与受限字节下载工具。

use std::time::Duration;

/// 媒体适配器统一的浏览器 User-Agent（QQ 音乐 / 网易云 / 酷狗接口共用）。
pub(crate) const USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0 Safari/537.36";
pub(crate) const HTTP_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const HTTP_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// 单张封面/图标允许下载的最大字节数。
pub(crate) const MAX_COVER_BYTES: usize = 4 * 1024 * 1024;

/// 创建媒体适配器通用的阻塞客户端（5s 总超时、3s 连接超时、统一 UA）。
pub(crate) fn client() -> Option<reqwest::blocking::Client> {
    client_with_user_agent(USER_AGENT)
}

/// 创建指定 User-Agent 的阻塞客户端（如抖音分享页需要移动端 UA 才返回 SSR 数据）。
pub(crate) fn client_with_user_agent(user_agent: &str) -> Option<reqwest::blocking::Client> {
    reqwest::blocking::Client::builder()
        .timeout(HTTP_TIMEOUT)
        .connect_timeout(HTTP_CONNECT_TIMEOUT)
        .user_agent(user_agent)
        .build()
        .ok()
}

/// 下载受限大小的文本内容（HTML/JSON）；空响应、超限或非 2xx 返回 `None`。
pub(crate) fn fetch_text_limited(
    client: &reqwest::blocking::Client,
    url: &str,
    referer: Option<&str>,
    max_bytes: usize,
) -> Option<String> {
    String::from_utf8(fetch_bytes_limited(client, url, referer, max_bytes)?).ok()
}

/// 下载受限大小的二进制内容（如封面图片）；空响应、超限或非 2xx 返回 `None`。
pub(crate) fn fetch_bytes_limited(
    client: &reqwest::blocking::Client,
    url: &str,
    referer: Option<&str>,
    max_bytes: usize,
) -> Option<Vec<u8>> {
    let mut request = client.get(url);
    if let Some(referer) = referer {
        request = request.header("Referer", referer);
    }
    let response = request.send().ok()?;
    if !response.status().is_success() {
        return None;
    }
    if response
        .content_length()
        .is_some_and(|length| length as usize > max_bytes)
    {
        return None;
    }
    let bytes = response.bytes().ok()?;
    if bytes.is_empty() || bytes.len() > max_bytes {
        return None;
    }
    Some(bytes.to_vec())
}
