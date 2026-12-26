//! 外部浏览器的抖音页面被动探测（Windows UI Automation）。
//!
//! 当 SMTC 来源是浏览器（Edge/Chrome/Firefox 等）时，媒体线程请求后台线程扫描该浏览器
//! 窗口：只读读取当前可见标签页的文档 URL/标题、可见元素中的 `aweme_id` 链接，
//! 以及抖音播放条上的当前时间/总时长文本。完全被动读取，不发送任何输入、不切换标签页。

use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use windows::core::{BOOL, BSTR};
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::Variant::{VARIANT, VT_I4};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, CUIAutomation8, IUIAutomation, IUIAutomationCondition, IUIAutomationElement,
    IUIAutomationValuePattern, TreeScope_Descendants, UIA_ControlTypePropertyId,
    UIA_DocumentControlTypeId, UIA_EditControlTypeId, UIA_HyperlinkControlTypeId,
    UIA_TextControlTypeId, UIA_ValuePatternId,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetForegroundWindow, GetWindowThreadProcessId, IsWindowVisible,
};

use super::{parse, DouyinContent, DouyinHints};
use crate::native::support::process;

const SCAN_INTERVAL: Duration = Duration::from_millis(1200);
const DOC_MARGIN: i32 = 2;

/// 一次被动扫描得到的浏览器页面信息。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BrowserPageInfo {
    pub url: String,
    pub document_title: String,
    pub aweme_id: Option<String>,
    pub author: Option<String>,
    pub title: Option<String>,
    pub position_ms: Option<u64>,
    pub duration_ms: Option<u64>,
    pub live_status: Option<String>,
    pub author_sec_uid: Option<String>,
    pub scanned_at: Instant,
}

impl BrowserPageInfo {
    pub(crate) fn hints(&self) -> DouyinHints {
        DouyinHints {
            url: self.url.clone(),
            document_title: self.document_title.clone(),
            aweme_id: self.aweme_id.clone(),
            author: self.author.clone(),
            title: self.title.clone(),
            cover_url: None,
            position_ms: self.position_ms,
            duration_ms: self.duration_ms,
            live_viewers: None,
            live_status: self.live_status.clone(),
            author_sec_uid: self.author_sec_uid.clone(),
        }
    }

    pub(crate) fn content(&self) -> Option<DouyinContent> {
        if let Some(content) = parse::classify_content(&self.url, self.aweme_id.as_deref()) {
            return Some(content);
        }
        let live = self.live_status.as_deref() == Some("直播中");
        super::page_hint_content(
            &self.url,
            &self.document_title,
            self.title.as_deref(),
            self.author.as_deref(),
            live,
            None,
        )
    }
}

/// 判断 SMTC `SourceAppUserModelId` 是否可能是浏览器（不要求精确匹配进程名）。
pub(crate) fn is_browser_aumid(aumid: &str) -> bool {
    let lower = aumid.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    let compact: String = lower.chars().filter(|ch| !ch.is_whitespace()).collect();
    const CONTAINS: &[&str] = &[
        "msedge",
        "microsoftedge",
        "chrome",
        "chromium",
        "firefox",
        "brave",
        "vivaldi",
        "360se",
        "360chrome",
        "qqbrowser",
        "sogou",
        "ucbrowser",
        "yandex",
        "waterfox",
        "librewolf",
        "floorp",
        "thorium",
    ];
    if CONTAINS.iter().any(|keyword| compact.contains(keyword)) {
        return true;
    }
    const EXACT_OR_SUFFIX: &[&str] = &["edge", "opera", "arc", "browser"];
    EXACT_OR_SUFFIX.iter().any(|keyword| {
        lower == *keyword
            || lower.ends_with(&format!("!{keyword}"))
            || lower.ends_with(&format!("\\{keyword}.exe"))
            || lower.ends_with(&format!("/{keyword}.exe"))
            || lower.ends_with(&format!("_{keyword}"))
    })
}

