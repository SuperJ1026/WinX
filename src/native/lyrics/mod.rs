//! 本地同步歌词解析与读取。
//!
//! Windows SMTC 不提供歌词接口；酷狗桌面端会把已播放歌曲的歌词缓存在本地
//! `LyricPath` 目录（`KuGou.ini` 中配置）中，格式为加密的 `.krc` 或纯文本 `.lrc`。
//! 本模块只在媒体工作线程中按「歌手 + 标题」匹配缓存文件并离线解析，不访问网络：
//! - `.krc`：跳过前 4 字节 `krc1`，其余字节与固定 16 字节密钥循环异或后 zlib 解压；
//!   正文是行级/逐字时间戳的文本，同时可通过 `[total:毫秒]` 拿到歌曲总时长；
//! - `.lrc`：解析标准 `[mm:ss.xx]` 行时间戳（支持多时间标签、`[offset]`）。
//!
//! 解析结果为 [`Lyrics`]（按开始时间排序的 [`LyricLine`]），播放/进度回退逻辑可同时用它
//! 确定总时长与当前歌词行。

pub(super) mod anim;
pub(super) mod overlay;

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use flate2::read::ZlibDecoder;

/// 一行歌词内的逐字/逐词时间片段（绝对时间与行内字符范围）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LyricWord {
    /// 该字/词开始时间（毫秒，绝对时间轴）。
    pub start_ms: u64,
    /// 该字/词结束时间（毫秒，绝对时间轴）。
    pub end_ms: u64,
    /// 在整行文本中的起始字符索引（按 Unicode 字符计）。
    pub char_start: usize,
    /// 结束字符索引（不含）。
    pub char_end: usize,
}

/// 一行同步歌词。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LyricLine {
    /// 该行开始显示的时间（毫秒）。
    pub start_ms: u64,
    /// 该行结束时间（毫秒，来自 KRC 行时长或下一行/LRC 估算）。
    pub end_ms: u64,
    /// 去掉逐字时间标签后的歌词文本。
    pub text: String,
    /// 逐字/逐词时间片段（KRC/QRC 提供；LRC 等标准行歌词为空，由界面按行时间均匀扫描）。
    pub words: Vec<LyricWord>,
}

/// 一首歌的同步歌词文档。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lyrics {
    /// 歌曲总时长（毫秒）；可能来自 KRC 元数据或最后一行推算。
    pub total_ms: Option<u64>,
    /// 按 `start_ms` 升序排列的歌词行。
    pub lines: Vec<LyricLine>,
}

/// 从本地缓存读取到的歌词及其文件时间戳。
#[derive(Clone, Debug)]
pub struct LoadedLyrics {
    /// 解析后的同步歌词。
    pub lyrics: Lyrics,
    /// 歌词缓存文件的最后修改时间（酷狗在歌曲开始播放时会更新该文件），
    /// 可用于在 SMTC 缺少时间轴时估算当前播放位置。
    pub modified: Option<SystemTime>,
}

impl Lyrics {
    /// 返回 `position_ms` 时刻所在的歌词行：开始时间不晚于当前位置的最后一行。
    ///
    /// 前奏（第一行开始前）返回 `None`；最后一行开始后会持续返回最后一行直到切歌。
    pub fn line_at(&self, position_ms: u64) -> Option<&LyricLine> {
        let index = self
            .lines
            .partition_point(|line| line.start_ms <= position_ms);
        if index == 0 {
            None
        } else {
            Some(&self.lines[index - 1])
        }
    }

    /// 返回 `position_ms` 时刻应显示的歌词文本（无歌词行时返回 `None`）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn current_text(&self, position_ms: u64) -> Option<&str> {
        self.line_at(position_ms).map(|line| line.text.as_str())
    }

    /// 用于进度条回退的总时长（毫秒）：优先显式总时长，否则取最后一行结束时间。
    pub fn duration_ms(&self) -> Option<u64> {
        self.total_ms.filter(|ms| *ms > 0).or_else(|| {
            self.lines
                .last()
                .map(|line| line.end_ms)
                .filter(|ms| *ms > 0)
        })
    }
}

/// 酷狗 KRC 文件解密使用的固定 16 字节异或密钥。
const KRC_KEY: [u8; 16] = [
    64, 71, 97, 119, 94, 50, 116, 71, 81, 54, 49, 45, 206, 210, 110, 105,
];

