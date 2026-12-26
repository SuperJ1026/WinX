//! 抖音网页 URL 分类与 SSR 页面解析（直播页 RSC flight / 视频分享页 `_ROUTER_DATA`）。

use reqwest::Url;
use serde_json::Value;

use super::{DouyinContent, DouyinMetadata};

const MIN_AWEME_ID_LEN: usize = 8;

fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

fn valid_web_rid(text: &str) -> bool {
    text.len() >= 3
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        && !matches!(
            text.to_ascii_lowercase().as_str(),
            "category" | "follow" | "root" | "room" | "live" | "webcast"
        )
}

/// 判断 URL 是否属于抖音域名（含 `*.douyin.com` 与分享页 `iesdouyin.com`）。
pub(crate) fn is_douyin_url(url: &str) -> bool {
    let Ok(parsed) = Url::parse(url.trim()) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let host = host.to_ascii_lowercase();
    host == "douyin.com"
        || host.ends_with(".douyin.com")
        || host == "iesdouyin.com"
        || host.ends_with(".iesdouyin.com")
}

/// 根据页面 URL（以及 DOM 中当前可见视频的 aweme_id 提示）判断抖音内容类型。
pub(crate) fn classify_content(url: &str, aweme_hint: Option<&str>) -> Option<DouyinContent> {
    let parsed = Url::parse(url.trim()).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    let is_douyin_host = host == "douyin.com" || host.ends_with(".douyin.com");
    if !is_douyin_host {
        return None;
    }
    let segments: Vec<&str> = parsed
        .path_segments()
        .map(|segments| segments.filter(|part| !part.is_empty()).collect())
        .unwrap_or_default();

    // 直播：live.douyin.com/<web_rid>、/root/live/<web_rid>、/follow/live/<web_rid> 等
    if host == "live.douyin.com" {
        if let Some(rid) = segments.first().copied().filter(|rid| valid_web_rid(rid)) {
            return Some(DouyinContent::Live {
                web_rid: rid.to_string(),
            });
        }
    }
    for pair in segments.windows(2) {
        if pair[0].eq_ignore_ascii_case("live") && valid_web_rid(pair[1]) {
            return Some(DouyinContent::Live {
                web_rid: pair[1].to_string(),
            });
        }
    }
    for (key, value) in parsed.query_pairs() {
        if key.eq_ignore_ascii_case("web_rid") && valid_web_rid(value.trim()) {
            return Some(DouyinContent::Live {
                web_rid: value.trim().to_string(),
            });
        }
    }

    // 视频/图文：/video/<id>、/note/<id>、/slides/<id>
    for pair in segments.windows(2) {
        let kind = pair[0].to_ascii_lowercase();
        if matches!(kind.as_str(), "video" | "note" | "slides")
            && is_digits(pair[1])
            && pair[1].len() >= MIN_AWEME_ID_LEN
        {
            return Some(DouyinContent::Video {
                aweme_id: pair[1].to_string(),
            });
        }
    }
    // 弹层视频：?modal_id=<id>（也兼容 ?aweme_id=<id>）
    for key in ["modal_id", "aweme_id"] {
        for (name, value) in parsed.query_pairs() {
            if name.eq_ignore_ascii_case(key)
                && is_digits(&value)
                && value.len() >= MIN_AWEME_ID_LEN
            {
                return Some(DouyinContent::Video {
                    aweme_id: value.into_owned(),
                });
            }
        }
    }
    // 推荐流页面 URL 本身不含视频 ID，使用 DOM 可见链接里的 aweme_id 提示。
    if let Some(hint) = aweme_hint
        .map(str::trim)
        .filter(|hint| is_digits(hint) && hint.len() >= MIN_AWEME_ID_LEN)
    {
        return Some(DouyinContent::Video {
            aweme_id: hint.to_string(),
        });
    }
    None
}