fn is_browser_process(exe_name: &str) -> bool {
    let name = exe_name.trim().to_ascii_lowercase();
    let stem = name.strip_suffix(".exe").unwrap_or(&name);
    matches!(
        stem,
        "msedge"
            | "chrome"
            | "firefox"
            | "brave"
            | "opera"
            | "vivaldi"
            | "chromium"
            | "arc"
            | "360se"
            | "360chrome"
            | "360chromex"
            | "qqbrowser"
            | "qqbrowserx"
            | "sogouexplorer"
            | "ucbrowser"
            | "yandex"
            | "browser"
            | "waterfox"
            | "librewolf"
            | "floorp"
            | "thorium"
    )
}

fn is_browser_window_class(class_name: &str) -> bool {
    let class_name = class_name.trim();
    class_name == "Chrome_WidgetWin_1"
        || class_name == "Chrome_WidgetWin_0"
        || class_name == "MozillaWindowClass"
        || class_name.starts_with("ApplicationFrameWindow")
}

fn create_uia() -> Option<IUIAutomation> {
    unsafe {
        CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
            .or_else(|_| CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER))
            .ok()
    }
}

fn control_type_condition(
    automation: &IUIAutomation,
    control_type: windows::Win32::UI::Accessibility::UIA_CONTROLTYPE_ID,
) -> Option<IUIAutomationCondition> {
    let mut variant = VARIANT::default();
    unsafe {
        (*variant.Anonymous.Anonymous).vt = VT_I4;
        (*variant.Anonymous.Anonymous).Anonymous.lVal = control_type.0;
        automation
            .CreatePropertyCondition(UIA_ControlTypePropertyId, &variant)
            .ok()
    }
}

fn visible_rect(element: &IUIAutomationElement, doc_rect: RECT) -> Option<RECT> {
    unsafe {
        let offscreen = element
            .CurrentIsOffscreen()
            .map(|value| value.as_bool())
            .unwrap_or(true);
        if offscreen {
            return None;
        }
        let rect = element.CurrentBoundingRectangle().ok()?;
        if rect.right <= rect.left || rect.bottom <= rect.top {
            return None;
        }
        let center_x = rect.left + (rect.right - rect.left) / 2;
        let center_y = rect.top + (rect.bottom - rect.top) / 2;
        if center_x < doc_rect.left - DOC_MARGIN
            || center_x > doc_rect.right + DOC_MARGIN
            || center_y < doc_rect.top - DOC_MARGIN
            || center_y > doc_rect.bottom + DOC_MARGIN
        {
            return None;
        }
        Some(rect)
    }
}

fn value_pattern_text(element: &IUIAutomationElement) -> Option<String> {
    unsafe {
        let pattern = element
            .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            .ok()?;
        let text = pattern.CurrentValue().ok()?.to_string();
        let text = text.trim().to_string();
        (!text.is_empty()).then_some(text)
    }
}

fn element_name(element: &IUIAutomationElement) -> String {
    unsafe {
        element
            .CurrentName()
            .map(|name: BSTR| name.to_string())
            .unwrap_or_default()
            .trim()
            .to_string()
    }
}

fn find_elements(
    root: &IUIAutomationElement,
    condition: &IUIAutomationCondition,
) -> Vec<IUIAutomationElement> {
    let Ok(array) = (unsafe { root.FindAll(TreeScope_Descendants, condition) }) else {
        return Vec::new();
    };
    let length = unsafe { array.Length() }.unwrap_or(0);
    let mut elements = Vec::with_capacity(length.max(0) as usize);
    for index in 0..length {
        if let Ok(element) = unsafe { array.GetElement(index) } {
            elements.push(element);
        }
    }
    elements
}

unsafe extern "system" fn enum_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let windows = &mut *(lparam.0 as *mut Vec<HWND>);
    windows.push(hwnd);
    BOOL(1)
}

fn top_level_windows() -> Vec<HWND> {
    let mut windows: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(
            Some(enum_window_proc),
            LPARAM(&mut windows as *mut Vec<HWND> as isize),
        );
    }
    windows
}

fn window_process_info(hwnd: HWND) -> Option<(u32, String)> {
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid == 0 {
        return None;
    }
    let path = process::process_image_path(pid)?;
    let exe = path
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(path.as_str())
        .to_string();
    Some((pid, exe))
}