/// 解密 `.krc` 字节流并返回解压后的 UTF-8 文本字节（可能带 BOM）。
///
/// 文件必须以 `krc1` 开头；从偏移 4 开始与 [`KRC_KEY`] 循环异或，再按 zlib 解压。
pub fn decode_krc_bytes(bytes: &[u8]) -> Result<Vec<u8>, String> {
    if bytes.len() < 8 || &bytes[..4] != b"krc1" {
        return Err("不是有效的 krc1 歌词文件".to_string());
    }
    let mut decoded = Vec::with_capacity(bytes.len() - 4);
    for (index, byte) in bytes[4..].iter().enumerate() {
        decoded.push(byte ^ KRC_KEY[index % KRC_KEY.len()]);
    }
    let mut text = Vec::new();
    let mut decoder = ZlibDecoder::new(decoded.as_slice());
    std::io::Read::read_to_end(&mut decoder, &mut text)
        .map_err(|error| format!("解压 KRC 歌词失败：{error}"))?;
    Ok(text)
}

/// 解析解密后的 KRC 文本。
///
/// 支持段落元数据（`[ti:]`、`[ar:]`、`[total:毫秒]` 等）与形如
/// `[start_ms,duration_ms]<word_offset,word_duration,0>歌词` 的行；逐字标签会被转换为
/// [`LyricWord`] 时间片段并保留整行文本与行时间。`[total:0]` 或缺失时用最后一行的结束时间推算总时长。
pub fn parse_krc_text(text: &str) -> Option<Lyrics> {
    let text = text.trim_start_matches('\u{feff}');
    let mut meta_total: Option<u64> = None;
    let mut timed: Vec<(u64, u64, String, Vec<LyricWord>)> = Vec::new();

    for line in text.lines() {
        let line = line.trim_end_matches('\r').trim_start();
        if !line.starts_with('[') {
            continue;
        }
        let Some(close) = line.find(']') else {
            continue;
        };
        let header = &line[1..close];
        if let Some(value) = header.strip_prefix("total:") {
            if let Ok(ms) = value.trim().parse::<u64>() {
                if ms > 0 {
                    meta_total = Some(ms);
                }
            }
            continue;
        }
        let Some((start_text, duration_text)) = header.split_once(',') else {
            continue;
        };
        let (Ok(start_ms), Ok(duration_ms)) = (
            start_text.trim().parse::<u64>(),
            duration_text.trim().parse::<u64>(),
        ) else {
            continue;
        };
        let (lyric, words) = parse_word_tagged_line(&line[close + 1..], start_ms, '<', '>');
        if lyric.is_empty() {
            continue;
        }
        timed.push((start_ms, start_ms.saturating_add(duration_ms), lyric, words));
    }

    if timed.is_empty() {
        return None;
    }
    timed.sort_by_key(|entry| entry.0);
    let lines: Vec<LyricLine> = timed
        .into_iter()
        .map(|(start_ms, end_ms, text, words)| LyricLine {
            start_ms,
            end_ms,
            text,
            words,
        })
        .collect();
    let inferred_total = lines.last().map(|line| line.end_ms).filter(|ms| *ms > 0);
    Some(Lyrics {
        total_ms: meta_total.or(inferred_total),
        lines,
    })
}

/// 解析带逐字时间标签的一行歌词（KRC `<offset,duration[,extra]>` 或 QRC `(start,duration)`）。
///
/// 标签内偏移相对本行开始时间；返回去掉标签后的文本与对应 [`LyricWord`] 列表。
/// 非数字/非时间标签（例如正文中的普通括号）会按原样保留。
pub(crate) fn parse_word_tagged_line(
    raw: &str,
    line_start_ms: u64,
    open: char,
    close: char,
) -> (String, Vec<LyricWord>) {
    parse_word_tagged_line_with_offsets(raw, line_start_ms, open, close, false)
}

