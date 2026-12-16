//! 网易云音乐 `cloudmusic.elog` 增量解码与播放状态机。
//!
//! 网易云桌面端的 SMTC 会话不提供时间轴、`GetTimelineProperties` 全为 0，并且当前版本
//! 主窗口/桌面歌词窗口没有可用的 MSAA/UIA 文本节点。桌面端会把播放事件写入
//! `%LOCALAPPDATA%\NetEase\CloudMusic\cloudmusic.elog`：
//!
//! - 日志按行写入，每行经过一个固定的字节替换表编码（不是强加密），换行符同样被编码；
//!   这里按字节 `0x91` 切分完整行后再解码，避免 UTF-8 多字节字符被截断；
//! - 行首 `[pid:tid:MMDD/HHMMSS:uptimeMs:LEVEL:file(line)]` 中的 `uptimeMs` 是系统启动后的
//!   毫秒数，与 `GetTickCount64()` 同一时钟，可用于把事件锚点换算成当前播放位置；
//! - 通过 `playOneTrackInPlayingList` / `checkPlayPrivilege` 获得歌曲 ID/标题/歌手/时长/封面 URL；
//!   `native播放资源load完成，开始播放` 重新锚定 0ms 并开始计时，同时读取实际可播放时长
//!   `songDuration`（VIP 试听时是试听片段时长，如 30 秒）；`native播放state`、`pause`/
//!   `resume` 维护暂停/恢复；`setPlayingPosition` 直接更新 seek 后的位置；`onPlayEnd` 结束；
//!   `Process <pid> connect, type: main` / `exited` 用于识别客户端重启并丢弃上一进程的状态；
//! - `【setting】,"registerHotkeyNative"` 记录客户端全局快捷键注册结果；解析出成功的
//!   play_pause / next / prev 绑定，用于在没有 SMTC 会话时通过 `SendInput` 触发客户端全局热键；
//! - 媒体工作线程每 500ms 只读取新增字节（保留跨块半行），首次启动/文件轮转时回放末尾最多
//!   8MiB 以恢复当前歌曲与精确播放位置；启动时就能同步到歌曲中途的真实进度。

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::mem::size_of;
use std::path::PathBuf;

use serde_json::Value;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
    VIRTUAL_KEY,
};

const ENCODED_NEWLINE: u8 = 145;
const READ_CHUNK: usize = 64 * 1024;
const MAX_REPLAY_BYTES: u64 = 8 * 1024 * 1024;
const MAX_LINE_BYTES: usize = 1024 * 1024;
const PREFIX_FINGERPRINT_BYTES: u64 = 64;

/// 从日志回放得到的当前网易云播放状态（位置已换算到查询时刻）。
#[derive(Clone, Debug, PartialEq)]
pub struct NeteasePlayback {
    pub song_id: u64,
    pub title: String,
    pub artist: String,
    /// 当前实际可播放时长（VIP 试听片段时是试听片段时长）；无日志时长时回退曲目时长。
    pub duration_ms: u64,
    pub position_ms: u64,
    pub playing: bool,
    /// 曲目封面 URL（来自 `playOneTrackInPlayingList` / `checkPlayPrivilege`）。
    pub cover_url: Option<String>,
}

/// 无 SMTC 会话时需要模拟的网易云全局快捷键动作。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NeteaseHotkeyAction {
    PlayPause,
    Next,
    Prev,
}

/// 网易云客户端注册的全局快捷键（Windows 虚拟键序列，例如 `[17, 18, 80]` = Ctrl+Alt+P）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NeteaseHotkeys {
    pub play_pause: Option<Vec<u16>>,
    pub next: Option<Vec<u16>>,
    pub prev: Option<Vec<u16>>,
    /// 是否已经从日志中读到注册事件；未读到时保留客户端默认快捷键。
    pub observed: bool,
}

impl Default for NeteaseHotkeys {
    fn default() -> Self {
        Self {
            play_pause: Some(vec![17, 18, 80]),
            next: Some(vec![17, 18, 39]),
            prev: Some(vec![17, 18, 37]),
            observed: false,
        }
    }
}