fn window_class_name(hwnd: HWND) -> String {
    let mut buffer = [0u16; 256];
    let length = unsafe { GetClassNameW(hwnd, &mut buffer) };
    if length <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buffer[..length as usize])
}

fn target_process_ids(aumid: Option<&str>) -> Option<Vec<u32>> {
    let aumid = aumid.map(str::trim).filter(|value| !value.is_empty())?;
    let pids = process::running_process_ids_for_aumid(aumid);
    (!pids.is_empty()).then_some(pids)
}

/// 找到浏览器中当前可见的抖音页面并读取页面提示（完全被动读取）。
///
/// 除 Edge/Chrome/Firefox 等浏览器外，也支持来源 AUMID 指向的其它 WebView2 宿主进程
/// （例如宿主应用的抖音网页辅助窗口）；最终都会校验文档 URL 必须属于抖音域名。
pub(super) fn scan_browser_page(target_aumid: Option<&str>) -> Option<BrowserPageInfo> {
    let automation = create_uia()?;
    let document_condition = control_type_condition(&automation, UIA_DocumentControlTypeId)?;
    let hyperlink_condition = control_type_condition(&automation, UIA_HyperlinkControlTypeId)?;
    let text_condition = control_type_condition(&automation, UIA_TextControlTypeId)?;
    let edit_condition = control_type_condition(&automation, UIA_EditControlTypeId);
    let target_pids = target_process_ids(target_aumid);
    let foreground = unsafe { GetForegroundWindow() };
    let mut best: Option<(i32, BrowserPageInfo)> = None;

    for hwnd in top_level_windows() {
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            continue;
        }
        let Some((pid, exe)) = window_process_info(hwnd) else {
            continue;
        };
        let class_name = window_class_name(hwnd);
        if let Some(pids) = &target_pids {
            if !pids.contains(&pid) {
                continue;
            }
        } else if !is_browser_process(&exe) || !is_browser_window_class(&class_name) {
            continue;
        }
        let Ok(root) = (unsafe { automation.ElementFromHandle(hwnd) }) else {
            continue;
        };
        let Ok(document) = (unsafe { root.FindFirst(TreeScope_Descendants, &document_condition) })
        else {
            continue;
        };
        let document_title = element_name(&document);
        let url = {
            let direct = value_pattern_text(&document).unwrap_or_default();
            if !direct.is_empty() {
                direct
            } else if let Some(edit_condition) = edit_condition.as_ref() {
                find_elements(&root, edit_condition)
                    .iter()
                    .filter_map(value_pattern_text)
                    .find(|text| parse::is_douyin_url(text))
                    .unwrap_or_default()
            } else {
                String::new()
            }
        };
        if !parse::is_douyin_url(&url) {
            continue;
        }
        let doc_rect = unsafe { document.CurrentBoundingRectangle().unwrap_or_default() };
        let mut info = BrowserPageInfo {
            url,
            document_title,
            aweme_id: None,
            author: None,
            title: None,
            position_ms: None,
            duration_ms: None,
            live_status: None,
            author_sec_uid: None,
            scanned_at: Instant::now(),
        };
        if !matches!(info.content(), Some(DouyinContent::Live { .. })) {
            extract_page_hints(
                &document,
                doc_rect,
                &hyperlink_condition,
                &text_condition,
                &mut info,
            );
        }
        let mut score = 100;
        if hwnd == foreground {
            score += 30;
        }
        if info.content().is_some() {
            score += 10;
        }
        if info.document_title.contains("抖音") {
            score += 5;
        }
        if best
            .as_ref()
            .is_none_or(|(best_score, _)| score > *best_score)
        {
            best = Some((score, info));
        }
    }
    best.map(|(_, info)| info)
}