/// 与 [`parse_word_tagged_line`] 相同，但可指定标签内偏移是否已是绝对时间轴（网易云 YRC 两种写法兼容）。
fn parse_word_tagged_line_with_offsets(
    raw: &str,
    line_start_ms: u64,
    open: char,
    close: char,
    offsets_absolute: bool,
) -> (String, Vec<LyricWord>) {
    let mut output = String::with_capacity(raw.len());
    let mut words: Vec<LyricWord> = Vec::new();
    let mut chars = raw.chars().peekable();
    let mut char_count = 0usize;
    let mut pending: Option<(u64, u64)> = None;
    let mut active: Option<LyricWord> = None;

    let finalize = |active: &mut Option<LyricWord>, words: &mut Vec<LyricWord>, char_end: usize| {
        if let Some(mut word) = active.take() {
            word.char_end = char_end;
            if word.char_end > word.char_start {
                words.push(word);
            }
        }
    };

    while let Some(ch) = chars.next() {
        if ch == open {
            let mut inner = String::new();
            let mut closed = false;
            for inner_ch in chars.by_ref() {
                if inner_ch == close {
                    closed = true;
                    break;
                }
                inner.push(inner_ch);
            }
            if closed {
                if let Some((offset, duration)) = parse_word_tag(&inner) {
                    finalize(&mut active, &mut words, char_count);
                    let start = if offsets_absolute {
                        offset
                    } else {
                        line_start_ms.saturating_add(offset)
                    };
                    pending = Some((start, start.saturating_add(duration).max(start + 1)));
                    continue;
                }
            }
            // 非法或未闭合的标签按普通文本保留。
            for literal_ch in std::iter::once(open)
                .chain(inner.chars())
                .chain(closed.then_some(close))
            {
                output.push(literal_ch);
                char_count += 1;
                if let Some((start_ms, end_ms)) = pending {
                    match active.as_mut() {
                        Some(word) => word.char_end = char_count,
                        None => {
                            active = Some(LyricWord {
                                start_ms,
                                end_ms,
                                char_start: char_count - 1,
                                char_end: char_count,
                            });
                        }
                    }
                }
            }
            continue;
        }
        output.push(ch);
        char_count += 1;
        if let Some((start_ms, end_ms)) = pending {
            match active.as_mut() {
                Some(word) => word.char_end = char_count,
                None => {
                    active = Some(LyricWord {
                        start_ms,
                        end_ms,
                        char_start: char_count - 1,
                        char_end: char_count,
                    });
                }
            }
        }
    }
    finalize(&mut active, &mut words, char_count);

    let trimmed = output.trim();
    let leading_chars = output.chars().take_while(|ch| ch.is_whitespace()).count();
    let trimmed_chars = trimmed.chars().count();
    for word in &mut words {
        word.char_start = word
            .char_start
            .saturating_sub(leading_chars)
            .min(trimmed_chars);
        word.char_end = word
            .char_end
            .saturating_sub(leading_chars)
            .min(trimmed_chars);
    }
    words.retain(|word| word.char_start < word.char_end);
    (trimmed.to_string(), words)
}

fn parse_word_tag(inner: &str) -> Option<(u64, u64)> {
    let mut parts = inner.split(',');
    let offset = parts.next()?.trim().parse::<u64>().ok()?;
    let duration = parts.next()?.trim().parse::<u64>().ok()?;
    if let Some(rest) = parts.next() {
        let rest = rest.trim();
        if !rest.is_empty() && rest.parse::<u64>().is_err() {
            return None;
        }
    }
    Some((offset, duration))
}

/// 判断一行 YRC 的括号时间是否已采用绝对时间轴。
///
/// 网易云 YRC 不同来源/版本既有 `[start,dur](start,dur,0)字`（括号内为绝对毫秒），
/// 也有 `(0,dur,0)字`（相对行首）写法；以首个括号偏移相对行首的位置自动判别。
fn yrc_uses_absolute_offsets(body: &str, line_start_ms: u64, line_duration_ms: u64) -> bool {
    if line_start_ms == 0 {
        return false;
    }
    let Some(open) = body.find('(') else {
        return false;
    };
    let rest = &body[open + 1..];
    let Some(close) = rest.find(')') else {
        return false;
    };
    let Some((offset, _)) = parse_word_tag(&rest[..close]) else {
        return false;
    };
    if offset == 0 {
        return false;
    }
    offset >= line_start_ms.saturating_sub(50)
        && offset
            <= line_start_ms
                .saturating_add(line_duration_ms.max(1))
                .saturating_add(50)
}

/// 解析网易云 YRC 逐字歌词文本（`[start_ms,duration_ms](word_time,duration[,extra])字...`）。
///
/// 兼容括号内为绝对时间轴或相对行首偏移两种写法；解析出的 [`LyricWord`] 统一为绝对时间。
pub fn parse_netease_yrc_text(text: &str, total_ms: Option<u64>) -> Option<Lyrics> {
    let text = text.trim_start_matches('\u{feff}');
    let mut timed: Vec<(u64, u64, String, Vec<LyricWord>)> = Vec::new();
    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r').trim_start();
        let Some(rest) = line.strip_prefix('[') else {
            continue;
        };
        let Some(close) = rest.find(']') else {
            continue;
        };
        let header = &rest[..close];
        let Some((start_text, duration_text)) = header.split_once(',') else {
            continue;
        };
        let (Ok(start_ms), Ok(duration_ms)) = (
            start_text.trim().parse::<u64>(),
            duration_text.trim().parse::<u64>(),
        ) else {
            continue;
        };
        let body = &rest[close + 1..];
        let absolute = yrc_uses_absolute_offsets(body, start_ms, duration_ms);
        let (lyric, words) =
            parse_word_tagged_line_with_offsets(body, start_ms, '(', ')', absolute);
        if lyric.is_empty() {
            continue;
        }
        timed.push((start_ms, start_ms.saturating_add(duration_ms), lyric, words));
    }
    if timed.is_empty() {
        return None;
    }
    timed.sort_by_key(|entry| entry.0);
    let mut lines: Vec<LyricLine> = timed
        .into_iter()
        .map(|(start_ms, end_ms, text, words)| LyricLine {
            start_ms,
            end_ms,
            text,
            words,
        })
        .collect();
    let total = total_ms
        .filter(|ms| *ms > 0)
        .or_else(|| lines.last().map(|line| line.end_ms).filter(|ms| *ms > 0));
    for index in 0..lines.len() {
        if lines[index].end_ms <= lines[index].start_ms {
            lines[index].end_ms = lines
                .get(index + 1)
                .map(|next| next.start_ms)
                .or(total)
                .unwrap_or(lines[index].start_ms.saturating_add(5000))
                .max(lines[index].start_ms.saturating_add(1));
        }
    }
    Some(Lyrics {
        total_ms: total,
        lines,
    })
}

