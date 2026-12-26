//! WinX 原生 Toast 控制器与界面：使用 winx-ui 分层窗口框架渲染弹性动画卡片。
//!
//! 调用方拥有 toast 注册表、规范化与淘汰规则；这里把当前完整有序列表与锚点交给
//! ToastApp，同屏最多 3 张、其余排队，支持四种角落锚点、悬停暂停、独立计时、
//! loading 流光、动作/关闭/整卡点击与排队胶囊清空。

use std::collections::{HashSet, VecDeque};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};
use winx_ui::{Gfx, LayeredApp, LayeredWindow, WindowEnv, WindowInit, WindowSpec};

pub(super) mod icon;
pub(super) mod ui;

use self::icon::ToastIconResolver;
use self::ui::{ToastHit, ToastUi, CANVAS_H, CANVAS_W, MARGIN};
use crate::toast_api::{WinxToastAnchor, WinxToastEvent, WinxToastItem};

const CLASS_NAME: &str = "WinXToastWindow";
const WINDOW_TITLE: &str = "WinX 通知";
const TIMER_TICK_ID: usize = 10;
const TIMER_TICK_INTERVAL: u32 = 50;
const WM_APP_SYNC: u32 = WM_APP + 8;
const WM_APP_HIDE: u32 = WM_APP + 10;
const WM_APP_ICON: u32 = WM_APP + 12;
/// UI 线程为图标源字符串保留的 LRU 上限；数据 URL 通常几 KB，避免长会话无限累积。
const MAX_RESOLVED_ICON_SOURCES: usize = 48;

type ToastCallback = Arc<dyn Fn(WinxToastEvent) + Send + Sync + 'static>;

#[derive(Default)]
struct ToastModel {
    items: Vec<WinxToastItem>,
    anchor: WinxToastAnchor,
    revision: u64,
}

enum EventMessage {
    Event(WinxToastEvent),
    Stop,
}

struct ToastShared {
    model: Mutex<ToastModel>,
    pointer_over: AtomicBool,
    event_tx: Mutex<mpsc::Sender<EventMessage>>,
}

impl ToastShared {
    fn send_event(&self, event: WinxToastEvent) {
        if let Ok(sender) = self.event_tx.lock() {
            let _ = sender.send(EventMessage::Event(event));
        }
    }

    fn stop_events(&self) {
        if let Ok(sender) = self.event_tx.lock() {
            let _ = sender.send(EventMessage::Stop);
        }
    }
}

/// 原生 Toast 控制器：可跨线程调用，内部持有独立 UI 线程和事件线程。
pub struct WinxToastController {
    shared: Arc<ToastShared>,
    window: LayeredWindow,
    event_thread: Mutex<Option<JoinHandle<()>>>,
}

impl WinxToastController {
    /// 启动原生 Toast 窗口线程与事件分发线程。
    pub fn start<F>(callback: F) -> Result<Self, String>
    where
        F: Fn(WinxToastEvent) + Send + Sync + 'static,
    {
        let callback: ToastCallback = Arc::new(callback);
        let (event_tx, event_rx) = mpsc::channel::<EventMessage>();
        let event_thread = thread::Builder::new()
            .name("winx-toast-events".to_string())
            .spawn(move || {
                while let Ok(message) = event_rx.recv() {
                    match message {
                        EventMessage::Event(event) => callback(event),
                        EventMessage::Stop => break,
                    }
                }
            })
            .map_err(|error| format!("启动 WinX Toast 事件线程失败：{error}"))?;

        let shared = Arc::new(ToastShared {
            model: Mutex::new(ToastModel::default()),
            pointer_over: AtomicBool::new(false),
            event_tx: Mutex::new(event_tx),
        });

        let thread_shared = Arc::clone(&shared);
        let window = match LayeredWindow::spawn("winx-toast-ui", toast_window_spec(), move |init| {
            ToastApp::new(thread_shared, &init)
        }) {
            Ok(window) => window,
            Err(error) => {
                shared.stop_events();
                let _ = event_thread.join();
                return Err(error);
            }
        };

        Ok(Self {
            shared,
            window,
            event_thread: Mutex::new(Some(event_thread)),
        })
    }