/// 从页面链接（如 `https://www.douyin.com/search/x?aweme_id=123...`）提取 aweme_id。
pub(crate) fn parse_aweme_id_from_href(href: &str) -> Option<String> {
    let href = href.trim();
    if href.is_empty() {
        return None;
    }
    let parsed = Url::parse(href).ok()?;
    for key in ["aweme_id", "modal_id", "gid"] {
        for (name, value) in parsed.query_pairs() {
            if name.eq_ignore_ascii_case(key)
                && is_digits(&value)
                && value.len() >= MIN_AWEME_ID_LEN
            {
                return Some(value.into_owned());
            }
        }
    }
    let segments: Vec<&str> = parsed
        .path_segments()
        .map(|segments| segments.filter(|part| !part.is_empty()).collect())
        .unwrap_or_default();
    for pair in segments.windows(2) {
        if matches!(
            pair[0].to_ascii_lowercase().as_str(),
            "video" | "note" | "slides"
        ) && is_digits(pair[1])
            && pair[1].len() >= MIN_AWEME_ID_LEN
        {
            return Some(pair[1].to_string());
        }
    }
    None
}

/// 从用户主页链接（`/user/<sec_uid>`）提取 sec_uid，用于拉取公开头像作为兜底封面。
pub(crate) fn parse_sec_uid_from_href(href: &str) -> Option<String> {
    let parsed = Url::parse(href.trim()).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    if host != "douyin.com" && !host.ends_with(".douyin.com") {
        return None;
    }
    let segments: Vec<&str> = parsed
        .path_segments()
        .map(|segments| segments.filter(|part| !part.is_empty()).collect())
        .unwrap_or_default();
    for pair in segments.windows(2) {
        if pair[0].eq_ignore_ascii_case("user") && valid_sec_uid(pair[1]) {
            return Some(pair[1].to_string());
        }
    }
    for (key, value) in parsed.query_pairs() {
        if (key.eq_ignore_ascii_case("sec_uid") || key.eq_ignore_ascii_case("sec_user_id"))
            && valid_sec_uid(&value)
        {
            return Some(value.into_owned());
        }
    }
    None
}

fn valid_sec_uid(text: &str) -> bool {
    text.len() >= 16
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

/// 解析 `iesdouyin` 公开用户信息接口返回的头像候选 URL（优先 720px 版本）。
pub(crate) fn parse_profile_avatar_response(text: &str) -> Vec<String> {
    let Ok(json) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    let Some(user) = json.get("user_info") else {
        return Vec::new();
    };
    let mut urls = Vec::new();
    for key in ["avatar_medium", "avatar_larger", "avatar_thumb"] {
        if let Some(value) = user.get(key) {
            push_unique_urls(&mut urls, urls_from_value(value));
        }
    }
    let mut enhanced = Vec::new();
    for url in &urls {
        let replaced = url.replace("/100x100/", "/720x720/");
        if replaced != *url && !enhanced.contains(&replaced) {
            enhanced.push(replaced);
        }
    }
    push_unique_urls(&mut enhanced, urls);
    enhanced
}

/// 解析 `mm:ss` / `hh:mm:ss` 时间标签为毫秒。
pub(crate) fn parse_clock_ms(label: &str) -> Option<u64> {
    let label = label.trim();
    let mut total_seconds: u64 = 0;
    let parts: Vec<&str> = label.split(':').collect();
    if parts.len() < 2 || parts.len() > 3 {
        return None;
    }
    for part in &parts {
        if part.is_empty() || !is_digits(part) {
            return None;
        }
    }
    for (index, part) in parts.iter().enumerate() {
        let value: u64 = part.parse().ok()?;
        if index + 1 == parts.len() && value >= 60 {
            return None;
        }
        total_seconds = total_seconds.checked_mul(60)?.checked_add(value)?;
    }
    total_seconds.checked_mul(1000)
}

/// 从可见文本标签序列中识别「当前时间 / 总时长」组合（抖音网页播放条）。
pub(crate) fn parse_progress_labels(labels: &[String]) -> Option<(u64, u64)> {
    if let Some((current, total)) = labels.iter().find_map(|label| {
        if let Some((left, right)) = label.split_once('/') {
            let current = parse_clock_ms(left)?;
            let total = parse_clock_ms(right)?;
            Some((current, total))
        } else {
            None
        }
    }) {
        return Some((current, total));
    }
    for window in labels.windows(3) {
        if window[1].trim() != "/" {
            continue;
        }
        let Some(current) = parse_clock_ms(&window[0]) else {
            continue;
        };
        let Some(total) = parse_clock_ms(&window[2]) else {
            continue;
        };
        return Some((current, total));
    }
    None
}

/// 抖音通用页面标题（无法作为视频/直播标题）。
pub(crate) fn is_generic_douyin_title(title: &str) -> bool {
    let normalized = title
        .trim()
        .to_ascii_lowercase()
        .replace([' ', '-', '_'], "");
    matches!(
        normalized.as_str(),
        "" | "抖音" | "douyin" | "抖音记录美好生活" | "抖音网页版" | "抖音直播" | "抖音短视频"
    )
}

/// 从直播页文档标题（如「鱼昆鱼昆的抖音直播间 - 抖音直播」）解析主播名与兜底标题。
pub(crate) fn parse_live_doc_title(title: &str) -> Option<(String, String)> {
    let head = title
        .trim()
        .split(" - ")
        .next()
        .unwrap_or("")
        .trim()
        .trim_end_matches("_抖音直播")
        .trim();
    let author = head
        .strip_suffix("的抖音直播间")
        .or_else(|| head.strip_suffix("的直播间"))
        .map(str::trim)
        .filter(|author| !author.is_empty())?;
    Some((author.to_string(), format!("{author}的直播间")))
}

fn value_as_u64(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| {
        value
            .as_str()
            .and_then(|text| text.trim().parse::<u64>().ok())
    })
}

