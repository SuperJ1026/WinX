//! 通过只读 MSAA（Microsoft Active Accessibility）读取酷狗桌面端的精确播放时间。
//!
//! 酷狗 20.x 的 SMTC 会话不填充时间轴，但其 `kugou_ui` 主窗口通过 MSAA 暴露形如
//! `01:31/03:49` 的播放时间标签。这里在独立的低优先级轮询线程里用
//! `AccessibleObjectFromWindow` 与 `IAccessible` 只读遍历该标签（不激活窗口、不发送任何输入
//! 事件），并缓存时间标签对应的可访问对象/子节点；后续轮询只需 1-2 次 COM 调用即可读取最新
//! 时间。独立线程避免 MSAA 发现路径时的跨进程 COM 延迟阻塞媒体轮询/UI 更新。

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::core::{Interface, BOOL};
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::System::Com::IDispatch;
use windows::Win32::System::Variant::{VARIANT, VT_I4};
use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};
use windows::Win32::UI::Accessibility::{AccessibleObjectFromWindow, IAccessible};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindowTextW, IsWindow,
};

use crate::native::media::MediaSnapshot;
const OBJID_CLIENT: u32 = 0xFFFF_FFFC;
const CHILDID_SELF: i32 = 0;
const MAX_DEPTH: usize = 10;
const DISCOVERY_BUDGET: usize = 600;
const REDISCOVER_INTERVAL: Duration = Duration::from_millis(1500);
const POLL_INTERVAL: Duration = Duration::from_millis(500);
/// 酷狗 20.x 主界面中播放时间标签的常见 MSAA 对象路径（命中时 7 次 COM 调用即可定位，
/// 未命中再回退到全树搜索并缓存实际找到的节点）。
const KUGOU_UI_HINT_PATH: [i32; 6] = [3, 6, 7, 3, 2, 1];

enum TimeTarget {
    /// 时间文本直接挂在某个子可访问对象的 self 上。
    Object(IAccessible),
    /// 时间文本挂在一个父对象的简单子节点 id 上。
    Child(IAccessible, i32),
}

impl TimeTarget {
    fn read(&self) -> Option<(u64, u64)> {
        let text = match self {
            Self::Object(object) => read_text(object, CHILDID_SELF),
            Self::Child(parent, child_id) => read_text(parent, *child_id),
        }?;
        parse_time_range(&text)
    }
}

/// 最近一次 MSAA 读取到的时间样本（秒级精度，带读取时刻）。
#[derive(Clone, Copy, Debug)]
pub struct KugouPositionSample {
    pub position_ms: u64,
    pub duration_ms: u64,
    pub read_at: Instant,
}

/// 独立线程运行的酷狗播放时间监视器：每 500ms 读取一次并保存最新样本。
pub struct KugouPositionMonitor {
    shared: Arc<Mutex<Option<KugouPositionSample>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl KugouPositionMonitor {
    pub fn start() -> Self {
        let shared = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_shared = Arc::clone(&shared);
        let thread_stop = Arc::clone(&stop);
        let thread = thread::Builder::new()
            .name("winx-kugou-position".to_string())
            .spawn(move || {
                let com_initialized = unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok();
                let mut reader = KugouPositionReader::new();
                while !thread_stop.load(Ordering::Relaxed) {
                    if let Some((position_ms, duration_ms)) = reader.read() {
                        if let Ok(mut guard) = thread_shared.lock() {
                            *guard = Some(KugouPositionSample {
                                position_ms,
                                duration_ms,
                                read_at: Instant::now(),
                            });
                        }
                    }
                    let mut slept = Duration::ZERO;
                    while slept < POLL_INTERVAL && !thread_stop.load(Ordering::Relaxed) {
                        let step = Duration::from_millis(100);
                        thread::sleep(step);
                        slept += step;
                    }
                }
                if com_initialized {
                    unsafe { RoUninitialize() };
                }
            })
            .ok();
        Self {
            shared,
            stop,
            thread,
        }
    }

    /// 读取最近一次成功样本（不阻塞；无样本时返回 `None`）。
    pub fn latest(&self) -> Option<KugouPositionSample> {
        self.shared.lock().ok().and_then(|guard| *guard)
    }
}

impl Drop for KugouPositionMonitor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// 酷狗播放时间读取器（仅 MSAA 只读查询）。
pub struct KugouPositionReader {
    hwnd: Option<HWND>,
    target: Option<TimeTarget>,
    next_discovery: Instant,
}

impl KugouPositionReader {
    pub fn new() -> Self {
        Self {
            hwnd: None,
            target: None,
            next_discovery: Instant::now(),
        }
    }

    /// 读取当前酷狗时间标签，返回 `(position_ms, duration_ms)`。
    pub fn read(&mut self) -> Option<(u64, u64)> {
        let hwnd = self.ensure_window()?;
        let now = Instant::now();
        if let Some(target) = &self.target {
            if let Some(range) = target.read() {
                return Some(range);
            }
        }
        self.target = None;
        if now < self.next_discovery {
            return None;
        }
        self.next_discovery = now + REDISCOVER_INTERVAL;
        let root = open_accessible(hwnd)?;
        let found = try_hint_path(&root).or_else(|| {
            let mut budget = DISCOVERY_BUDGET;
            find_time_node(&root, 0, &mut budget)
        });
        let (target, range) = found?;
        self.target = Some(target);
        Some(range)
    }