/// 解析标准 LRC 文本。
///
/// 支持一行多个时间标签、`[mm:ss.xx]` / `[mm:ss.xxx]` / `[mm:ss:xx]` 时间格式、
/// `[offset:毫秒]` 偏移以及 `[total:毫秒]` / `[length:mm:ss]` 总时长。空歌词行会被跳过。
pub fn parse_lrc_text(text: &str) -> Option<Lyrics> {
    let text = text.trim_start_matches('\u{feff}');
    let mut offset_ms: i64 = 0;
    let mut meta_total: Option<u64> = None;
    let mut raw: Vec<(u64, String)> = Vec::new();

    for line in text.lines() {
        let trimmed = line.trim_end_matches('\r').trim_start();
        if !trimmed.starts_with('[') {
            continue;
        }
        if let Some(close) = trimmed.find(']') {
            let tag = &trimmed[1..close];
            if let Some(value) = tag.strip_prefix("offset:") {
                if let Ok(parsed) = value.trim().parse::<i64>() {
                    offset_ms = parsed;
                }
            } else if let Some(value) = tag.strip_prefix("total:") {
                if let Ok(parsed) = value.trim().parse::<u64>() {
                    if parsed > 0 {
                        meta_total = Some(parsed);
                    }
                }
            } else if let Some(value) = tag.strip_prefix("length:") {
                if let Some(parsed) = parse_lrc_time(value.trim()) {
                    if parsed > 0 {
                        meta_total = Some(parsed);
                    }
                }
            }
        }

        let mut rest = trimmed;
        let mut times = Vec::new();
        while rest.starts_with('[') {
            let Some(close) = rest.find(']') else {
                break;
            };
            let Some(time_ms) = parse_lrc_time(&rest[1..close]) else {
                break;
            };
            times.push(time_ms);
            rest = &rest[close + 1..];
        }
        if times.is_empty() {
            continue;
        }
        let lyric = rest.trim().to_string();
        if lyric.is_empty() {
            continue;
        }
        for time_ms in times {
            raw.push((apply_lrc_offset(time_ms, offset_ms), lyric.clone()));
        }
    }

    if raw.is_empty() {
        return None;
    }
    raw.sort_by_key(|entry| entry.0);
    let mut lines = Vec::with_capacity(raw.len());
    for index in 0..raw.len() {
        let start_ms = raw[index].0;
        let next_start = raw.get(index + 1).map(|entry| entry.0);
        let end_ms = match next_start {
            Some(next) if next > start_ms => next,
            _ => meta_total
                .unwrap_or(start_ms.saturating_add(5000))
                .max(start_ms.saturating_add(1)),
        };
        lines.push(LyricLine {
            start_ms,
            end_ms,
            text: raw[index].1.clone(),
            words: Vec::new(),
        });
    }
    let inferred_total = lines.last().map(|line| line.end_ms).filter(|ms| *ms > 0);
    Some(Lyrics {
        total_ms: meta_total.or(inferred_total),
        lines,
    })
}

/// 解析网易云歌词文本：同时兼容标准 LRC 行与网易云接口/缓存中的 JSON 行
/// （`{"t":毫秒,"c":[{"tx":"片段"},...]} `）。
///
/// 网易云会在一首歌词开头混入 JSON 格式的作词/作曲/编曲信息行，其余是标准
/// `[mm:ss.xx]歌词` 行；这里先把 JSON 行转换成等价的 LRC 行再复用
/// [`parse_lrc_text`]，从而共用多时间标签、`[offset]` 等解析逻辑。`total_ms`
/// 来自曲目元数据时长（SMTC 没有总时长）并覆盖歌词最后一行的推算值。
pub fn parse_netease_lrc_text(text: &str, total_ms: Option<u64>) -> Option<Lyrics> {
    let mut converted = String::with_capacity(text.len() + 128);
    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.starts_with('{') {
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) {
                if let Some(start_ms) = value.get("t").and_then(serde_json::Value::as_u64) {
                    let lyric = value
                        .get("c")
                        .and_then(serde_json::Value::as_array)
                        .map(|parts| {
                            parts
                                .iter()
                                .filter_map(|part| {
                                    part.get("tx").and_then(serde_json::Value::as_str)
                                })
                                .collect::<String>()
                        })
                        .unwrap_or_default();
                    let seconds = start_ms / 1000;
                    let millis = start_ms % 1000;
                    converted.push_str(&format!(
                        "[{:02}:{:02}.{:03}]{}\n",
                        seconds / 60,
                        seconds % 60,
                        millis,
                        lyric.trim()
                    ));
                    continue;
                }
            }
        }
        converted.push_str(line);
        converted.push('\n');
    }
    let mut lyrics = parse_lrc_text(&converted)?;
    if let Some(total) = total_ms.filter(|total| *total > 0) {
        lyrics.total_ms = Some(total);
    }
    Some(lyrics)
}