fn extract_page_hints(
    document: &IUIAutomationElement,
    doc_rect: RECT,
    hyperlink_condition: &IUIAutomationCondition,
    text_condition: &IUIAutomationCondition,
    info: &mut BrowserPageInfo,
) {
    // 1) 推荐流 URL 不含视频 ID：取视口内可见的含 aweme_id 链接（当前视频的话题/相关搜索链接）；
    //    同时记录作者超链接（部分卡片用超链接展示 @作者，而不是纯文本）。
    let mut aweme_candidates: Vec<(String, i64)> = Vec::new();
    let mut author_links: Vec<(String, RECT, Option<String>)> = Vec::new();
    for link in find_elements(document, hyperlink_condition) {
        let Some(rect) = visible_rect(&link, doc_rect) else {
            continue;
        };
        let name = element_name(&link);
        let href = value_pattern_text(&link);
        if name.starts_with('@') && in_info_area(&rect, doc_rect) {
            let sec_uid = href.as_deref().and_then(parse::parse_sec_uid_from_href);
            author_links.push((name, rect, sec_uid));
        }
        let Some(href) = href else {
            continue;
        };
        let Some(aweme_id) = parse::parse_aweme_id_from_href(&href) else {
            continue;
        };
        let area =
            i64::from(rect.right - rect.left).max(0) * i64::from(rect.bottom - rect.top).max(0);
        if !aweme_candidates
            .iter()
            .any(|(existing, _)| existing == &aweme_id)
        {
            aweme_candidates.push((aweme_id, area));
        }
    }
    if let Some((aweme_id, _)) = aweme_candidates.into_iter().max_by_key(|(_, area)| *area) {
        info.aweme_id = Some(aweme_id);
    }

    // 2) 可见文本：播放时间标签、作者、标题提示与直播标记。
    let texts = find_elements(document, text_condition);
    let mut visible_texts: Vec<(String, RECT)> = Vec::new();
    let mut clock_labels: Vec<String> = Vec::new();
    for element in &texts {
        let Some(rect) = visible_rect(element, doc_rect) else {
            continue;
        };
        let name = element_name(element);
        if name.is_empty() {
            continue;
        }
        if (parse::parse_clock_ms(&name).is_some() || name == "/")
            && rect.top >= doc_rect.top + (doc_rect.bottom - doc_rect.top) * 2 / 5
        {
            clock_labels.push(name.clone());
        }
        if name == "直播中" && in_info_area(&rect, doc_rect) {
            info.live_status = Some("直播中".to_string());
        }
        visible_texts.push((name, rect));
    }
    if let Some((current, total)) = parse::parse_progress_labels(&clock_labels) {
        info.position_ms = Some(current);
        info.duration_ms = (total > 0).then_some(total);
    }

    let (author, author_sec_uid, title) =
        select_author_and_title(&visible_texts, &author_links, doc_rect);
    info.author = author;
    info.author_sec_uid = author_sec_uid;
    info.title = title;
}

/// 页面左下信息区：排除左侧导航/页脚与右侧互动栏（如底部版权「2026 © 抖音」）。
fn in_info_area(rect: &RECT, doc_rect: RECT) -> bool {
    let doc_width = (doc_rect.right - doc_rect.left).max(1);
    let doc_height = (doc_rect.bottom - doc_rect.top).max(1);
    let center_x = rect.left + (rect.right - rect.left) / 2;
    let center_y = rect.top + (rect.bottom - rect.top) / 2;
    center_x >= doc_rect.left + doc_width * 8 / 100
        && center_x <= doc_rect.left + doc_width * 3 / 5
        && center_y >= doc_rect.top + doc_height * 2 / 5
}

fn looks_like_metric(text: &str) -> bool {
    !text.is_empty()
        && text
            .chars()
            .all(|ch| ch.is_ascii_digit() || matches!(ch, '.' | ',' | '万' | '亿' | ' ' | '+'))
}

fn is_title_candidate(name: &str) -> bool {
    !(name.starts_with('·')
        || name.starts_with('@')
        || name.starts_with("作者声明")
        || name == "/"
        || looks_like_metric(name)
        || parse::parse_clock_ms(name).is_some()
        || matches!(
            name,
            "倍速"
                | "智能"
                | "清屏"
                | "连播"
                | "发送"
                | "听抖音"
                | "直播中"
                | "展开"
                | "收起"
                | "加载中"
        ))
}

fn normalize_author(name: &str) -> Option<String> {
    let author = name
        .trim_start_matches('@')
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    (!author.is_empty() && author.chars().count() <= 32).then_some(author)
}