fn value_as_string(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => {
            let text = clean_text(text);
            (!text.is_empty()).then_some(text)
        }
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn clean_text(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn urls_in_list(value: &Value) -> Vec<String> {
    let Some(list) = value
        .get("url_list")
        .or_else(|| value.get("urlList"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut urls = Vec::new();
    for item in list {
        let Some(url) = item.as_str() else {
            continue;
        };
        let url = url.trim().replace("\\/", "/");
        if (url.starts_with("http://") || url.starts_with("https://")) && !urls.contains(&url) {
            urls.push(url);
        }
    }
    urls
}

fn urls_from_value(value: &Value) -> Vec<String> {
    match value {
        Value::String(url) => {
            let url = url.trim();
            if url.starts_with("http://") || url.starts_with("https://") {
                vec![url.to_string()]
            } else {
                Vec::new()
            }
        }
        Value::Array(items) => {
            let mut urls = Vec::new();
            for item in items {
                for url in urls_from_value(item) {
                    if !urls.contains(&url) {
                        urls.push(url);
                    }
                }
            }
            urls
        }
        Value::Object(_) => urls_in_list(value),
        _ => Vec::new(),
    }
}

fn push_unique_urls(target: &mut Vec<String>, urls: Vec<String>) {
    for url in urls {
        if !target.contains(&url) {
            target.push(url);
        }
    }
}

/// 解析直播页 HTML 中的 `roomInfo`（Next.js RSC flight 推送或原始转义 JSON）。
#[cfg(test)]
pub(crate) fn parse_live_html(html: &str) -> Option<DouyinMetadata> {
    parse_live_html_with_covers(html).map(|(metadata, _)| metadata)
}

/// 解析直播页 HTML，并返回按优先级排列的全部封面候选 URL（CDN 主机失败时逐个重试）。
pub(crate) fn parse_live_html_with_covers(html: &str) -> Option<(DouyinMetadata, Vec<String>)> {
    for script in decode_flight_scripts(html) {
        if let Some(room_info) = find_room_info_json(&script) {
            if let Some(parsed) = metadata_from_room_info(&room_info) {
                return Some(parsed);
            }
        }
    }
    if let Some(room_info) = find_escaped_room_info(html) {
        if let Some(parsed) = metadata_from_room_info(&room_info) {
            return Some(parsed);
        }
    }
    None
}

fn metadata_from_room_info(room_info: &Value) -> Option<(DouyinMetadata, Vec<String>)> {
    if room_info.get("room").is_some_and(Value::is_null) && room_info.get("anchor").is_none() {
        return None;
    }
    let room = room_info.get("room").and_then(Value::as_object);
    let room = match room {
        Some(room) if !room.is_empty() => room,
        _ => return None,
    };
    let title = room
        .get("title")
        .and_then(Value::as_str)
        .map(clean_text)
        .unwrap_or_default();
    let mut cover_candidates = room.get("cover").map(urls_from_value).unwrap_or_default();
    if cover_candidates.is_empty() {
        cover_candidates = room
            .get("dynamic_cover")
            .map(urls_from_value)
            .unwrap_or_default();
    }
    let cover_url = cover_candidates.first().cloned();
    let status = room
        .get("status")
        .and_then(|value| {
            value
                .as_i64()
                .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
        })
        .unwrap_or(2);
    let live = status == 2;
    let live_status = if live { "直播中" } else { "直播已结束" };
    let live_viewers = value_as_string(
        room.get("user_count_str")
            .or_else(|| room.get("user_count")),
    );
    let anchor = room_info.get("anchor");
    let author = anchor
        .and_then(|value| value.get("nickname"))
        .and_then(Value::as_str)
        .map(clean_text)
        .unwrap_or_default();
    if title.is_empty() && cover_url.is_none() && author.is_empty() {
        return None;
    }
    let web_rid = value_as_string(room_info.get("web_rid"));
    let metadata = DouyinMetadata {
        title: if title.is_empty() && !author.is_empty() {
            format!("{author}的直播间")
        } else {
            title
        },
        author,
        cover_url,
        duration_ms: 0,
        live: true,
        live_status: Some(live_status.to_string()),
        live_viewers: live.then_some(live_viewers).flatten(),
        aweme_id: None,
        web_rid,
    };
    Some((metadata, cover_candidates))
}

/// 解码页面中 `self.__pace_f.push([1,"..."])` 推送的 flight 字符串。
fn decode_flight_scripts(html: &str) -> Vec<String> {
    const MARKER: &str = "__pace_f.push([1,";
    let mut decoded = Vec::new();
    let mut search_from = 0usize;
    while let Some(offset) = html[search_from..].find(MARKER) {
        let marker_end = search_from + offset + MARKER.len();
        let rest = html[marker_end..].trim_start();
        let Some(rest) = rest.strip_prefix('"') else {
            search_from = marker_end;
            continue;
        };
        let Some((text, consumed)) = read_js_string_literal(rest) else {
            search_from = marker_end;
            continue;
        };
        decoded.push(text);
        search_from = marker_end + 1 + consumed;
    }
    decoded
}

/// 从双引号转义串内容（不含首尾引号）中读取到未转义的结束引号位置并解码。
fn read_js_string_literal(input: &str) -> Option<(String, usize)> {
    let bytes = input.as_bytes();
    let mut escaped = false;
    let mut end = None;
    for (index, &byte) in bytes.iter().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        match byte {
            b'\\' => escaped = true,
            b'"' => {
                end = Some(index);
                break;
            }
            _ => {}
        }
    }
    let end = end?;
    let raw = &input[..end];
    let decoded = serde_json::from_str::<String>(&format!("\"{raw}\""))
        .unwrap_or_else(|_| unescape_js_string(raw));
    Some((decoded, end + 1))
}

/// 容错 JS 字符串反转义（处理 JSON 不接受的转义与 UTF-16 代理对）。
fn unescape_js_string(raw: &str) -> String {
    let chars: Vec<char> = raw.chars().collect();
    let mut out = String::with_capacity(raw.len());
    let mut index = 0usize;
    while index < chars.len() {
        let ch = chars[index];
        if ch != '\\' || index + 1 >= chars.len() {
            out.push(ch);
            index += 1;
            continue;
        }
        let next = chars[index + 1];
        match next {
            '"' => {
                out.push('"');
                index += 2;
            }
            '\\' => {
                out.push('\\');
                index += 2;
            }
            '/' => {
                out.push('/');
                index += 2;
            }
            'n' => {
                out.push('\n');
                index += 2;
            }
            'r' => {
                out.push('\r');
                index += 2;
            }
            't' => {
                out.push('\t');
                index += 2;
            }
            'b' => {
                out.push('\u{0008}');
                index += 2;
            }
            'f' => {
                out.push('\u{000C}');
                index += 2;
            }
            'u' => {
                let parse_hex = |start: usize| -> Option<u32> {
                    if start + 4 > chars.len() {
                        return None;
                    }
                    let hex: String = chars[start..start + 4].iter().collect();
                    u32::from_str_radix(&hex, 16).ok()
                };
                if let Some(high) = parse_hex(index + 2) {
                    if (0xD800..=0xDBFF).contains(&high)
                        && chars.get(index + 6) == Some(&'\\')
                        && chars.get(index + 7) == Some(&'u')
                    {
                        if let Some(low) = parse_hex(index + 8) {
                            if (0xDC00..=0xDFFF).contains(&low) {
                                let code = 0x1_0000 + ((high - 0xD800) << 10) + (low - 0xDC00);
                                if let Some(ch) = char::from_u32(code) {
                                    out.push(ch);
                                    index += 12;
                                    continue;
                                }
                            }
                        }
                    }
                    if let Some(ch) = char::from_u32(high) {
                        out.push(ch);
                        index += 6;
                        continue;
                    }
                }
                out.push('u');
                index += 2;
            }
            other => {
                out.push(other);
                index += 2;
            }
        }
    }
    out
}

/// 在普通 JSON 文本中查找非空的 `"roomInfo"` 对象。
fn find_room_info_json(text: &str) -> Option<Value> {
    let mut search_from = 0usize;
    while let Some(offset) = text[search_from..].find("\"roomInfo\"") {
        let key_end = search_from + offset + "\"roomInfo\"".len();
        let rest = text[key_end..].trim_start();
        let Some(rest) = rest.strip_prefix(':') else {
            search_from = key_end;
            continue;
        };
        let rest = rest.trim_start();
        if rest.starts_with('{') {
            if let Some(end) = balanced_json_end(rest) {
                if let Ok(value) = serde_json::from_str::<Value>(&rest[..end]) {
                    if metadata_from_room_info(&value).is_some() {
                        return Some(value);
                    }
                }
            }
        }
        search_from = key_end;
    }
    None
}

fn balanced_json_end(input: &str) -> Option<usize> {
    let bytes = input.as_bytes();
    if bytes.first() != Some(&b'{') {
        return None;
    }
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escaped = false;
    for (index, &byte) in bytes.iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(index + 1);
                }
            }
            _ => {}
        }
    }
    None
}