/// 解析 LRC 时间标签（`mm:ss`、`mm:ss.xx`、`mm:ss.xxx` 或旧式 `mm:ss:xx`）。
fn parse_lrc_time(tag: &str) -> Option<u64> {
    let (minutes_text, rest) = tag.split_once(':')?;
    if minutes_text.is_empty() || !minutes_text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let minutes = minutes_text.parse::<u64>().ok()?;
    let (seconds_text, fraction) = match rest.split_once('.') {
        Some((seconds, fraction)) => (seconds, fraction),
        None => match rest.split_once(':') {
            Some((seconds, fraction)) => (seconds, fraction),
            None => (rest, ""),
        },
    };
    if seconds_text.is_empty() || !seconds_text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let seconds = seconds_text.parse::<u64>().ok()?;
    let millis = if fraction.is_empty() {
        0
    } else {
        if !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let value = fraction.parse::<u64>().ok()?;
        match fraction.len() {
            1 => value.saturating_mul(100),
            2 => value.saturating_mul(10),
            3 => value,
            length => {
                let divisor = 10u64.saturating_pow(length.saturating_sub(3) as u32);
                value / divisor.max(1)
            }
        }
    };
    Some(
        minutes
            .checked_mul(60)?
            .checked_add(seconds)?
            .checked_mul(1000)?
            .saturating_add(millis),
    )
}

fn apply_lrc_offset(ms: u64, offset_ms: i64) -> u64 {
    if offset_ms >= 0 {
        ms.saturating_add(offset_ms as u64)
    } else {
        ms.saturating_sub(offset_ms.unsigned_abs())
    }
}

/// 尝试把字节文本解码为字符串：识别 UTF-16LE/BE BOM、无 BOM 的 UTF-16 以及 UTF-8 BOM。
fn decode_text_bytes(bytes: &[u8]) -> String {
    fn decode_utf16(data: &[u8], little_endian: bool) -> String {
        let units: Vec<u16> = data
            .chunks_exact(2)
            .map(|chunk| {
                if little_endian {
                    u16::from_le_bytes([chunk[0], chunk[1]])
                } else {
                    u16::from_be_bytes([chunk[0], chunk[1]])
                }
            })
            .collect();
        String::from_utf16_lossy(&units)
    }

    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return decode_utf16(rest, true);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return decode_utf16(rest, false);
    }
    if bytes.len() >= 4 && bytes.len() % 2 == 0 {
        let pairs = bytes.len() / 2;
        let odd_nul = bytes
            .iter()
            .skip(1)
            .step_by(2)
            .filter(|byte| **byte == 0)
            .count();
        if odd_nul * 4 >= pairs * 3 {
            return decode_utf16(bytes, true);
        }
        let even_nul = bytes.iter().step_by(2).filter(|byte| **byte == 0).count();
        if even_nul * 4 >= pairs * 3 {
            return decode_utf16(bytes, false);
        }
    }
    String::from_utf8_lossy(bytes)
        .trim_start_matches('\u{feff}')
        .to_string()
}

/// 从酷狗缓存文件名解析 `(歌手, 标题)`。
///
/// 酷狗歌词文件名格式为 `歌手 - 标题-32位十六进制哈希-歌曲ID-序号.krc|.lrc`。
fn parse_kugou_lyric_name(file_name: &str) -> Option<(String, String)> {
    let stem = match file_name.rsplit_once('.') {
        Some((stem, extension))
            if extension.eq_ignore_ascii_case("krc") || extension.eq_ignore_ascii_case("lrc") =>
        {
            stem
        }
        _ => file_name,
    };
    let bytes = stem.as_bytes();
    let mut hash_dash = None;
    let mut index = 0usize;
    while index + 34 <= bytes.len() {
        if bytes[index] == b'-'
            && bytes[index + 1..index + 33]
                .iter()
                .all(|byte| byte.is_ascii_hexdigit())
            && bytes[index + 33] == b'-'
        {
            hash_dash = Some(index);
            break;
        }
        index += 1;
    }
    let end = hash_dash?;
    let display = &stem[..end];
    let (artist, title) = display.split_once(" - ")?;
    let artist = artist.trim();
    let title = title.trim();
    if artist.is_empty() || title.is_empty() {
        None
    } else {
        Some((artist.to_string(), title.to_string()))
    }
}