/// 从可见文本/作者链接中选出作者、作者 sec_uid 与标题提示（纯函数，便于单元测试）。
fn select_author_and_title(
    visible_texts: &[(String, RECT)],
    author_links: &[(String, RECT, Option<String>)],
    doc_rect: RECT,
) -> (Option<String>, Option<String>, Option<String>) {
    let text_author = visible_texts
        .iter()
        .position(|(name, rect)| name.starts_with('@') && in_info_area(rect, doc_rect));
    if let Some(index) = text_author {
        let author = normalize_author(&visible_texts[index].0);
        // 作者行之后、左下方的第一段非时间/非署名文本作为标题提示。
        for (name, rect) in visible_texts.iter().skip(index + 1) {
            if in_info_area(rect, doc_rect) && is_title_candidate(name) && name.chars().count() >= 2
            {
                return (author, None, Some(name.clone()));
            }
        }
        return (author, None, None);
    }
    if let Some((name, author_rect, sec_uid)) = author_links.first() {
        let author = normalize_author(name);
        let author_center_y = author_rect.top + (author_rect.bottom - author_rect.top) / 2;
        // 链接作者下方、最靠近作者行的一段有效文本作为标题（例如推荐流直播卡片的标题）。
        let mut best: Option<(i32, String)> = None;
        for (text, rect) in visible_texts {
            if !in_info_area(rect, doc_rect)
                || !is_title_candidate(text)
                || text.chars().count() < 2
            {
                continue;
            }
            let center_y = rect.top + (rect.bottom - rect.top) / 2;
            if center_y <= author_center_y {
                continue;
            }
            if best.as_ref().is_none_or(|(best_y, _)| center_y < *best_y) {
                best = Some((center_y, text.clone()));
            }
        }
        return (author, sec_uid.clone(), best.map(|(_, title)| title));
    }
    (None, None, None)
}

struct ScanRequest {
    request_id: u64,
    aumid: Option<String>,
}

struct ScanResult {
    request_id: u64,
    page: Option<BrowserPageInfo>,
}

/// 浏览器探测线程入口（独立 MTA 线程，常驻直到媒体线程退出）。
fn worker_loop(rx: Receiver<ScanRequest>, result_tx: Sender<ScanResult>) {
    let com_initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
    while let Ok(request) = rx.recv() {
        // 丢弃排队中的旧请求，只处理最新一次。
        let mut latest = request;
        while let Ok(newer) = rx.try_recv() {
            latest = newer;
        }
        let page = scan_browser_page(latest.aumid.as_deref());
        if result_tx
            .send(ScanResult {
                request_id: latest.request_id,
                page,
            })
            .is_err()
        {
            break;
        }
    }
    if com_initialized {
        unsafe {
            CoUninitialize();
        }
    }
}

/// 外部浏览器抖音页面后台探测器：同一时刻最多一次扫描在途，结果缓存供媒体线程读取。
pub(crate) struct DouyinBrowserMonitor {
    tx: Sender<ScanRequest>,
    rx: Receiver<ScanResult>,
    latest: Option<BrowserPageInfo>,
    latest_request_id: u64,
    pending: bool,
    last_request: Option<Instant>,
    last_aumid: Option<String>,
}

impl DouyinBrowserMonitor {
    pub(crate) fn new() -> Self {
        let (request_tx, request_rx) = mpsc::channel::<ScanRequest>();
        let (result_tx, result_rx) = mpsc::channel::<ScanResult>();
        let _ = thread::Builder::new()
            .name("winx-douyin-browser".to_string())
            .spawn(move || worker_loop(request_rx, result_tx));
        Self {
            tx: request_tx,
            rx: result_rx,
            latest: None,
            latest_request_id: 0,
            pending: false,
            last_request: None,
            last_aumid: None,
        }
    }

    pub(crate) fn reset(&mut self) {
        self.latest = None;
        self.pending = false;
        self.last_aumid = None;
        self.last_request = None;
        self.latest_request_id = 0;
    }