/// 原始 HTML 转义串兜底：定位 `\"roomInfo\":{...}` 并反转义解析。
fn find_escaped_room_info(html: &str) -> Option<Value> {
    const MARKER: &str = "\\\"roomInfo\\\":";
    let mut search_from = 0usize;
    while let Some(offset) = html[search_from..].find(MARKER) {
        let value_start = search_from + offset + MARKER.len();
        let rest = html[value_start..].trim_start();
        if rest.starts_with('{') {
            if let Some(end) = balanced_escaped_brace_end(rest) {
                let raw = &rest[..end];
                let decoded = serde_json::from_str::<String>(&format!("\"{raw}\""))
                    .unwrap_or_else(|_| unescape_js_string(raw));
                if let Ok(value) = serde_json::from_str::<Value>(&decoded) {
                    if metadata_from_room_info(&value).is_some() {
                        return Some(value);
                    }
                }
            }
        }
        search_from = value_start;
    }
    None
}

fn balanced_escaped_brace_end(input: &str) -> Option<usize> {
    let bytes = input.as_bytes();
    if bytes.first() != Some(&b'{') {
        return None;
    }
    let mut depth = 0i32;
    let mut in_string = false;
    let mut index = 0usize;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'\\' && index + 1 < bytes.len() {
            let next = bytes[index + 1];
            if next == b'"' {
                in_string = !in_string;
            }
            index += 2;
            continue;
        }
        if !in_string {
            match byte {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(index + 1);
                    }
                }
                _ => {}
            }
        }
        index += 1;
    }
    None
}