/// 计算缓存条目与当前曲目的匹配分数：仅标题相同返回 0（避免匹配到同名翻唱），
/// 歌手也能匹配（精确或包含/分隔符拆分后命中）时返回 2 或 3。
fn lyric_match_score(
    file_artist: &str,
    file_title: &str,
    want_artist: &str,
    want_title: &str,
) -> u8 {
    let file_title_lower = file_title.trim().to_lowercase();
    let want_title_lower = want_title.trim().to_lowercase();
    if file_title_lower.is_empty() || file_title_lower != want_title_lower {
        return 0;
    }
    let file_artist_lower = file_artist.trim().to_lowercase();
    let want_artist_lower = want_artist.trim().to_lowercase();
    if want_artist_lower.is_empty() || file_artist_lower == want_artist_lower {
        return 3;
    }
    let contains = |left: &str, right: &str| {
        !left.is_empty() && !right.is_empty() && (left.contains(right) || right.contains(left))
    };
    let split_hit = |combined: &str, other: &str| {
        combined
            .split(['、', '/', '&', ',', '，'])
            .map(str::trim)
            .any(|part| contains(part, other))
    };
    if contains(&file_artist_lower, &want_artist_lower)
        || split_hit(&file_artist_lower, &want_artist_lower)
        || split_hit(&want_artist_lower, &file_artist_lower)
    {
        2
    } else {
        0
    }
}

fn kugou_lyric_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let Some(appdata) = std::env::var_os("APPDATA") else {
        return dirs;
    };
    let Ok(entries) = std::fs::read_dir(PathBuf::from(appdata)) else {
        return dirs;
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
        let ini = path.join("KuGou.ini");
        if let Ok(bytes) = std::fs::read(&ini) {
            let text = decode_text_bytes(&bytes);
            for line in text.lines() {
                let Some((key, value)) = line.trim().split_once('=') else {
                    continue;
                };
                if key.trim().eq_ignore_ascii_case("LyricPath") {
                    let raw = value.trim();
                    if !raw.is_empty() {
                        let candidate = PathBuf::from(raw);
                        if candidate.is_dir() {
                            dirs.push(candidate);
                        }
                    }
                }
            }
        }
        let fallback = path.join("Lyric");
        if fallback.is_dir() {
            dirs.push(fallback);
        }
    }
    dirs.sort();
    dirs.dedup();
    dirs
}

/// 按曲目标题与歌手从酷狗本地歌词缓存读取并解析同步歌词。
///
/// 只做本地文件读取，不发网络请求；未安装酷狗、路径不可用或未命中缓存时返回 `None`。
/// 同时返回缓存文件的修改时间，供无 SMTC 时间轴的播放器估算初始播放位置。
pub fn load_local_lyrics(title: &str, artist: &str) -> Option<LoadedLyrics> {
    let title = title.trim();
    let artist = artist.trim();
    if title.is_empty() {
        return None;
    }
    let mut best: Option<(u8, SystemTime, PathBuf)> = None;
    for dir in kugou_lyric_dirs() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let extension = path
                .extension()
                .and_then(|extension| extension.to_str())
                .map(|extension| extension.to_ascii_lowercase());
            if !matches!(extension.as_deref(), Some("krc") | Some("lrc")) {
                continue;
            }
            let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let Some((file_artist, file_title)) = parse_kugou_lyric_name(file_name) else {
                continue;
            };
            let score = lyric_match_score(&file_artist, &file_title, artist, title);
            if score == 0 {
                continue;
            }
            let modified = entry
                .metadata()
                .ok()
                .and_then(|metadata| metadata.modified().ok())
                .unwrap_or(UNIX_EPOCH);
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
    let (_, modified, path) = best?;
    let bytes = std::fs::read(&path).ok()?;
    let lyrics = if path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("krc"))
    {
        decode_krc_bytes(&bytes)
            .ok()
            .and_then(|decoded| parse_krc_text(&decode_text_bytes(&decoded)))
    } else {
        parse_lrc_text(&decode_text_bytes(&bytes))
    }?;
    if lyrics.lines.is_empty() {
        None
    } else {
        Some(LoadedLyrics {
            lyrics,
            modified: (modified != UNIX_EPOCH).then_some(modified),
        })
    }
}