impl NeteaseHotkeys {
    fn set(&mut self, action: &str, keys: Option<Vec<u16>>) {
        self.observed = true;
        match action {
            "play_pause" => self.play_pause = keys,
            "next" => self.next = keys,
            "prev" => self.prev = keys,
            _ => {}
        }
    }

    fn keys(&self, action: NeteaseHotkeyAction) -> Option<&[u16]> {
        match action {
            NeteaseHotkeyAction::PlayPause => self.play_pause.as_deref(),
            NeteaseHotkeyAction::Next => self.next.as_deref(),
            NeteaseHotkeyAction::Prev => self.prev.as_deref(),
        }
    }
}

fn decode_table() -> [u8; 256] {
    let mut table = [0u8; 256];
    for (byte, slot) in table.iter_mut().enumerate() {
        let byte = byte as u8;
        let high = byte >> 4;
        let low = byte & 0x0f;
        let hex = (high ^ ((low + 8) % 16)) % 16;
        *slot = (hex * 16 + (byte >> 6) * 4 + ((!high) & 3)) & 0xff;
    }
    table
}

fn elog_path() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let base = PathBuf::from(local).join("NetEase").join("CloudMusic");
        candidates.push(base.join("cloudmusic.elog"));
        candidates.push(base.join("Log").join("cloudmusic.elog"));
    }
    if let Some(roaming) = std::env::var_os("APPDATA") {
        candidates.push(
            PathBuf::from(roaming)
                .join("NetEase")
                .join("CloudMusic")
                .join("cloudmusic.elog"),
        );
    }
    candidates
        .iter()
        .find(|path| path.is_file())
        .cloned()
        .or_else(|| candidates.into_iter().next())
}

fn current_uptime_ms() -> u64 {
    unsafe { windows::Win32::System::SystemInformation::GetTickCount64() }
}

#[derive(Default)]
struct PlaybackState {
    main_pid: Option<u32>,
    song_id: Option<u64>,
    title: String,
    artist: String,
    duration_ms: u64,
    cover_url: Option<String>,
    anchor_position_ms: f64,
    anchor_uptime_ms: u64,
    playing: bool,
    last_track_event_uptime_ms: u64,
}

impl PlaybackState {
    fn reset_playback(&mut self) {
        self.song_id = None;
        self.title.clear();
        self.artist.clear();
        self.duration_ms = 0;
        self.cover_url = None;
        self.anchor_position_ms = 0.0;
        self.anchor_uptime_ms = 0;
        self.playing = false;
        self.last_track_event_uptime_ms = 0;
    }

    fn position_at(&self, uptime_ms: u64) -> f64 {
        if self.playing && uptime_ms > self.anchor_uptime_ms {
            self.anchor_position_ms + (uptime_ms - self.anchor_uptime_ms) as f64
        } else {
            self.anchor_position_ms
        }
    }

    fn settle(&mut self, uptime_ms: u64) {
        self.anchor_position_ms = self.position_at(uptime_ms);
        self.anchor_uptime_ms = uptime_ms;
    }

    fn playback_at(&self, uptime_ms: u64) -> Option<NeteasePlayback> {
        let song_id = self.song_id?;
        let duration_ms = self.duration_ms;
        let mut position = self.position_at(uptime_ms).max(0.0);
        if duration_ms > 0 {
            position = position.min(duration_ms as f64);
        }
        Some(NeteasePlayback {
            song_id,
            title: self.title.clone(),
            artist: self.artist.clone(),
            duration_ms,
            position_ms: position.round() as u64,
            playing: self.playing,
            cover_url: self.cover_url.clone(),
        })
    }