/// 解析视频/图文分享页 HTML 中的 `window._ROUTER_DATA`。
#[cfg(test)]
pub(crate) fn parse_share_html(html: &str) -> Option<DouyinMetadata> {
    parse_share_html_with_covers(html).map(|(metadata, _)| metadata)
}

/// 解析视频/图文分享页，并返回按优先级排列的全部封面候选 URL（首个 CDN 主机失败时重试）。
pub(crate) fn parse_share_html_with_covers(html: &str) -> Option<(DouyinMetadata, Vec<String>)> {
    let router = extract_router_data(html)?;
    parse_share_router_data(&router)
}

fn extract_router_data(html: &str) -> Option<Value> {
    const MARKER: &str = "window._ROUTER_DATA";
    let marker_at = html.find(MARKER)?;
    let rest = &html[marker_at + MARKER.len()..];
    let equals_at = rest.find('=')?;
    let rest = rest[equals_at + 1..].trim_start();
    let end = rest.find("</script>").unwrap_or(rest.len());
    let json_text = rest[..end].trim().trim_end_matches(';').trim();
    serde_json::from_str(json_text).ok()
}

fn parse_share_router_data(router: &Value) -> Option<(DouyinMetadata, Vec<String>)> {
    let loader = router.get("loaderData")?;
    let map = loader.as_object()?;
    for page in map.values() {
        if let Some(list) = page
            .pointer("/videoInfoRes/item_list")
            .and_then(Value::as_array)
        {
            for item in list {
                if let Some(parsed) = metadata_from_share_item(item) {
                    return Some(parsed);
                }
            }
        }
        if let Some(list) = page.get("item_list").and_then(Value::as_array) {
            for item in list {
                if let Some(parsed) = metadata_from_share_item(item) {
                    return Some(parsed);
                }
            }
        }
        if let Some(item) = page.get("aweme_detail") {
            if let Some(parsed) = metadata_from_share_item(item) {
                return Some(parsed);
            }
        }
        if let Some(list) = page.get("aweme_list").and_then(Value::as_array) {
            for item in list {
                if let Some(parsed) = metadata_from_share_item(item) {
                    return Some(parsed);
                }
            }
        }
    }
    None
}