/// 生成调试/模拟媒体使用的示例同步歌词（覆盖整首歌时长）。
pub fn mock_lyrics(total_ms: u64) -> Lyrics {
    const SAMPLES: [&str; 4] = [
        "夜色落在窗台 风把旋律吹来",
        "街灯一盏一盏 慢慢亮起来",
        "耳机里的节拍 跟着心跳摇摆",
        "把没说完的话 交给这段独白",
    ];
    let intro_ms = 8_000u64;
    let step_ms = 12_000u64;
    let mut lines = Vec::new();
    if total_ms > intro_ms {
        let mut index = 0usize;
        loop {
            let start_ms = intro_ms + step_ms * index as u64;
            if start_ms >= total_ms {
                break;
            }
            let end_ms = (start_ms + step_ms).min(total_ms);
            lines.push(LyricLine {
                start_ms,
                end_ms,
                text: SAMPLES[index % SAMPLES.len()].to_string(),
                words: Vec::new(),
            });
            index += 1;
        }
    }
    Lyrics {
        total_ms: Some(total_ms),
        lines,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::Write;

    fn encode_krc(text: &str) -> Vec<u8> {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(text.as_bytes()).unwrap();
        let compressed = encoder.finish().unwrap();
        let mut file = Vec::with_capacity(compressed.len() + 4);
        file.extend_from_slice(b"krc1");
        for (index, byte) in compressed.iter().enumerate() {
            file.push(byte ^ KRC_KEY[index % KRC_KEY.len()]);
        }
        file
    }

    #[test]
    fn parses_krc_with_word_tags_and_total_metadata() {
        let text = "\u{feff}[id:$123]\n[ti:遇见]\n[total:191503]\n\
                    [0,331]<0,30,0>Z<30,30,0>k<60,30,0>aaai\n\
                    [7445,2918]<0,435,0>Falling <435,744,0>leaves\n\
                    [10363,3340]<0,384,0>Like <384,379,0>my";
        let lyrics = parse_krc_text(text).unwrap();
        assert_eq!(lyrics.total_ms, Some(191_503));
        assert_eq!(lyrics.lines.len(), 3);
        assert_eq!(lyrics.lines[0].text, "Zkaaai");
        assert_eq!(lyrics.lines[1].text, "Falling leaves");
        // KRC 逐字标签解析为真实词级时间片段（相对行起点转为绝对时间）。
        let words = &lyrics.lines[1].words;
        assert_eq!(words.len(), 2);
        assert_eq!(words[0].char_start, 0);
        assert_eq!(words[0].char_end, 8);
        assert_eq!(words[0].start_ms, 7_445);
        assert_eq!(words[0].end_ms, 7_880);
        assert_eq!(words[1].char_start, 8);
        assert_eq!(words[1].char_end, 14);
        assert_eq!(words[1].start_ms, 7_880);
        assert_eq!(words[1].end_ms, 8_624);
        assert_eq!(lyrics.current_text(0), Some("Zkaaai"));
        assert_eq!(lyrics.current_text(8_000), Some("Falling leaves"));
        assert_eq!(lyrics.current_text(20_000), Some("Like my"));
        assert_eq!(lyrics.line_at(7_000).unwrap().start_ms, 0);
    }

    #[test]
    fn parses_netease_yrc_absolute_and_relative_word_timings() {
        let text = "[1000,2000](1000,500,0)Hello (1500,500,0)world\n\
                    [4000,1000](0,400,0)第二(400,600,0)句";
        let parsed = parse_netease_yrc_text(text, Some(10_000)).expect("应解析 YRC");
        assert_eq!(parsed.total_ms, Some(10_000));
        assert_eq!(parsed.lines.len(), 2);
        assert_eq!(parsed.lines[0].text, "Hello world");
        assert_eq!(parsed.lines[0].start_ms, 1_000);
        assert_eq!(parsed.lines[0].end_ms, 3_000);
        let absolute = &parsed.lines[0].words;
        assert_eq!(absolute.len(), 2);
        assert_eq!((absolute[0].start_ms, absolute[0].end_ms), (1_000, 1_500));
        assert_eq!((absolute[0].char_start, absolute[0].char_end), (0, 6));
        assert_eq!((absolute[1].start_ms, absolute[1].end_ms), (1_500, 2_000));
        assert_eq!((absolute[1].char_start, absolute[1].char_end), (6, 11));

        // 相对行首偏移的 YRC 行：补齐行开始时间得到绝对词级时间。
        let relative = &parsed.lines[1].words;
        assert_eq!(relative.len(), 2);
        assert_eq!((relative[0].start_ms, relative[0].end_ms), (4_000, 4_400));
        assert_eq!((relative[0].char_start, relative[0].char_end), (0, 2));
        assert_eq!((relative[1].start_ms, relative[1].end_ms), (4_400, 5_000));
        assert_eq!((relative[1].char_start, relative[1].char_end), (2, 3));
        assert_eq!(parsed.line_at(1_500).unwrap().text, "Hello world");
    }

    #[test]
    fn parses_netease_json_and_standard_lyric_lines() {
        let text = "{\"t\":0,\"c\":[{\"tx\":\"作词: \"},{\"tx\":\"A\"}]}\n{\"t\":1500,\"c\":[{\"tx\":\"Hello\"}]}\n[00:03.50]World\n[00:05.00]Again\n";
        let parsed = parse_netease_lrc_text(text, Some(200_000)).expect("应解析网易云歌词");
        assert_eq!(parsed.total_ms, Some(200_000));
        assert_eq!(parsed.lines.len(), 4);
        assert_eq!(parsed.lines[0].text, "作词: A");
        assert_eq!(parsed.lines[0].start_ms, 0);
        assert_eq!(parsed.lines[1].text, "Hello");
        assert_eq!(parsed.lines[1].start_ms, 1_500);
        assert_eq!(parsed.lines[2].text, "World");
        assert_eq!(parsed.lines[2].start_ms, 3_500);
        assert_eq!(parsed.line_at(4_000).unwrap().text, "World");
        assert_eq!(parse_netease_lrc_text("", Some(1000)), None);
        assert_eq!(parse_netease_lrc_text("[by:someone]\n", None), None);
    }

    #[test]
    fn decodes_krc_round_trip_and_infers_missing_total() {
        let krc = encode_krc("[total:0]\n[1000,500]<0,100,0>第一句\n[2000,800]<0,100,0>第二句");
        let decoded = decode_krc_bytes(&krc).unwrap();
        let lyrics = parse_krc_text(&decode_text_bytes(&decoded)).unwrap();
        assert_eq!(lyrics.total_ms, Some(2_800));
        assert_eq!(lyrics.lines.len(), 2);
        assert_eq!(lyrics.lines[1].text, "第二句");
        assert!(decode_krc_bytes(b"lrc1xxxx").is_err());
    }

    #[test]
    fn parses_lrc_multi_tags_and_offset() {
        let text = "\u{feff}[ti:海市蜃楼]\n[offset:200]\n\
                    [00:05.68][00:35.68]想要写这一首歌\n\
                    [00:10.95]关于海边和日落\n\
                    [00:01.9]前奏";
        let lyrics = parse_lrc_text(text).unwrap();
        assert_eq!(lyrics.lines.len(), 4);
        assert_eq!(lyrics.lines[0].start_ms, 2_100);
        assert_eq!(lyrics.lines[0].text, "前奏");
        assert_eq!(lyrics.lines[1].start_ms, 5_880);
        assert_eq!(lyrics.lines[2].start_ms, 11_150);
        assert_eq!(lyrics.lines[3].start_ms, 35_880);
        assert_eq!(lyrics.lines[3].text, "想要写这一首歌");
        assert_eq!(lyrics.lines.last().unwrap().end_ms, 40_880);
    }

    #[test]
    fn matches_kugou_lyric_file_names_by_artist_and_title() {
        assert_eq!(
            parse_kugou_lyric_name(
                "Zkaaai - 遇见-157bfe6ff7f6f048936e167446a7dc3f-190344480-00000000.krc"
            ),
            Some(("Zkaaai".to_string(), "遇见".to_string()))
        );
        assert_eq!(
            parse_kugou_lyric_name("邓福如 AFÜ、Suffa - 一点点喜欢-92346d72d78d3d36b667687bda4cdf72-851613633-00000000.krc"),
            Some(("邓福如 AFÜ、Suffa".to_string(), "一点点喜欢".to_string()))
        );
        assert_eq!(lyric_match_score("Zkaaai", "遇见", "Zkaaai", "遇见"), 3);
        assert_eq!(
            lyric_match_score(
                "邓福如 AFÜ、Suffa",
                "一点点喜欢",
                "邓福如 AFÜ",
                "一点点喜欢"
            ),
            2
        );
        assert_eq!(lyric_match_score("周杰伦", "遇见", "Zkaaai", "遇见"), 0);
        assert_eq!(lyric_match_score("Zkaaai", "晴天", "Zkaaai", "遇见"), 0);
    }

    #[test]
    fn decodes_utf16_config_text() {
        let mut bytes = vec![0xFF, 0xFE];
        for unit in "LyricPath=D:\\KuGou\\Lyric\\".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(
            decode_text_bytes(&bytes).trim(),
            "LyricPath=D:\\KuGou\\Lyric\\"
        );
    }

    #[test]
    fn mock_lyrics_cover_track_duration() {
        let lyrics = mock_lyrics(226_000);
        assert_eq!(lyrics.duration_ms(), Some(226_000));
        assert!(lyrics.lines.len() > 10);
        assert_eq!(lyrics.current_text(0), None);
        assert!(lyrics.current_text(75_000).is_some());
        assert_eq!(
            lyrics.current_text(226_000),
            lyrics.lines.last().map(|l| l.text.as_str())
        );
    }
}