    fn begin_track(
        &mut self,
        song_id: u64,
        title: String,
        artist: String,
        duration_ms: u64,
        cover_url: Option<String>,
        uptime_ms: u64,
    ) {
        let duplicate_recent = self.song_id == Some(song_id)
            && uptime_ms.saturating_sub(self.last_track_event_uptime_ms) < 1500;
        if !title.is_empty() {
            self.title = title;
        }
        if !artist.is_empty() {
            self.artist = artist;
        }
        if duration_ms > 0 {
            self.duration_ms = duration_ms;
        }
        if cover_url.is_some() {
            self.cover_url = cover_url;
        }
        if !duplicate_recent {
            self.song_id = Some(song_id);
            self.anchor_position_ms = 0.0;
            self.anchor_uptime_ms = uptime_ms;
            self.playing = false;
        }
        self.last_track_event_uptime_ms = uptime_ms;
        if self.song_id != Some(song_id) {
            self.song_id = Some(song_id);
        }
    }
}

struct PrefixInfo {
    uptime_ms: u64,
}

fn parse_prefix(line: &str) -> Option<PrefixInfo> {
    let line = line.strip_prefix('[')?;
    let end = line.find(']')?;
    let prefix = &line[..end];
    // [pid:tid:MMDD/HHMMSS:uptimeMs:LEVEL:file(line)]
    let mut parts = prefix.splitn(6, ':');
    let _pid = parts.next()?;
    let _tid = parts.next()?;
    let _datetime = parts.next()?;
    let uptime_ms = parts.next()?.trim().parse::<u64>().ok()?;
    Some(PrefixInfo { uptime_ms })
}

fn parse_playing_event(line: &str) -> Option<(&str, &str)> {
    let marker = "【playing】";
    let start = line.find(marker)? + marker.len();
    let rest = line[start..].trim_start();
    let rest = rest.strip_prefix(',')?.trim_start();
    let quoted = rest.strip_prefix('"')?;
    let end = quoted.find('"')?;
    let event = &quoted[..end];
    let payload = quoted[end + 1..]
        .trim_start()
        .strip_prefix(',')
        .unwrap_or("")
        .trim();
    Some((event, payload))
}

fn parse_process_event(line: &str) -> Option<(u32, bool)> {
    let index = line.find("Process ")?;
    let rest = &line[index + "Process ".len()..];
    let mut tokens = rest.split_whitespace();
    let pid = tokens.next()?.parse::<u32>().ok()?;
    if rest.contains("connect, type: main") {
        Some((pid, true))
    } else if rest.contains("exited.") {
        Some((pid, false))
    } else {
        None
    }
}

fn normalize_cover_url(url: &str) -> Option<String> {
    let trimmed = url.trim();
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        Some(trimmed.replacen("http://", "https://", 1))
    } else {
        None
    }
}

fn extract_track_cover_url(value: &Value) -> Option<String> {
    let track = value.get("track").unwrap_or(value);
    for album_key in ["album", "al"] {
        if let Some(album) = track.get(album_key) {
            for key in ["cover", "picUrl"] {
                if let Some(url) = album.get(key).and_then(Value::as_str) {
                    if let Some(url) = normalize_cover_url(url) {
                        return Some(url);
                    }
                }
            }
        }
    }
    for key in ["cover", "picUrl"] {
        if let Some(url) = track.get(key).and_then(Value::as_str) {
            if let Some(url) = normalize_cover_url(url) {
                return Some(url);
            }
        }
    }
    None
}