    fn ensure_window(&mut self) -> Option<HWND> {
        if let Some(hwnd) = self.hwnd {
            if unsafe { IsWindow(Some(hwnd)).as_bool() } {
                return Some(hwnd);
            }
        }
        self.hwnd = find_kugou_main_window();
        self.target = None;
        self.next_discovery = Instant::now();
        self.hwnd
    }
}

fn open_accessible(hwnd: HWND) -> Option<IAccessible> {
    let mut raw: *mut c_void = std::ptr::null_mut();
    unsafe {
        AccessibleObjectFromWindow(
            hwnd,
            OBJID_CLIENT,
            &IAccessible::IID,
            &mut raw as *mut *mut c_void,
        )
        .ok()?;
        if raw.is_null() {
            return None;
        }
        Some(IAccessible::from_raw(raw))
    }
}

fn variant_id(id: i32) -> VARIANT {
    let mut variant = VARIANT::default();
    unsafe {
        let inner = &mut *variant.Anonymous.Anonymous;
        inner.vt = VT_I4;
        inner.Anonymous.lVal = id;
    }
    variant
}

fn child_object(acc: &IAccessible, id: i32) -> Option<IAccessible> {
    let variant = variant_id(id);
    let dispatch: IDispatch = unsafe { acc.get_accChild(&variant).ok()? };
    dispatch.cast::<IAccessible>().ok()
}

fn read_text(acc: &IAccessible, child_id: i32) -> Option<String> {
    let variant = variant_id(child_id);
    if let Ok(value) = unsafe { acc.get_accValue(&variant) } {
        let text = value.to_string();
        if !text.trim().is_empty() {
            return Some(text);
        }
    }
    if let Ok(name) = unsafe { acc.get_accName(&variant) } {
        let text = name.to_string();
        if !text.trim().is_empty() {
            return Some(text);
        }
    }
    None
}

fn try_hint_path(root: &IAccessible) -> Option<(TimeTarget, (u64, u64))> {
    let mut current: IAccessible = root.clone();
    for &index in &KUGOU_UI_HINT_PATH {
        current = child_object(&current, index)?;
    }
    let range = read_text(&current, CHILDID_SELF).and_then(|text| parse_time_range(&text))?;
    Some((TimeTarget::Object(current), range))
}

fn find_time_node(
    acc: &IAccessible,
    depth: usize,
    budget: &mut usize,
) -> Option<(TimeTarget, (u64, u64))> {
    if depth > MAX_DEPTH || *budget == 0 {
        return None;
    }
    let count = unsafe { acc.accChildCount().unwrap_or(0) }.max(0);
    for index in 1..=count {
        if *budget == 0 {
            break;
        }
        *budget -= 1;
        if let Some(child) = child_object(acc, index) {
            if let Some(range) =
                read_text(&child, CHILDID_SELF).and_then(|text| parse_time_range(&text))
            {
                return Some((TimeTarget::Object(child), range));
            }
            if let Some(found) = find_time_node(&child, depth + 1, budget) {
                return Some(found);
            }
        } else if let Some(range) = read_text(acc, index).and_then(|text| parse_time_range(&text)) {
            return Some((TimeTarget::Child(acc.clone(), index), range));
        }
    }
    None
}

unsafe extern "system" fn find_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let found = &mut *(lparam.0 as *mut Option<HWND>);
    let mut class_buf = [0u16; 64];
    let class_len = GetClassNameW(hwnd, &mut class_buf);
    if class_len > 0 && String::from_utf16_lossy(&class_buf[..class_len as usize]) == "kugou_ui" {
        let mut title_buf = [0u16; 512];
        let title_len = GetWindowTextW(hwnd, &mut title_buf);
        if title_len > 0 {
            let title = String::from_utf16_lossy(&title_buf[..title_len as usize]);
            let title = title.trim();
            if title.ends_with("酷狗音乐") && !title.starts_with("桌面歌词") {
                *found = Some(hwnd);
                return BOOL(0);
            }
        }
    }
    BOOL(1)
}

fn find_kugou_main_window() -> Option<HWND> {
    let mut found: Option<HWND> = None;
    unsafe {
        let _ = EnumWindows(
            Some(find_window_proc),
            LPARAM(&mut found as *mut Option<HWND> as isize),
        );
    }
    found
}

/// 解析 `mm:ss/mm:ss`（及 `h:mm:ss/h:mm:ss`）时间文本为毫秒区间。
fn parse_time_range(text: &str) -> Option<(u64, u64)> {
    let (left, right) = text.trim().split_once('/')?;
    let position_secs = parse_clock(left)?;
    let duration_secs = parse_clock(right)?;
    if duration_secs == 0 || position_secs > duration_secs.saturating_add(2) {
        return None;
    }
    let duration_ms = duration_secs.saturating_mul(1000);
    let position_ms = position_secs.saturating_mul(1000).min(duration_ms);
    Some((position_ms, duration_ms))
}