    /// 媒体线程在 SMTC 来源为浏览器时调用；按固定间隔异步发起一次扫描。
    pub(crate) fn request_scan(&mut self, source_aumid: Option<&str>, now: Instant) {
        self.drain();
        let aumid = source_aumid.map(str::to_string);
        if self.last_aumid != aumid {
            self.last_aumid = aumid;
            self.latest = None;
            self.latest_request_id = 0;
            self.last_request = None;
        }
        if self.pending {
            return;
        }
        if self
            .last_request
            .is_some_and(|last| now.saturating_duration_since(last) < SCAN_INTERVAL)
        {
            return;
        }
        self.latest_request_id = self.latest_request_id.wrapping_add(1).max(1);
        let request = ScanRequest {
            request_id: self.latest_request_id,
            aumid: self.last_aumid.clone(),
        };
        if self.tx.send(request).is_ok() {
            self.pending = true;
            self.last_request = Some(now);
        }
    }

    /// 读取最近一次扫描到的页面信息（若最近一次扫描未发现抖音页面则为 `None`）。
    pub(crate) fn latest(&mut self) -> Option<BrowserPageInfo> {
        self.drain();
        self.latest.clone()
    }

    fn drain(&mut self) {
        while let Ok(result) = self.rx.try_recv() {
            self.pending = false;
            if result.request_id == self.latest_request_id {
                self.latest = result.page;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_browser_aumids() {
        assert!(is_browser_aumid("MSEdge"));
        assert!(is_browser_aumid("Microsoft Edge"));
        assert!(is_browser_aumid("Chrome"));
        assert!(is_browser_aumid("chrome.exe"));
        assert!(is_browser_aumid("Mozilla Firefox"));
        assert!(is_browser_aumid("Brave"));
        assert!(!is_browser_aumid("kugou"));
        assert!(!is_browser_aumid("cloudmusic.exe"));
        assert!(!is_browser_aumid("QQMusic.exe"));
        assert!(!is_browser_aumid(""));
    }

    #[test]
    fn selects_live_card_title_and_ignores_footer_copyright() {
        let doc = RECT {
            left: 6,
            top: 120,
            right: 2555,
            bottom: 1523,
        };
        let texts = vec![
            (
                "2026 © 抖音".to_string(),
                RECT {
                    left: 42,
                    top: 1384,
                    right: 145,
                    bottom: 1410,
                },
            ),
            (
                "直播中".to_string(),
                RECT {
                    left: 276,
                    top: 1310,
                    right: 330,
                    bottom: 1336,
                },
            ),
            (
                "你的关注".to_string(),
                RECT {
                    left: 351,
                    top: 1310,
                    right: 423,
                    bottom: 1336,
                },
            ),
            (
                "欢迎来到下层区(横屏解锁全部画面)".to_string(),
                RECT {
                    left: 270,
                    top: 1402,
                    right: 599,
                    bottom: 1432,
                },
            ),
        ];
        let links = vec![(
            "@张珏".to_string(),
            RECT {
                left: 270,
                top: 1362,
                right: 2429,
                bottom: 1401,
            },
            Some("MS4wLjABAAAAKDI5l5Rjf3PKKdV5uT7gu1Z5En1d6z2WRUhgGuK3QnQ".to_string()),
        )];
        let (author, sec_uid, title) = select_author_and_title(&texts, &links, doc);
        assert_eq!(author.as_deref(), Some("张珏"));
        assert!(sec_uid
            .as_deref()
            .is_some_and(|value| value.starts_with("MS4w")));
        assert_eq!(title.as_deref(), Some("欢迎来到下层区(横屏解锁全部画面)"));

        let text_author_texts = vec![
            (
                "@小七动漫".to_string(),
                RECT {
                    left: 270,
                    top: 1246,
                    right: 425,
                    bottom: 1293,
                },
            ),
            (
                "· 12月14日".to_string(),
                RECT {
                    left: 432,
                    top: 1253,
                    right: 552,
                    bottom: 1285,
                },
            ),
            (
                "【国之护航】P1-5".to_string(),
                RECT {
                    left: 270,
                    top: 1298,
                    right: 942,
                    bottom: 1335,
                },
            ),
        ];
        let (author, _, title) = select_author_and_title(&text_author_texts, &[], doc);
        assert_eq!(author.as_deref(), Some("小七动漫"));
        assert_eq!(title.as_deref(), Some("【国之护航】P1-5"));
    }
}