fn parse_track_info(value: &Value) -> Option<(u64, String, String, u64, Option<String>)> {
    let track = value.get("track").unwrap_or(value);
    let id = track.get("id").and_then(|raw| {
        raw.as_u64().or_else(|| {
            raw.as_str()
                .and_then(|text| text.trim().parse::<u64>().ok())
        })
    })?;
    if id == 0 {
        return None;
    }
    let title = track
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let artist = track
        .get("artists")
        .and_then(Value::as_array)
        .map(|artists| {
            artists
                .iter()
                .filter_map(|artist| artist.get("name").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join(",")
        })
        .unwrap_or_default();
    let duration_ms = track.get("duration").and_then(Value::as_u64).unwrap_or(0);
    Some((
        id,
        title,
        artist,
        duration_ms,
        extract_track_cover_url(value),
    ))
}

fn parse_duration_value(value: &Value) -> Option<u64> {
    match value {
        Value::Number(number) => number.as_u64(),
        Value::String(text) => text.trim().parse::<u64>().ok(),
        _ => None,
    }
    .filter(|ms| *ms > 0)
}

/// 在事件 payload 中递归查找实际播放时长字段 `songDuration`（VIP 试听时为试听片段时长）。
fn find_song_duration(value: &Value) -> Option<u64> {
    if let Some(object) = value.as_object() {
        if let Some(duration) = object.get("songDuration").and_then(parse_duration_value) {
            return Some(duration);
        }
        for child in object.values() {
            if let Some(duration) = find_song_duration(child) {
                return Some(duration);
            }
        }
    } else if let Some(array) = value.as_array() {
        for child in array {
            if let Some(duration) = find_song_duration(child) {
                return Some(duration);
            }
        }
    }
    None
}

fn find_song_id(value: &Value) -> Option<u64> {
    if let Some(object) = value.as_object() {
        if let Some(raw) = object.get("songId").or_else(|| object.get("id")) {
            if let Some(id) = raw.as_u64().or_else(|| {
                raw.as_str()
                    .and_then(|text| text.trim().parse::<u64>().ok())
            }) {
                if id > 0 {
                    return Some(id);
                }
            }
        }
        for child in object.values() {
            if let Some(id) = find_song_id(child) {
                return Some(id);
            }
        }
    } else if let Some(array) = value.as_array() {
        for child in array {
            if let Some(id) = find_song_id(child) {
                return Some(id);
            }
        }
    }
    None
}

fn first_token(payload: &str) -> &str {
    payload
        .trim_start()
        .split(|ch: char| ch == ',' || ch.is_whitespace())
        .next()
        .unwrap_or("")
}

fn parse_first_u32(payload: &str) -> Option<u32> {
    first_token(payload).trim_matches('"').parse::<u32>().ok()
}

fn parse_first_f64(payload: &str) -> Option<f64> {
    let token = first_token(payload).trim_matches('"');
    token.parse::<f64>().ok().filter(|value| value.is_finite())
}

fn event_payload_json(payload: &str) -> Option<Value> {
    serde_json::from_str::<Value>(payload).ok()
}

/// 解析 `registerHotkeyNative` 日志行：
/// `【setting】,"registerHotkeyNative","play_pause",true,[17,18,80],0`
/// 返回 `(action, is_global, keys, result_code)`。
fn parse_native_hotkey_line(line: &str) -> Option<(String, bool, Vec<u16>, i64)> {
    let marker = "\"registerHotkeyNative\"";
    let index = line.find(marker)?;
    let rest = line[index + marker.len()..].trim_start();
    let rest = rest.strip_prefix(',')?.trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    let action = rest[..end].to_string();
    let after = rest[end + 1..].trim_start();
    let after = after.strip_prefix(',')?.trim_start();
    let (global_text, after) = after.split_once(',').unwrap_or((after, ""));
    let is_global = global_text.trim().eq_ignore_ascii_case("true");
    let list_start = after.find('[')?;
    let list_end = after[list_start..].find(']')? + list_start;
    let keys = after[list_start + 1..list_end]
        .split(',')
        .filter_map(|part| part.trim().parse::<u16>().ok())
        .collect::<Vec<_>>();
    let result = after[list_end + 1..]
        .split(|ch: char| ch == ',' || ch.is_whitespace())
        .find(|part| !part.is_empty())
        .and_then(|part| part.parse::<i64>().ok())
        .unwrap_or(0);
    Some((action, is_global, keys, result))
}

fn send_virtual_keys(keys: &[u16]) -> bool {
    if keys.is_empty() {
        return false;
    }
    let mut inputs = Vec::with_capacity(keys.len() * 2);
    for &key in keys {
        inputs.push(virtual_key_input(key, false));
    }
    for &key in keys.iter().rev() {
        inputs.push(virtual_key_input(key, true));
    }
    let expected = inputs.len() as u32;
    unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) == expected }
}