fn metadata_from_share_item(item: &Value) -> Option<(DouyinMetadata, Vec<String>)> {
    if !item.is_object() {
        return None;
    }
    let desc = item
        .get("desc")
        .and_then(Value::as_str)
        .map(clean_text)
        .unwrap_or_default();
    let author = item
        .pointer("/author/nickname")
        .and_then(Value::as_str)
        .map(clean_text)
        .unwrap_or_default();
    let video = item.get("video");
    let duration_ms = video
        .and_then(|video| video.get("duration"))
        .and_then(value_as_u64)
        .or_else(|| item.get("duration").and_then(value_as_u64))
        .unwrap_or(0);
    let mut cover_candidates: Vec<String> = Vec::new();
    if let Some(video) = video {
        for key in ["cover", "origin_cover", "dynamic_cover", "raw_cover"] {
            if let Some(value) = video.get(key) {
                push_unique_urls(&mut cover_candidates, urls_from_value(value));
            }
        }
    }
    if cover_candidates.is_empty() {
        for key in ["images", "image_infos"] {
            if let Some(images) = item.get(key).and_then(Value::as_array) {
                for image in images {
                    push_unique_urls(&mut cover_candidates, urls_from_value(image));
                }
            }
        }
    }
    if cover_candidates.is_empty() {
        if let Some(cover) = item.get("cover") {
            push_unique_urls(&mut cover_candidates, urls_from_value(cover));
        }
    }
    let cover_url = cover_candidates.first().cloned();
    let aweme_id =
        value_as_string(item.get("aweme_id")).or_else(|| value_as_string(item.get("group_id_str")));
    if desc.is_empty() && author.is_empty() && cover_url.is_none() {
        return None;
    }
    let metadata = DouyinMetadata {
        title: desc,
        author,
        cover_url,
        duration_ms,
        live: false,
        live_status: None,
        live_viewers: None,
        aweme_id,
        web_rid: None,
    };
    Some((metadata, cover_candidates))
}