    /// 用调用方当前完整有序列表与锚点刷新渲染（非阻塞，合并到 UI 线程下一帧）。
    pub fn set_items(&self, items: Vec<WinxToastItem>, anchor: WinxToastAnchor) {
        {
            let Ok(mut model) = self.shared.model.lock() else {
                return;
            };
            model.revision = model.revision.wrapping_add(1);
            model.items = items;
            model.anchor = anchor;
        }
        self.window.post(WM_APP_SYNC, 0, 0);
    }

    /// 光标当前是否停在任意通知卡片/排队胶囊上（悬停暂停的权威状态）。
    pub fn pointer_over(&self) -> bool {
        self.shared.pointer_over.load(Ordering::SeqCst)
    }

    /// 立即清空当前绘制并隐藏窗口（不播放退场动画）。
    pub fn hide_immediately(&self) {
        self.window.post(WM_APP_HIDE, 0, 0);
    }

    /// 结束窗口线程与事件线程（幂等）。
    pub fn shutdown(&self) {
        self.window.shutdown();
        self.shared.stop_events();
        if let Ok(mut guard) = self.event_thread.lock() {
            if let Some(thread) = guard.take() {
                let _ = thread.join();
            }
        }
    }
}

impl Drop for WinxToastController {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn toast_window_spec() -> WindowSpec {
    WindowSpec {
        class_name: CLASS_NAME,
        title: WINDOW_TITLE,
        initial_canvas: (CANVAS_W, CANVAS_H),
        click_through: false,
    }
}

fn compute_canvas_h(work: winx_ui::WorkArea, dpi: f32) -> f32 {
    let scale = (dpi / 96.0).max(0.5);
    let logical_h = (work.bottom - work.top).max(1) as f32 / scale;
    CANVAS_H.min((logical_h - MARGIN * 2.0).max(180.0))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

struct ToastApp {
    ui: ToastUi,
    shared: Arc<ToastShared>,
    pressed: Option<ToastHit>,
    applied_revision: u64,
    theme_version: u64,
    /// 自定义 Toast 图标的异步解析器（独立 MTA 线程，不阻塞 UI 线程）。
    icons: ToastIconResolver,
    /// 已提交解析的图标源（含解析中/失败/已缓存），避免重复请求。
    icon_sources: HashSet<String>,
    /// 图标源 LRU 顺序：超出上限时从最旧开始移除缓存并允许重新请求。
    icon_order: VecDeque<String>,
}

struct AdvanceOutcome {
    redraw: bool,
    keep: bool,
}

impl ToastApp {
    fn new(shared: Arc<ToastShared>, init: &WindowInit) -> Result<Self, String> {
        let mut ui = ToastUi::new();
        ui.set_theme(crate::theme::is_light());
        let hwnd = init.hwnd;
        let icons = ToastIconResolver::start(move || unsafe {
            let _ = PostMessageW(
                Some(HWND(hwnd as *mut c_void)),
                WM_APP_ICON,
                WPARAM(0),
                LPARAM(0),
            );
        })?;
        Ok(Self {
            ui,
            shared,
            pressed: None,
            applied_revision: 0,
            theme_version: crate::theme::theme_version(),
            icons,
            icon_sources: HashSet::new(),
            icon_order: VecDeque::new(),
        })
    }

    /// 为当前列表里出现的自定义图标源提交后台解析请求；已请求过的源直接复用。
    fn request_icons(&mut self, items: &[WinxToastItem]) {
        for source in items.iter().filter_map(|item| item.icon.as_deref()) {
            let source = source.trim();
            if source.is_empty() || self.icon_sources.contains(source) {
                continue;
            }
            while self.icon_order.len() >= MAX_RESOLVED_ICON_SOURCES {
                let Some(old) = self.icon_order.pop_front() else {
                    break;
                };
                self.icon_sources.remove(&old);
                self.ui.remove_icon(&old);
            }
            if self.icons.request(source.to_string()) {
                self.icon_sources.insert(source.to_string());
                self.icon_order.push_back(source.to_string());
            }
        }
    }

    /// 把后台解析完成的图标位图交给 UI；一旦有新图像到达立即请求重绘。
    fn apply_icon_results(&mut self, env: &mut WindowEnv) {
        let mut changed = false;
        for result in self.icons.drain() {
            if let Some(image) = result.image {
                self.ui.set_icon_image(&result.source, image);
                changed = true;
            }
        }
        if changed && self.ui.has_entries() {
            if !env.is_visible() {
                env.request_show();
            }
            env.request_animation();
        }
    }

    fn sync_theme(&mut self) -> bool {
        let version = crate::theme::theme_version();
        if version == self.theme_version {
            return false;
        }
        self.theme_version = version;
        self.ui.set_theme(crate::theme::is_light());
        true
    }

    fn dispatch(&self, events: Vec<WinxToastEvent>) {
        for event in events {
            self.shared.send_event(event);
        }
    }

    fn publish_pointer_over(&self) {
        self.shared
            .pointer_over
            .store(self.ui.pointer_over(), Ordering::SeqCst);
    }

    fn hide_now(&mut self, env: &mut WindowEnv) {
        self.pressed = None;
        self.ui.set_hover(None);
        self.shared.pointer_over.store(false, Ordering::SeqCst);
        env.hide_window();
    }

    fn sync_from_shared(&mut self, env: &mut WindowEnv) {
        let (items, anchor, revision) = {
            let Ok(model) = self.shared.model.lock() else {
                return;
            };
            if model.revision == self.applied_revision {
                return;
            }
            (model.items.clone(), model.anchor, model.revision)
        };
        self.request_icons(&items);
        self.apply_model(env, items, anchor, revision);
    }

    fn apply_model(
        &mut self,
        env: &mut WindowEnv,
        items: Vec<WinxToastItem>,
        anchor: WinxToastAnchor,
        revision: u64,
    ) {
        self.applied_revision = revision;
        self.sync_theme();
        let was_visible = env.is_visible();

        if !items.is_empty() && !was_visible {
            env.refresh_monitor();
        }
        let canvas_h = compute_canvas_h(env.work(), env.dpi());
        let changed = match env.gfx() {
            Some(gfx) => self.ui.sync_items(items, anchor, canvas_h, gfx),
            None => false,
        };
        let _ = changed;

        if !self.ui.has_entries() {
            if env.is_visible() {
                self.hide_now(env);
            }
            return;
        }

        if !env.is_visible() {
            env.ensure_timer(TIMER_TICK_ID, TIMER_TICK_INTERVAL);
            self.publish_pointer_over();
            env.request_show();
            env.request_animation();
        } else {
            self.publish_pointer_over();
            env.request_animation();
        }
    }

    fn advance(&mut self, env: &mut WindowEnv, elapsed_ms: f64, max_dt: f32) -> AdvanceOutcome {
        let theme_changed = self.sync_theme();
        let dt = ((elapsed_ms / 1000.0) as f32).clamp(0.0001, max_dt);
        let spring_active = self.ui.step(dt);
        let (tick_redraw, events) = self.ui.tick(elapsed_ms, now_ms());
        self.dispatch(events);
        self.publish_pointer_over();
        if !self.ui.has_entries() {
            self.hide_now(env);
            return AdvanceOutcome {
                redraw: false,
                keep: false,
            };
        }
        AdvanceOutcome {
            redraw: spring_active || tick_redraw || theme_changed,
            keep: spring_active || self.ui.wants_continuous_frames(),
        }
    }
}

impl LayeredApp for ToastApp {
    fn canvas_size(&self, env: &WindowEnv) -> (f32, f32) {
        (CANVAS_W, compute_canvas_h(env.work(), env.dpi()))
    }

    fn window_origin(&self, env: &WindowEnv, pixel_size: (i32, i32)) -> (i32, i32) {
        let scale = env.scale();
        let work = env.work();
        let margin = (MARGIN * scale).round() as i32;
        let min_x = work.left + margin;
        let max_x = (work.right - pixel_size.0 - margin).max(min_x);
        let x = if self.ui.anchor.is_left() {
            min_x
        } else {
            max_x
        };
        let min_y = work.top + margin;
        let max_y = (work.bottom - pixel_size.1 - margin).max(min_y);
        let y = if self.ui.anchor.is_top() {
            min_y
        } else {
            max_y
        };
        (x, y)
    }

    fn draw(&self, gfx: &Gfx) {
        self.ui.draw(gfx);
    }

    fn frame(&mut self, env: &mut WindowEnv, elapsed_ms: f64) -> bool {
        if !env.is_visible() {
            return false;
        }
        self.advance(env, elapsed_ms, 0.05).keep
    }

    fn hit_test(&self, point: (f32, f32)) -> bool {
        self.ui.hit_test_visible_shape(point.0, point.1)
    }

    fn cursor_hand(&self) -> bool {
        self.ui.cursor_hand()
    }

    fn on_mouse_move(&mut self, env: &mut WindowEnv, point: (f32, f32)) {
        if !env.is_visible() {
            return;
        }
        let hit = self.ui.hit_test(point.0, point.1);
        if self.ui.set_hover(hit) {
            self.publish_pointer_over();
            env.request_animation();
        }
    }

    fn on_mouse_leave(&mut self, env: &mut WindowEnv) {
        if self.ui.set_hover(None) {
            self.publish_pointer_over();
            env.request_animation();
        }
    }

    fn on_mouse_down(&mut self, env: &mut WindowEnv, point: (f32, f32)) -> bool {
        if !env.is_visible() {
            return false;
        }
        if let Some(hit) = self.ui.hit_test(point.0, point.1) {
            self.pressed = Some(hit);
            true
        } else {
            false
        }
    }

    fn on_mouse_up(&mut self, env: &mut WindowEnv, point: (f32, f32)) {
        if !env.is_visible() {
            self.pressed = None;
            return;
        }
        let up_hit = self.ui.hit_test(point.0, point.1);
        if let Some(pressed) = self.pressed.take() {
            if up_hit.as_ref() == Some(&pressed) {
                let events = self.ui.on_click(&pressed);
                self.dispatch(events);
            }
        }
        let hover = self.ui.hit_test(point.0, point.1);
        self.ui.set_hover(hover);
        self.publish_pointer_over();
        env.request_animation();
    }

    fn on_capture_changed(&mut self, _env: &mut WindowEnv) {
        self.pressed = None;
    }

    fn on_timer(&mut self, env: &mut WindowEnv, id: usize, elapsed_ms: f64) {
        if id != TIMER_TICK_ID || !env.is_visible() || env.is_animating() {
            return;
        }
        let outcome = self.advance(env, elapsed_ms, 0.5);
        if outcome.redraw && env.is_visible() {
            env.request_animation();
        }
    }

    fn on_surface_changed(&mut self, env: &mut WindowEnv) {
        self.ui.canvas_h = env.canvas_size().1;
    }

    fn on_message(
        &mut self,
        env: &mut WindowEnv,
        msg: u32,
        _wparam: usize,
        _lparam: isize,
    ) -> Option<isize> {
        match msg {
            WM_APP_SYNC => {
                self.sync_from_shared(env);
                Some(0)
            }
            WM_APP_HIDE => {
                self.ui.clear_immediately();
                if env.is_visible() {
                    self.hide_now(env);
                }
                Some(0)
            }
            WM_APP_ICON => {
                self.apply_icon_results(env);
                Some(0)
            }
            _ => None,
        }
    }

    fn on_close(&mut self, env: &mut WindowEnv) {
        if env.is_visible() {
            self.hide_now(env);
        }
    }

    fn on_destroy(&mut self, _env: &mut WindowEnv) {
        self.shared.pointer_over.store(false, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controller_starts_hidden_and_shuts_down() {
        let controller = WinxToastController::start(|_| {}).expect("WinX Toast 窗口控制器应能启动");
        assert!(!controller.pointer_over());
        controller.set_items(Vec::new(), WinxToastAnchor::BottomRight);
        controller.hide_immediately();
        controller.shutdown();
    }
}