fn virtual_key_input(vk: u16, key_up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: 0,
                dwFlags: if key_up {
                    KEYEVENTF_KEYUP
                } else {
                    KEYBD_EVENT_FLAGS(0)
                },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// 增量读取 `cloudmusic.elog` 并回放播放状态。
pub struct NeteaseElog {
    path: Option<PathBuf>,
    decode: [u8; 256],
    initialized: bool,
    offset: u64,
    prefix: Vec<u8>,
    partial: Vec<u8>,
    skip_partial_line: bool,
    state: PlaybackState,
    hotkeys: NeteaseHotkeys,
}

impl NeteaseElog {
    pub fn new() -> Self {
        Self {
            path: elog_path(),
            decode: decode_table(),
            initialized: false,
            offset: 0,
            prefix: Vec::new(),
            partial: Vec::new(),
            skip_partial_line: false,
            state: PlaybackState::default(),
            hotkeys: NeteaseHotkeys::default(),
        }
    }

    /// 读取日志新增内容并返回当前时刻的播放状态。
    pub fn poll(&mut self) -> Option<NeteasePlayback> {
        self.poll_file();
        self.state.playback_at(current_uptime_ms())
    }

    /// 通过客户端注册的全局快捷键发送一次控制动作（不抢焦点，不影响其他应用的媒体会话）。
    pub fn send_hotkey(&self, action: NeteaseHotkeyAction) -> bool {
        match self.hotkeys.keys(action) {
            Some(keys) => send_virtual_keys(keys),
            None => false,
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn hotkeys(&self) -> &NeteaseHotkeys {
        &self.hotkeys
    }

    fn reset(&mut self, len: u64) {
        self.state = PlaybackState::default();
        self.partial.clear();
        self.prefix.clear();
        self.initialized = true;
        let start = len.saturating_sub(MAX_REPLAY_BYTES);
        self.offset = start;
        self.skip_partial_line = start > 0;
    }

    fn poll_file(&mut self) {
        let Some(path) = self.path.clone() else {
            return;
        };
        let Ok(metadata) = std::fs::metadata(&path) else {
            return;
        };
        let len = metadata.len();
        if !self.initialized || len < self.offset {
            self.reset(len);
        } else {
            let prefix = read_prefix(&path, metadata.len());
            if self.initialized
                && !self.prefix.is_empty()
                && !prefix.is_empty()
                && prefix != self.prefix
            {
                self.reset(len);
            }
        }
        if self.offset >= len {
            return;
        }
        let Ok(mut file) = File::open(&path) else {
            return;
        };
        if file.seek(SeekFrom::Start(self.offset)).is_err() {
            return;
        }
        let mut buffer = vec![0u8; READ_CHUNK];
        loop {
            let read = match file.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => read,
                Err(_) => break,
            };
            self.consume_bytes(&buffer[..read]);
            self.offset = self.offset.saturating_add(read as u64);
            if read < buffer.len() {
                break;
            }
        }
        if self.prefix.is_empty() {
            self.prefix = read_prefix(&path, metadata.len());
        }
    }

    fn consume_bytes(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            if self.skip_partial_line {
                if byte == ENCODED_NEWLINE {
                    self.skip_partial_line = false;
                }
                continue;
            }
            if byte == ENCODED_NEWLINE {
                if !self.partial.is_empty() {
                    let decoded = self.decode_line(&self.partial);
                    self.partial.clear();
                    self.handle_line(&decoded);
                }
            } else {
                if self.partial.len() >= MAX_LINE_BYTES {
                    self.partial.clear();
                }
                self.partial.push(byte);
            }
        }
    }

    fn decode_line(&self, encoded: &[u8]) -> String {
        let mut decoded = Vec::with_capacity(encoded.len());
        for &byte in encoded {
            decoded.push(self.decode[byte as usize]);
        }
        String::from_utf8_lossy(&decoded)
            .trim_end_matches(['\r', '\0'])
            .to_string()
    }

    fn handle_line(&mut self, line: &str) {
        if let Some((pid, is_connect)) = parse_process_event(line) {
            if is_connect {
                self.state = PlaybackState {
                    main_pid: Some(pid),
                    ..PlaybackState::default()
                };
                return;
            }
            if self.state.main_pid == Some(pid) {
                self.state.reset_playback();
                return;
            }
        }
        if let Some((action, is_global, keys, result)) = parse_native_hotkey_line(line) {
            if is_global {
                let binding = if result == 0 && !keys.is_empty() {
                    Some(keys)
                } else {
                    None
                };
                self.hotkeys.set(&action, binding);
            }
            return;
        }
        let Some(prefix) = parse_prefix(line) else {
            return;
        };
        let uptime_ms = prefix.uptime_ms;
        let Some((event, payload)) = parse_playing_event(line) else {
            return;
        };
        match event {
            "playOneTrackInPlayingList" | "checkPlayPrivilege" => {
                if let Some(value) = event_payload_json(payload) {
                    if let Some((id, title, artist, duration_ms, cover_url)) =
                        parse_track_info(&value)
                    {
                        if event == "playOneTrackInPlayingList" {
                            self.state.begin_track(
                                id,
                                title,
                                artist,
                                duration_ms,
                                cover_url,
                                uptime_ms,
                            );
                        } else {
                            if !title.is_empty() {
                                self.state.title = title;
                            }
                            if !artist.is_empty() {
                                self.state.artist = artist;
                            }
                            if duration_ms > 0 {
                                self.state.duration_ms = duration_ms;
                            }
                            if cover_url.is_some() {
                                self.state.cover_url = cover_url;
                            }
                            if self.state.song_id.is_none() {
                                self.state.song_id = Some(id);
                            }
                        }
                    }
                }
            }
            "native播放资源load完成，开始播放" => {
                if let Some(value) = event_payload_json(payload) {
                    if let Some(id) = find_song_id(&value) {
                        if self.state.song_id != Some(id) {
                            self.state.song_id = Some(id);
                            self.state.title.clear();
                            self.state.artist.clear();
                            self.state.cover_url = None;
                        }
                    }
                    if let Some(duration_ms) = find_song_duration(&value) {
                        self.state.duration_ms = duration_ms;
                    }
                }
                self.state.anchor_position_ms = 0.0;
                self.state.anchor_uptime_ms = uptime_ms;
                self.state.playing = true;
            }
            "native播放state" => match parse_first_u32(payload) {
                Some(1) => {
                    if !self.state.playing {
                        self.state.anchor_uptime_ms = uptime_ms;
                        self.state.playing = true;
                    }
                }
                Some(2) => {
                    if self.state.playing {
                        self.state.settle(uptime_ms);
                        self.state.playing = false;
                    }
                }
                _ => {}
            },
            "setPlayingPosition" => {
                if let Some(seconds) = parse_first_f64(payload) {
                    self.state.anchor_position_ms = (seconds * 1000.0).max(0.0);
                    self.state.anchor_uptime_ms = uptime_ms;
                }
            }
            "pause" => {
                if self.state.playing {
                    self.state.settle(uptime_ms);
                    self.state.playing = false;
                }
            }
            "resume" => {
                if !self.state.playing {
                    self.state.anchor_uptime_ms = uptime_ms;
                    self.state.playing = true;
                }
            }
            "onPlayEnd handle reason" => {
                if let Some(value) = event_payload_json(payload) {
                    let reason = value.get("reason").and_then(Value::as_str).unwrap_or("");
                    let played_time = value.get("playedTime").and_then(Value::as_u64).unwrap_or(0);
                    if reason == "end" || played_time > 0 {
                        self.state.anchor_position_ms = if played_time > 0 {
                            played_time as f64
                        } else {
                            self.state.duration_ms as f64
                        };
                        self.state.anchor_uptime_ms = uptime_ms;
                        self.state.playing = false;
                    }
                }
            }
            "exitApp" => {
                self.state.reset_playback();
            }
            _ => {}
        }
    }
}

fn read_prefix(path: &PathBuf, len: u64) -> Vec<u8> {
    let mut buffer = vec![0u8; PREFIX_FINGERPRINT_BYTES.min(len) as usize];
    let Ok(mut file) = File::open(path) else {
        return Vec::new();
    };
    let Ok(read) = file.read(&mut buffer) else {
        return Vec::new();
    };
    buffer.truncate(read);
    buffer
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(line: &str) -> Vec<u8> {
        let decode = decode_table();
        let mut encode_table = [0u8; 256];
        for (raw, &decoded) in decode.iter().enumerate() {
            encode_table[decoded as usize] = raw as u8;
        }
        line.as_bytes()
            .iter()
            .map(|&byte| encode_table[byte as usize])
            .collect()
    }

    fn playing_line(uptime_ms: u64, body: &str) -> String {
        format!(
            "[100:200:1216/174328:{uptime_ms}:INFO:app.cpp(1231)] [2026-12-16 17:43:28] 【playing】,{body}"
        )
    }

    #[test]
    fn decodes_encoded_lines_and_replays_progress_state_machine() {
        let mut elog = NeteaseElog::new();
        let track_json = r#"{"id":"25657274","duration":207647,"name":"Talking to the Moon","artists":[{"name":"Bruno Mars"}],"track":{"id":"25657274","duration":207647,"name":"Talking to the Moon","artists":[{"name":"Bruno Mars"}]}}"#;
        let load_json = r#"{"playInfo":{"songId":"25657274","duration":207647}}"#;
        let mut stream = Vec::new();
        for line in [
            "Process 300 connect, type: main, trackid: 0".to_string(),
            playing_line(
                1_000,
                &format!("\"playOneTrackInPlayingList\",{}", track_json),
            ),
            playing_line(
                1_100,
                "\"native播放资源load完成，开始播放\",{\"songId\":\"25657274\"}",
            ),
            playing_line(1_120, "\"native播放state\",1,\"25657274_ABC\""),
        ] {
            // The process lines lack the 【playing】 channel but are still valid decoded lines.
            let wrapped = if line.starts_with("Process ") {
                format!("[100:200:1216/174300:900:INFO:crash.cpp(1)] {line}")
            } else {
                line
            };
            stream.extend(encode(&wrapped));
            stream.push(ENCODED_NEWLINE);
        }
        elog.consume_bytes(&stream);
        let playback = elog.state.playback_at(5_000).expect("应有播放状态");
        assert_eq!(playback.song_id, 25657274);
        assert_eq!(playback.duration_ms, 207_647);
        assert_eq!(playback.title, "Talking to the Moon");
        assert_eq!(playback.artist, "Bruno Mars");
        assert!(playback.playing);
        assert_eq!(playback.position_ms, 3_900);

        // 暂停后位置冻结。
        elog.handle_line(&playing_line(
            4_000,
            "\"native播放state\",2,\"25657274_ABC\"",
        ));
        let paused = elog.state.playback_at(9_000).unwrap();
        assert!(!paused.playing);
        assert_eq!(paused.position_ms, 2_900);
        // 恢复后继续计时。
        elog.handle_line(&playing_line(
            12_000,
            "\"resume\",\"25657274_ABC\",\"25657274\"",
        ));
        let resumed = elog.state.playback_at(13_000).unwrap();
        assert!(resumed.playing);
        assert_eq!(resumed.position_ms, 3_900);
        // seek 后位置直接跳到目标秒数。
        elog.handle_line(&playing_line(14_000, "\"setPlayingPosition\",52.578"));
        let seeked = elog.state.playback_at(15_000).unwrap();
        assert_eq!(seeked.position_ms, 53_578);
        let _ = load_json;
    }

    #[test]
    fn decodes_known_legacy_test_line_and_resets_on_main_exit() {
        let mut elog = NeteaseElog::new();
        let encoded = encode(
            "[29580:32248:1216/174506:65024125:INFO:app.cpp(1231)] [2026-12-16 17:45:06] 【playing】,\"playOneTrackInPlayingList\",{\"id\":\"25657274\",\"duration\":207647,\"name\":\"Talking to the Moon\",\"artists\":[{\"name\":\"Bruno Mars\"}]}",
        );
        let decoded = elog.decode_line(&encoded);
        assert!(decoded.contains("【playing】"));
        elog.handle_line(&decoded);
        assert_eq!(elog.state.song_id, Some(25657274));
        elog.handle_line(
            "[1:2:1216/174500:65000000:INFO:crash.cpp(1)] Process 999 connect, type: main, trackid: 0",
        );
        assert_eq!(elog.state.main_pid, Some(999));
        assert!(elog.state.song_id.is_none());
        elog.handle_line(&decoded);
        assert!(elog.state.song_id.is_some());
        elog.handle_line("[1:2:1216/174506:65025000:INFO:crash.cpp(1)] Process 999 exited.");
        assert!(elog.state.song_id.is_none());
    }

    #[test]
    fn parses_cover_trial_duration_and_native_hotkeys() {
        let mut elog = NeteaseElog::new();
        let track_item = r#"{"track":{"id":"441491828","duration":325266,"name":"水星记","artists":[{"name":"郭顶"}],"album":{"cover":"http://p3.music.126.net/wSMf.jpg"}}}"#;
        elog.handle_line(&playing_line(
            1_000,
            &format!("\"playOneTrackInPlayingList\",{track_item}"),
        ));
        elog.handle_line(&playing_line(
            1_100,
            "\"native播放资源load完成，开始播放\",{\"songId\":\"441491828\",\"songDuration\":\"30040\",\"freeTrialInfo\":{\"start\":0,\"end\":30}}",
        ));
        let playback = elog.state.playback_at(2_000).expect("应有播放状态");
        assert_eq!(playback.song_id, 441_491_828);
        assert_eq!(playback.title, "水星记");
        assert_eq!(playback.artist, "郭顶");
        // VIP 试听时以实际可播放时长（songDuration）为准，而不是整曲时长。
        assert_eq!(playback.duration_ms, 30_040);
        assert_eq!(
            playback.cover_url.as_deref(),
            Some("https://p3.music.126.net/wSMf.jpg")
        );

        elog.handle_line("[1:2:1216/174500:10:INFO:app.cpp(1)] 【setting】,\"registerHotkeyNative\",\"play_pause\",true,[17,18,80],0");
        elog.handle_line("[1:2:1216/174500:11:INFO:app.cpp(1)] 【setting】,\"registerHotkeyNative\",\"next\",true,[17,18,39],0");
        elog.handle_line("[1:2:1216/174500:12:INFO:app.cpp(1)] 【setting】,\"registerHotkeyNative\",\"prev\",true,[17,18,37],0");
        assert!(elog.hotkeys().observed);
        assert_eq!(
            elog.hotkeys().play_pause.as_deref(),
            Some(&[17u16, 18, 80][..])
        );
        assert_eq!(elog.hotkeys().next.as_deref(), Some(&[17u16, 18, 39][..]));
        assert_eq!(elog.hotkeys().prev.as_deref(), Some(&[17u16, 18, 37][..]));

        // 全局注册失败（例如 1409 已被其它程序占用）时清空绑定，避免误发按键影响其它应用。
        elog.handle_line("[1:2:1216/174500:13:INFO:app.cpp(1)] 【setting】,\"registerHotkeyNative\",\"play_pause\",true,[17,18,80],1409");
        assert!(elog.hotkeys().play_pause.is_none());
        // 非全局（false）的同名快捷键不应覆盖全局绑定。
        elog.handle_line("[1:2:1216/174500:14:INFO:app.cpp(1)] 【setting】,\"registerHotkeyNative\",\"next\",false,[17,39],0");
        assert_eq!(elog.hotkeys().next.as_deref(), Some(&[17u16, 18, 39][..]));
    }
}