fn parse_clock(text: &str) -> Option<u64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut total = 0u64;
    let mut parts = 0usize;
    for part in trimmed.split(':') {
        let part = part.trim();
        if part.is_empty() || part.len() > 2 || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let value = part.parse::<u64>().ok()?;
        total = total.saturating_mul(60).saturating_add(value);
        parts += 1;
    }
    if (2..=3).contains(&parts) {
        Some(total)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_kugou_time_range_text() {
        assert_eq!(parse_time_range("01:31/03:49"), Some((91_000, 229_000)));
        assert_eq!(parse_time_range(" 0:00 / 3:49 "), Some((0, 229_000)));
        assert_eq!(
            parse_time_range("1:02:03/1:05:00"),
            Some((3_723_000, 3_900_000))
        );
        assert_eq!(parse_time_range("39%"), None);
        assert_eq!(parse_time_range("03:49/01:31"), None);
        assert_eq!(parse_time_range("01:3x/03:49"), None);
    }
}

// ---- 酷狗 MSAA 时间样本与播放进度的平滑融合 ----

#[derive(Clone)]
pub(crate) struct KugouAnchor {
    pub(crate) key: String,
    pub(crate) position_ms: u64,
    pub(crate) duration_ms: u64,
    pub(crate) last_tick: Instant,
    pub(crate) playing: bool,
    pub(crate) last_ui_position_ms: u64,
}

/// 对酷狗等 SMTC 无时间轴的会话，用 MSAA 读取其界面时间标签作为精确进度；
/// 短暂读取失败时沿用上次成功值按播放状态外推，避免进度回跳。
pub(crate) fn apply_kugou_ui_position(
    snapshot: &mut MediaSnapshot,
    is_kugou: bool,
    sample: Option<KugouPositionSample>,
    anchor: &mut Option<KugouAnchor>,
    now: Instant,
) -> bool {
    if !snapshot.active || !is_kugou {
        *anchor = None;
        return snapshot.duration_ms > 0;
    }
    if snapshot.duration_ms > 0 {
        return true;
    }
    let key = format!("{}\0{}", snapshot.title, snapshot.artist);
    if let Some(sample) = sample.filter(|sample| {
        now.saturating_duration_since(sample.read_at) <= Duration::from_millis(1800)
    }) {
        let ui_position_ms = sample.position_ms;
        let duration_ms = sample.duration_ms;
        if duration_ms == 0 {
            return false;
        }
        let position_ms = blend_kugou_sample(
            anchor.as_ref(),
            &key,
            ui_position_ms.min(duration_ms),
            duration_ms,
            snapshot.playing,
            now,
        );
        *anchor = Some(KugouAnchor {
            key,
            position_ms,
            duration_ms,
            last_tick: now,
            playing: snapshot.playing,
            last_ui_position_ms: ui_position_ms.min(duration_ms),
        });
        snapshot.position_ms = position_ms;
        snapshot.duration_ms = duration_ms;
        return true;
    }
    let Some(state) = anchor.as_mut() else {
        return false;
    };
    if state.key != key {
        *anchor = None;
        return false;
    }
    if state.playing {
        let elapsed = now.saturating_duration_since(state.last_tick).as_millis() as u64;
        state.position_ms = state
            .position_ms
            .saturating_add(elapsed)
            .min(state.duration_ms);
    }
    state.last_tick = now;
    state.playing = snapshot.playing;
    snapshot.position_ms = state.position_ms;
    snapshot.duration_ms = state.duration_ms;
    true
}

/// 酷狗界面时间标签只有秒级精度；结合上一次锚点与经过时间平滑到亚秒，
/// 避免同一显示秒内进度向回跳，同时仍能及时响应切歌/拖动造成的大幅跳转。
/// 若界面被隐藏/挂起导致标签值长时间不刷新，则继续按本地时钟外推而不是回退。
pub(crate) fn blend_kugou_sample(
    previous: Option<&KugouAnchor>,
    key: &str,
    ui_position_ms: u64,
    duration_ms: u64,
    playing: bool,
    now: Instant,
) -> u64 {
    let Some(state) = previous.filter(|state| state.key == key && state.duration_ms == duration_ms)
    else {
        return ui_position_ms;
    };
    let elapsed = if state.playing {
        now.saturating_duration_since(state.last_tick).as_millis() as u64
    } else {
        0
    };
    let predicted = state.position_ms.saturating_add(elapsed).min(duration_ms);
    let ui_changed = ui_position_ms != state.last_ui_position_ms;
    if !ui_changed {
        return predicted;
    }
    if playing && state.playing {
        if predicted >= ui_position_ms && predicted <= ui_position_ms.saturating_add(1700) {
            predicted
        } else {
            ui_position_ms
        }
    } else {
        ui_position_ms
    }
}
