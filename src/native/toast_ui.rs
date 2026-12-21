//! WinX 原生 Toast 界面：弹性入场/退场、栈重排、排队胶囊、进度与动作按钮。
//!
//! 所有绘制仍走同一套 Direct2D 分层窗口固定画布；调用方只提供有序 Toast 列表与锚点，
//! 渲染器在 UI 线程负责最多 3 条同屏、其余排队、倒计时/悬停暂停、动作命中与事件回传。

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use crate::theme::Palette;
use crate::toast_api::{
    WinxToastAction, WinxToastAnchor, WinxToastEvent, WinxToastItem, WinxToastKind,
};
use winx_ui::gfx::{Color, Font, Gfx, ImageData, Rect, TextAlign, VAlign};

/// 离屏预览用的自定义图标源键；预览渲染器会直接注入对应的合成位图，不经过网络/解码。
pub(crate) const PREVIEW_ICON_SOURCE: &str = "preview:toast-icon";

/// 固定画布逻辑尺寸（宽 400 = 卡片 368 + 两侧 16 投影留白）。
pub const CANVAS_W: f32 = 400.0;
pub const CANVAS_H: f32 = 560.0;
pub const MARGIN: f32 = 20.0;

const CARD_W: f32 = 368.0;
const CARD_X: f32 = 16.0;
const CARD_RADIUS: f32 = 14.0;
const CARD_PAD_X: f32 = 14.0;
const CARD_PAD_TOP: f32 = 13.0;
const CARD_PAD_BOTTOM: f32 = 13.0;
const ICON_TILE: f32 = 22.0;
const ICON_GAP: f32 = 10.0;
const CARD_TEXT_X: f32 = CARD_PAD_X + ICON_TILE + ICON_GAP;
const CLOSE_SIZE: f32 = 16.0;
const CLOSE_SLOT: f32 = 24.0;
const MAX_VISIBLE: usize = 3;
const CARD_GAP: f32 = 8.0;
const STACK_PAD: f32 = 16.0;
const PILL_H: f32 = 28.0;
const PILL_W: f32 = 128.0;
const QUEUE_TIMEOUT_MS: u64 = 15_000;
const LEAVE_MS: u64 = 185;
const ACTION_H: f32 = 26.0;
const PROGRESS_INSET: f32 = 14.0;
/// 显式进度更新的指数平滑速率（约 60ms 时间常数），帧率无关。
const PROGRESS_SMOOTH_RATE: f32 = 16.0;
const PROGRESS_EPSILON: f32 = 0.0008;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToastHit {
    Card(String),
    Action(String),
    Close(String),
    Queue,
}

#[derive(Clone, Copy, Debug, Default)]
struct Spring {
    value: f32,
    velocity: f32,
    target: f32,
}

impl Spring {
    fn new(value: f32) -> Self {
        Self {
            value,
            velocity: 0.0,
            target: value,
        }
    }

    fn snap(&mut self, value: f32) {
        self.value = value;
        self.target = value;
        self.velocity = 0.0;
    }

    fn step(&mut self, dt: f32, stiffness: f32, damping: f32) -> bool {
        let delta = self.target - self.value;
        if delta.abs() < 0.0006 && self.velocity.abs() < 0.003 {
            self.value = self.target;
            self.velocity = 0.0;
            return false;
        }
        let dt = dt.clamp(0.0001, 0.05);
        let steps = ((dt / 0.008).ceil() as usize).max(1);
        let h = dt / steps as f32;
        for _ in 0..steps {
            let acceleration = delta * stiffness - self.velocity * damping;
            self.velocity += acceleration * h;
            self.value += self.velocity * h;
        }
        if (self.target - self.value).abs() < 0.0006 && self.velocity.abs() < 0.003 {
            self.value = self.target;
            self.velocity = 0.0;
            false
        } else {
            true
        }
    }

    fn step_toward(&mut self, target: f32, dt: f32, stiffness: f32, damping: f32) -> bool {
        self.target = target;
        self.step(dt, stiffness, damping)
    }
}

struct ToastEntry {
    item: WinxToastItem,
    full_h: f32,
    title_h: f32,
    desc_h: f32,
    action_w: f32,
    measured: bool,
    visible: bool,
    leaving: bool,
    leave_y: f32,
    leave_started: Option<Instant>,
    enter: Spring,
    y: Spring,
    leave: Spring,
    hover: Spring,
    action_hover: Spring,
    close_hover: Spring,
    needs_y_init: bool,
    remaining_ms: Option<f64>,
    timer_active: bool,
    /// 实际绘制的显式进度，平滑追随 `item.progress`，避免宿主更新跳变。
    progress_shown: f32,
}

impl ToastEntry {
    fn new(item: WinxToastItem) -> Self {
        let progress_shown = item.progress.unwrap_or(0.0).clamp(0.0, 1.0);
        Self {
            item,
            full_h: 44.0,
            progress_shown,
            title_h: 18.0,
            desc_h: 0.0,
            action_w: 0.0,
            measured: false,
            visible: false,
            leaving: false,
            leave_y: 0.0,
            leave_started: None,
            enter: Spring::new(0.0),
            y: Spring::new(0.0),
            leave: Spring::new(0.0),
            hover: Spring::new(0.0),
            action_hover: Spring::new(0.0),
            close_hover: Spring::new(0.0),
            needs_y_init: true,
            remaining_ms: None,
            timer_active: false,
        }
    }

    fn text_width(&self) -> f32 {
        CARD_W
            - CARD_TEXT_X
            - CARD_PAD_X
            - if self.item.dismissible {
                CLOSE_SLOT
            } else {
                0.0
            }
    }

    fn close_rect_local(&self) -> Option<Rect> {
        self.item.dismissible.then(|| {
            Rect::new(
                CARD_W - CARD_PAD_X - CLOSE_SIZE,
                11.0,
                CLOSE_SIZE,
                CLOSE_SIZE,
            )
        })
    }

    fn progress_animating(&self) -> bool {
        self.item
            .progress
            .map(|target| (target.clamp(0.0, 1.0) - self.progress_shown).abs() > PROGRESS_EPSILON)
            .unwrap_or(false)
    }

    fn action_rect_local(&self) -> Option<Rect> {
        self.item.action.as_ref()?;
        let mut y = CARD_PAD_TOP + self.title_h;
        if self.desc_h > 0.0 {
            y += 3.0 + self.desc_h;
        }
        y += 3.0;
        Some(Rect::new(CARD_TEXT_X, y, self.action_w, ACTION_H))
    }
}

#[derive(Clone, Debug)]
struct ToastBox {
    id: String,
    rect: Rect,
    action: Option<Rect>,
    close: Option<Rect>,
}

pub struct ToastUi {
    light: bool,
    active: Vec<ToastEntry>,
    leaving: Vec<ToastEntry>,
    /// 已解析的 Toast 自定义图标：通用图片源字符串 -> 预乘 BGRA 位图（由调用方异步填充）。
    icon_images: HashMap<String, ImageData>,
    pub anchor: WinxToastAnchor,
    pub canvas_h: f32,
    hover: Option<ToastHit>,
    pressed: Option<ToastHit>,
    paused: bool,
    loading_phase: f32,
    title_line_h: f32,
    desc_line_h: f32,
    metrics_ready: bool,
    queue_hover: Spring,
    queue_label: String,
}

impl ToastUi {
    pub fn new() -> Self {
        Self {
            light: false,
            active: Vec::new(),
            leaving: Vec::new(),
            icon_images: HashMap::new(),
            anchor: WinxToastAnchor::BottomRight,
            canvas_h: CANVAS_H,
            hover: None,
            pressed: None,
            paused: false,
            loading_phase: 0.0,
            title_line_h: 18.0,
            desc_line_h: 18.0,
            metrics_ready: false,
            queue_hover: Spring::new(0.0),
            queue_label: String::new(),
        }
    }

    pub fn set_theme(&mut self, light: bool) {
        self.light = light;
    }

    /// 注入一张已解析完成的自定义图标位图；`source` 与 [`WinxToastItem::icon`] 对应。
    pub fn set_icon_image(&mut self, source: &str, image: ImageData) {
        let source = source.trim();
        if !source.is_empty() {
            self.icon_images.insert(source.to_string(), image);
        }
    }

    /// 移除缓存的图标位图（例如上层 LRU 淘汰时）；之后对应条目会回退到 `kind` 默认图标。
    pub fn remove_icon(&mut self, source: &str) {
        self.icon_images.remove(source.trim());
    }

    fn palette(&self) -> Palette {
        crate::theme::palette(self.light)
    }

    /// 是否需要在 vsync 帧循环里连续驱动。
    ///
    /// 倒计时进度条与 loading 流光都按 vsync 连续推进，避免 50ms 定时器造成 20fps 跳步；
    /// 显式进度更新在平滑追值期间同样保持连续帧；悬停暂停倒计时/流光后若无其它动画即可进入静止。
    pub fn wants_continuous_frames(&self) -> bool {
        if !self.leaving.is_empty() {
            return true;
        }
        let visible_count = self.active.len().min(MAX_VISIBLE);
        self.active.iter().take(visible_count).any(|entry| {
            if !entry.visible {
                return false;
            }
            if entry.progress_animating() {
                return true;
            }
            if self.paused {
                return false;
            }
            (entry.timer_active && entry.remaining_ms.is_some())
                || (entry.item.kind == WinxToastKind::Loading && entry.item.progress.is_none())
        })
    }

    pub fn has_entries(&self) -> bool {
        !self.active.is_empty() || !self.leaving.is_empty()
    }

    pub fn queued_count(&self) -> usize {
        self.active.len().saturating_sub(MAX_VISIBLE)
    }

    pub fn pointer_over(&self) -> bool {
        self.hover.is_some()
    }

    pub fn cursor_hand(&self) -> bool {
        match &self.hover {
            Some(ToastHit::Action(_) | ToastHit::Close(_) | ToastHit::Queue) => true,
            Some(ToastHit::Card(id)) => self
                .active
                .iter()
                .take(MAX_VISIBLE)
                .find(|entry| entry.item.id == *id)
                .map(|entry| entry.item.click_action_id.is_some())
                .unwrap_or(false),
            None => false,
        }
    }

    fn ensure_metrics(&mut self, g: &Gfx) {
        if self.metrics_ready {
            return;
        }
        self.title_line_h = g.measure_text("测", Font::Title, 1000.0).height.max(14.0);
        self.desc_line_h = g.measure_text("测", Font::Body, 1000.0).height.max(14.0);
        self.metrics_ready = true;
    }

    fn layout_changed(old: &WinxToastItem, new: &WinxToastItem) -> bool {
        old.title != new.title
            || old.description != new.description
            || old.dismissible != new.dismissible
            || old.action.as_ref().map(|action| action.label.as_str())
                != new.action.as_ref().map(|action| action.label.as_str())
    }

    fn measure_entry(entry: &mut ToastEntry, g: &Gfx, title_line_h: f32, desc_line_h: f32) {
        let text_w = entry.text_width();
        let title_h = g
            .measure_text(&entry.item.title, Font::Title, text_w)
            .height
            .clamp(title_line_h, title_line_h * 2.0);
        let desc_h = match entry.item.description.as_deref() {
            Some(text) if !text.trim().is_empty() => g
                .measure_text(text, Font::Body, text_w)
                .height
                .clamp(desc_line_h, desc_line_h * 3.0),
            _ => 0.0,
        };
        let action_w = match &entry.item.action {
            Some(action) => (g.text_width(&action.label, Font::Label) + 22.0).min(text_w),
            None => 0.0,
        };
        let desc_block = if desc_h > 0.0 { 3.0 + desc_h } else { 0.0 };
        let action_block = if entry.item.action.is_some() {
            3.0 + ACTION_H
        } else {
            0.0
        };
        entry.title_h = title_h;
        entry.desc_h = desc_h;
        entry.action_w = action_w;
        entry.full_h =
            (CARD_PAD_TOP + title_h + desc_block + action_block + CARD_PAD_BOTTOM).max(44.0);
        entry.measured = true;
    }

    fn refresh_queue_label(&mut self) {
        let queued = self.queued_count();
        if queued == 0 {
            self.queue_label.clear();
        } else {
            self.queue_label = format!("还有 {queued} 条通知");
        }
        if queued == 0 {
            if self.hover == Some(ToastHit::Queue) {
                self.hover = None;
                self.paused = false;
            }
        }
    }

    fn push_leaving(&mut self, mut entry: ToastEntry) {
        entry.leaving = true;
        entry.visible = false;
        entry.leave_y = entry.y.value;
        entry.leave_started = Some(Instant::now());
        entry.leave = Spring::new(0.0);
        entry.leave.target = 1.0;
        entry.timer_active = false;
        self.leaving.push(entry);
    }

    fn validate_hover(&mut self) {
        let stale = match &self.hover {
            Some(ToastHit::Card(id) | ToastHit::Action(id) | ToastHit::Close(id)) => self
                .active
                .iter()
                .take(MAX_VISIBLE)
                .all(|entry| !entry.visible || entry.item.id != *id),
            Some(ToastHit::Queue) => self.active.len() <= MAX_VISIBLE,
            None => false,
        };
        if stale {
            self.hover = None;
            self.pressed = None;
            self.paused = false;
        }
    }

    fn update_visibility(&mut self) {
        for index in 0..self.active.len() {
            let should_visible = index < MAX_VISIBLE;
            let entry = &mut self.active[index];
            if should_visible {
                if !entry.visible {
                    entry.visible = true;
                    entry.leaving = false;
                    entry.enter = Spring::new(0.0);
                    entry.enter.target = 1.0;
                    entry.y = Spring::new(0.0);
                    entry.needs_y_init = true;
                    entry.remaining_ms = entry.item.duration_ms.map(|d| d as f64);
                    entry.timer_active = entry.remaining_ms.is_some();
                    entry.progress_shown = entry.item.progress.unwrap_or(0.0).clamp(0.0, 1.0);
                }
            } else {
                entry.visible = false;
                entry.timer_active = false;
            }
        }
        self.refresh_queue_label();
        self.validate_hover();
    }

    /// 用调用方的完整有序列表对账：新增/更新条目、缺失条目走退场、维持可见顺序。
    pub fn sync_items(
        &mut self,
        items: Vec<WinxToastItem>,
        anchor: WinxToastAnchor,
        canvas_h: f32,
        g: &Gfx,
    ) -> bool {
        self.ensure_metrics(g);
        self.anchor = anchor;
        self.canvas_h = canvas_h.max(200.0);

        let incoming_ids: HashSet<String> = items.iter().map(|item| item.id.clone()).collect();
        self.leaving
            .retain(|entry| !incoming_ids.contains(&entry.item.id));

        let mut existing: HashMap<String, ToastEntry> = self
            .active
            .drain(..)
            .map(|entry| (entry.item.id.clone(), entry))
            .collect();
        let mut next_active = Vec::with_capacity(items.len());

        for item in items {
            if let Some(mut entry) = existing.remove(&item.id) {
                if entry.item.version != item.version || entry.item != item || !entry.measured {
                    let needs_measure = !entry.measured || Self::layout_changed(&entry.item, &item);
                    let was_visible = entry.visible;
                    entry.item = item;
                    if needs_measure {
                        Self::measure_entry(&mut entry, g, self.title_line_h, self.desc_line_h);
                    }
                    if entry.visible {
                        entry.remaining_ms = entry.item.duration_ms.map(|d| d as f64);
                        entry.timer_active = entry.remaining_ms.is_some();
                    }
                    match entry.item.progress {
                        Some(target) if was_visible => {
                            // 可见时显式进度从当前绘制值平滑追随目标，不在更新瞬间跳变。
                            let target = target.clamp(0.0, 1.0);
                            if (target - entry.progress_shown).abs() <= PROGRESS_EPSILON {
                                entry.progress_shown = target;
                            }
                        }
                        Some(target) => entry.progress_shown = target.clamp(0.0, 1.0),
                        None => entry.progress_shown = 0.0,
                    }
                }
                next_active.push(entry);
            } else {
                let mut entry = ToastEntry::new(item);
                Self::measure_entry(&mut entry, g, self.title_line_h, self.desc_line_h);
                next_active.push(entry);
            }
        }

        for (_, entry) in existing {
            if entry.visible {
                self.push_leaving(entry);
            }
        }

        self.active = next_active;
        self.update_visibility();
        true
    }

    pub fn step(&mut self, dt: f32) -> bool {
        let mut active = false;
        let hover = self.hover.clone();
        let visible_count = self.active.len().min(MAX_VISIBLE);
        let has_queue = self.active.len() > MAX_VISIBLE;

        let gaps = if visible_count > 1 {
            (visible_count - 1) as f32 * CARD_GAP
        } else {
            0.0
        };
        let cards_h: f32 = self
            .active
            .iter()
            .take(visible_count)
            .map(|entry| entry.full_h)
            .sum::<f32>()
            + gaps;
        let total_h = cards_h + if has_queue { PILL_H + CARD_GAP } else { 0.0 };
        let leading = if has_queue { PILL_H + CARD_GAP } else { 0.0 };
        let mut cursor = if self.anchor.is_top() {
            STACK_PAD + leading
        } else {
            self.canvas_h - STACK_PAD - total_h + leading
        };

        for index in 0..visible_count {
            let target_y = cursor;
            let entry = &mut self.active[index];
            cursor += entry.full_h + CARD_GAP;

            if entry.needs_y_init {
                entry.y.snap(target_y);
                entry.needs_y_init = false;
            } else {
                entry.y.target = target_y;
            }
            entry.enter.target = 1.0;
            active |= entry.enter.step(dt, 430.0, 24.0);
            active |= entry.y.step(dt, 430.0, 27.0);

            let card_hovered = matches!(
                &hover,
                Some(ToastHit::Card(id) | ToastHit::Action(id) | ToastHit::Close(id))
                    if id == &entry.item.id
            );
            let action_hovered =
                matches!(&hover, Some(ToastHit::Action(id)) if id == &entry.item.id);
            let close_hovered = matches!(&hover, Some(ToastHit::Close(id)) if id == &entry.item.id);
            active |=
                entry
                    .hover
                    .step_toward(if card_hovered { 1.0 } else { 0.0 }, dt, 420.0, 34.0);
            active |= entry.action_hover.step_toward(
                if action_hovered { 1.0 } else { 0.0 },
                dt,
                460.0,
                36.0,
            );
            active |= entry.close_hover.step_toward(
                if close_hovered { 1.0 } else { 0.0 },
                dt,
                460.0,
                36.0,
            );
            if let Some(target) = entry.item.progress {
                let target = target.clamp(0.0, 1.0);
                let diff = target - entry.progress_shown;
                if diff.abs() > PROGRESS_EPSILON {
                    let blend = 1.0 - (-dt * PROGRESS_SMOOTH_RATE).exp();
                    entry.progress_shown += diff * blend;
                    if (target - entry.progress_shown).abs() <= PROGRESS_EPSILON {
                        entry.progress_shown = target;
                    } else {
                        active = true;
                    }
                } else if entry.progress_shown != target {
                    entry.progress_shown = target;
                }
            }
        }

        let queue_hovered = hover == Some(ToastHit::Queue);
        active |=
            self.queue_hover
                .step_toward(if queue_hovered { 1.0 } else { 0.0 }, dt, 420.0, 34.0);

        let mut retain_index = 0;
        let leaving_len = self.leaving.len();
        while retain_index < self.leaving.len() {
            let entry = &mut self.leaving[retain_index];
            entry.leave.target = 1.0;
            active |= entry.leave.step(dt, 520.0, 38.0);
            let done = entry
                .leave_started
                .map(|started| started.elapsed() >= Duration::from_millis(LEAVE_MS))
                .unwrap_or(true);
            if done {
                self.leaving.remove(retain_index);
            } else {
                retain_index += 1;
            }
        }
        if leaving_len > 0 || !self.leaving.is_empty() {
            active = true;
        }
        active
    }

    pub fn tick(&mut self, dt_ms: f64, now_ms: u64) -> (bool, Vec<WinxToastEvent>) {
        let mut events = Vec::new();
        let mut redraw = false;
        let visible_count = self.active.len().min(MAX_VISIBLE);
        let has_loading = self.active.iter().take(visible_count).any(|entry| {
            entry.item.kind == WinxToastKind::Loading && entry.item.progress.is_none()
        });
        if has_loading && !self.paused {
            self.loading_phase = (self.loading_phase + (dt_ms as f32 / 1000.0) * 2.6) % 1.0;
            redraw = true;
        }

        if self.active.len() > MAX_VISIBLE {
            let mut kept = Vec::with_capacity(self.active.len());
            let mut removed = false;
            for (index, entry) in self.active.drain(..).enumerate() {
                if index >= MAX_VISIBLE
                    && now_ms.saturating_sub(entry.item.updated_at_ms) > QUEUE_TIMEOUT_MS
                {
                    events.push(WinxToastEvent::Dismiss { id: entry.item.id });
                    removed = true;
                } else {
                    kept.push(entry);
                }
            }
            self.active = kept;
            if removed {
                redraw = true;
                self.refresh_queue_label();
            }
        }

        if !self.paused {
            let visible_count = self.active.len().min(MAX_VISIBLE);
            let mut expired = Vec::new();
            let mut countdown_active = false;
            for index in 0..visible_count {
                let entry = &mut self.active[index];
                if !entry.visible || !entry.timer_active {
                    continue;
                }
                if let Some(remaining) = entry.remaining_ms.as_mut() {
                    if dt_ms > 0.0 {
                        countdown_active = true;
                    }
                    *remaining -= dt_ms;
                    if *remaining <= 0.0 {
                        expired.push(index);
                    }
                }
            }
            if countdown_active {
                redraw = true;
            }
            if !expired.is_empty() {
                for index in expired.into_iter().rev() {
                    let entry = self.active.remove(index);
                    events.push(WinxToastEvent::Dismiss {
                        id: entry.item.id.clone(),
                    });
                    self.push_leaving(entry);
                }
                redraw = true;
                self.update_visibility();
            }
        }
        (redraw, events)
    }

    pub fn set_hover(&mut self, hit: Option<ToastHit>) -> bool {
        if self.hover == hit {
            return false;
        }
        self.paused = hit.is_some();
        self.hover = hit;
        true
    }

    /// 立即清空全部条目（用于需要瞬时收起通知层的场景）。
    pub fn clear_immediately(&mut self) {
        self.active.clear();
        self.leaving.clear();
        self.hover = None;
        self.pressed = None;
        self.paused = false;
        self.queue_label.clear();
    }

    fn boxes(&self) -> Vec<ToastBox> {
        let visible_count = self.active.len().min(MAX_VISIBLE);
        let mut boxes = Vec::with_capacity(visible_count);
        for entry in self.active.iter().take(visible_count) {
            if !entry.visible {
                continue;
            }
            let x = CARD_X;
            let y = entry.y.value;
            let rect = Rect::new(x, y, CARD_W, entry.full_h);
            let close = entry.close_rect_local().map(|local| local.offset(x, y));
            let action = entry.action_rect_local().map(|local| local.offset(x, y));
            boxes.push(ToastBox {
                id: entry.item.id.clone(),
                rect,
                action,
                close,
            });
        }
        boxes
    }

    fn queue_pill_rect(&self) -> Option<Rect> {
        if self.active.len() <= MAX_VISIBLE {
            return None;
        }
        let first = self.active.first()?;
        let y = first.y.value - CARD_GAP - PILL_H;
        Some(Rect::new(CARD_X, y, PILL_W, PILL_H))
    }

    pub fn hit_test(&self, x: f32, y: f32) -> Option<ToastHit> {
        for card in self.boxes() {
            if !card.rect.contains(x, y) {
                continue;
            }
            if let Some(close) = card.close {
                if close.contains(x, y) {
                    return Some(ToastHit::Close(card.id));
                }
            }
            if let Some(action) = card.action {
                if action.contains(x, y) {
                    return Some(ToastHit::Action(card.id));
                }
            }
            return Some(ToastHit::Card(card.id));
        }
        if let Some(pill) = self.queue_pill_rect() {
            if pill.contains(x, y) {
                return Some(ToastHit::Queue);
            }
        }
        None
    }

    /// 通知可见区域（用于 WM_NCHITTEST：只在这些区域接收鼠标，其余穿透给桌面）。
    pub fn hit_test_visible_shape(&self, x: f32, y: f32) -> bool {
        self.hit_test(x, y).is_some()
    }

    fn dismiss_local(&mut self, id: &str) -> bool {
        let Some(position) = self.active.iter().position(|entry| entry.item.id == id) else {
            return false;
        };
        let entry = self.active.remove(position);
        if entry.visible {
            self.push_leaving(entry);
        }
        self.update_visibility();
        true
    }

    fn clear_queue(&mut self) -> Vec<WinxToastEvent> {
        if self.active.len() <= MAX_VISIBLE {
            return Vec::new();
        }
        let ids: Vec<String> = self
            .active
            .drain(MAX_VISIBLE..)
            .map(|entry| entry.item.id)
            .collect();
        self.update_visibility();
        if ids.is_empty() {
            Vec::new()
        } else {
            vec![WinxToastEvent::ClearQueue { ids }]
        }
    }

    pub fn on_click(&mut self, hit: &ToastHit) -> Vec<WinxToastEvent> {
        match hit {
            ToastHit::Close(id) => {
                if self.dismiss_local(id) {
                    vec![WinxToastEvent::Dismiss { id: id.clone() }]
                } else {
                    Vec::new()
                }
            }
            ToastHit::Action(id) => {
                let Some(entry) = self
                    .active
                    .iter()
                    .find(|entry| &entry.item.id == id && entry.visible)
                else {
                    return Vec::new();
                };
                let Some(action) = entry.item.action.as_ref() else {
                    return Vec::new();
                };
                let action_id = action.action_id.clone();
                let key = entry.item.key.clone();
                self.dismiss_local(id);
                vec![WinxToastEvent::Action {
                    id: id.clone(),
                    action_id,
                    key,
                }]
            }
            ToastHit::Card(id) => {
                let Some(entry) = self
                    .active
                    .iter()
                    .find(|entry| &entry.item.id == id && entry.visible)
                else {
                    return Vec::new();
                };
                let Some(action_id) = entry.item.click_action_id.clone() else {
                    return Vec::new();
                };
                let key = entry.item.key.clone();
                self.dismiss_local(id);
                vec![WinxToastEvent::Action {
                    id: id.clone(),
                    action_id,
                    key,
                }]
            }
            ToastHit::Queue => self.clear_queue(),
        }
    }

    pub fn draw(&self, g: &Gfx) {
        if self.active.is_empty() && self.leaving.is_empty() {
            return;
        }
        for entry in &self.leaving {
            self.draw_card(g, entry, true);
        }
        let visible_count = self.active.len().min(MAX_VISIBLE);
        for entry in self.active.iter().take(visible_count) {
            if entry.visible {
                self.draw_card(g, entry, false);
            }
        }
        self.draw_queue_pill(g);
    }

    fn draw_card(&self, g: &Gfx, entry: &ToastEntry, leaving: bool) {
        let width = CARD_W;
        let height = entry.full_h;
        let enter = entry.enter.value;
        let leave = if leaving {
            entry.leave.value.clamp(0.0, 1.2)
        } else {
            0.0
        };
        let enter_alpha = smoothstep(0.0, 0.45, enter.min(1.0));
        let alpha = enter_alpha * (1.0 - smoothstep(0.0, 1.0, leave.clamp(0.0, 1.0)));
        if alpha <= 0.002 {
            return;
        }
        let scale = if leaving {
            1.0 - 0.08 * leave.clamp(0.0, 1.0)
        } else {
            0.90 + 0.10 * enter
        };
        let dir_y = if self.anchor.is_top() { -1.0 } else { 1.0 };
        let dir_x = if self.anchor.is_left() { -1.0 } else { 1.0 };
        let (slide_x, slide_y) = if leaving {
            (
                leave.clamp(0.0, 1.0) * 10.0 * dir_x,
                leave.clamp(0.0, 1.0) * 10.0 * dir_y,
            )
        } else {
            ((1.0 - enter) * 10.0 * dir_x, (1.0 - enter) * 14.0 * dir_y)
        };
        let x = CARD_X;
        let y = if leaving {
            entry.leave_y
        } else {
            entry.y.value
        };
        let p = self.palette();
        let center_x = x + width * 0.5 + slide_x;
        let center_y = y + height * 0.5 + slide_y;
        let tx = center_x - width * 0.5 * scale;
        let ty = center_y - height * 0.5 * scale;
        g.set_transform(scale, scale, tx, ty);

        g.draw_soft_shadow(
            Rect::new(0.0, 0.0, width, height),
            CARD_RADIUS,
            18.0,
            2.0,
            0.34 * p.shadow_scale * alpha,
        );

        let card = Rect::new(0.0, 0.0, width, height);
        g.fill_surface_round_rect_tone(card, CARD_RADIUS, alpha, p.surface());
        let hover = entry.hover.value.clamp(0.0, 1.0);
        g.stroke_round_rect(
            card.inset(0.5, 0.5),
            CARD_RADIUS - 0.5,
            p.overlay(0.10 + 0.14 * hover).with_alpha(alpha),
            1.0,
        );
        g.stroke_round_rect(
            card.inset(1.3, 1.3),
            CARD_RADIUS - 1.3,
            p.overlay(0.035).with_alpha(alpha),
            1.0,
        );

        let kind_color = p.kind_color(entry.item.kind);
        let tile = Rect::new(CARD_PAD_X, CARD_PAD_TOP, ICON_TILE, ICON_TILE);
        let custom_icon = entry
            .item
            .icon
            .as_deref()
            .map(str::trim)
            .filter(|source| !source.is_empty())
            .and_then(|source| self.icon_images.get(source));
        if let Some(image) = custom_icon {
            // 自定义图标：中性底 + 圆角位图（像素已预裁圆角）覆盖整块磁贴，最后画细描边。
            g.fill_round_rect(tile, 7.0, p.overlay(0.06).with_alpha(alpha));
            g.draw_image(image, tile, alpha);
            g.stroke_round_rect(
                tile.inset(0.5, 0.5),
                6.5,
                p.overlay(0.14).with_alpha(alpha),
                1.0,
            );
        } else {
            g.fill_round_rect(tile, 7.0, kind_color.with_alpha(0.17 * alpha));
            g.stroke_round_rect(tile, 7.0, kind_color.with_alpha(0.24 * alpha), 1.0);
            draw_kind_icon(
                g,
                entry.item.kind,
                Rect::new(tile.x + 4.0, tile.y + 4.0, 14.0, 14.0),
                kind_color.with_alpha(alpha),
                self.loading_phase,
            );
        }

        let text_x = CARD_TEXT_X;
        let text_w = entry.text_width();
        g.text(
            &entry.item.title,
            Font::Title,
            Rect::new(text_x, CARD_PAD_TOP - 1.0, text_w, entry.title_h + 2.0),
            p.text_primary.with_alpha(alpha),
            TextAlign::Left,
            VAlign::Top,
        );
        if let Some(description) = entry.item.description.as_deref() {
            if entry.desc_h > 0.0 && !description.trim().is_empty() {
                let desc_y = CARD_PAD_TOP + entry.title_h + 3.0;
                g.text(
                    description,
                    Font::Body,
                    Rect::new(text_x, desc_y - 1.0, text_w, entry.desc_h + 2.0),
                    p.text_secondary.with_alpha(alpha),
                    TextAlign::Left,
                    VAlign::Top,
                );
            }
        }
        if let (Some(action), Some(rect)) = (entry.item.action.as_ref(), entry.action_rect_local())
        {
            let action_hover = entry.action_hover.value.clamp(0.0, 1.0);
            g.fill_round_rect(
                rect,
                8.0,
                p.overlay(0.055 + 0.09 * action_hover).with_alpha(alpha),
            );
            g.stroke_round_rect(
                rect,
                8.0,
                p.overlay(0.12 + 0.16 * action_hover).with_alpha(alpha),
                1.0,
            );
            g.text(
                &action.label,
                Font::Label,
                rect,
                p.text_primary.with_alpha(alpha),
                TextAlign::Center,
                VAlign::Center,
            );
        }

        if let Some(close) = entry.close_rect_local() {
            let close_hover = entry.close_hover.value.clamp(0.0, 1.0);
            if close_hover > 0.01 {
                g.fill_round_rect(close, 8.0, p.overlay(0.09 * close_hover * alpha));
            }
            let color = p
                .text_secondary
                .mix(p.text_primary, 0.55 * close_hover)
                .with_alpha(0.75 * alpha);
            let inset = 4.2;
            g.line(
                close.x + inset,
                close.y + inset,
                close.right() - inset,
                close.bottom() - inset,
                color,
                1.5,
            );
            g.line(
                close.right() - inset,
                close.y + inset,
                close.x + inset,
                close.bottom() - inset,
                color,
                1.5,
            );
        }

        let track = Rect::new(
            PROGRESS_INSET,
            height - 6.2,
            width - PROGRESS_INSET * 2.0,
            2.4,
        );
        match entry.item.progress {
            Some(_) => {
                g.fill_round_rect(track, 1.2, p.overlay(0.08).with_alpha(alpha));
                let ratio = entry.progress_shown.clamp(0.0, 1.0);
                if ratio > 0.002 {
                    let fill = Rect::new(track.x, track.y, (track.w * ratio).max(2.0), track.h);
                    g.fill_round_rect(fill, 1.2, kind_color.with_alpha(0.95 * alpha));
                }
            }
            None if entry.item.kind == WinxToastKind::Loading => {
                g.fill_round_rect(track, 1.2, p.overlay(0.06).with_alpha(alpha));
                let segment_w = track.w * 0.34;
                let travel = track.w + segment_w;
                let pos = (self.loading_phase * 1.2 * travel) % travel - segment_w;
                let segment = Rect::new(track.x + pos, track.y, segment_w, track.h);
                g.push_clip(track);
                g.fill_round_rect(segment, 1.2, kind_color.with_alpha(0.95 * alpha));
                g.pop_clip();
            }
            _ => {
                // 普通 notify：底部倒计时进度条随 remaining_ms 缩短。
                if let (Some(duration), Some(remaining)) =
                    (entry.item.duration_ms, entry.remaining_ms)
                {
                    if duration > 0 && (entry.timer_active || leaving) {
                        g.fill_round_rect(track, 1.2, p.overlay(0.08).with_alpha(alpha));
                        let ratio = (remaining.max(0.0) as f32 / duration as f32).clamp(0.0, 1.0);
                        if ratio > 0.002 {
                            let fill =
                                Rect::new(track.x, track.y, (track.w * ratio).max(2.0), track.h);
                            g.fill_round_rect(fill, 1.2, kind_color.with_alpha(0.92 * alpha));
                        }
                    }
                }
            }
        }

        g.reset_transform();
    }

    fn draw_queue_pill(&self, g: &Gfx) {
        let Some(pill) = self.queue_pill_rect() else {
            return;
        };
        let p = self.palette();
        let hover = self.queue_hover.value.clamp(0.0, 1.0);
        g.draw_soft_shadow(pill, 14.0, 10.0, 1.5, 0.30 * p.shadow_scale);
        g.fill_surface_round_rect_tone(pill, 14.0, 1.0, p.surface());
        g.stroke_round_rect(
            pill.inset(0.5, 0.5),
            13.5,
            p.overlay(0.11 + 0.16 * hover),
            1.0,
        );
        g.fill_round_rect(
            Rect::new(pill.x + 12.0, pill.y + 10.0, 8.0, 8.0),
            4.0,
            p.queue_dot,
        );
        g.text(
            &self.queue_label,
            Font::Caption,
            Rect::new(pill.x + 26.0, pill.y, pill.w - 36.0, pill.h),
            p.text_primary.with_alpha(0.92),
            TextAlign::Left,
            VAlign::Center,
        );
    }
}

fn draw_kind_icon(g: &Gfx, kind: WinxToastKind, rect: Rect, color: Color, loading_phase: f32) {
    let cx = rect.x + rect.w * 0.5;
    let cy = rect.y + rect.h * 0.5;
    match kind {
        WinxToastKind::Info => {
            g.fill_round_rect(Rect::new(cx - 1.2, cy - 5.2, 2.4, 2.4), 1.2, color);
            g.fill_round_rect(Rect::new(cx - 1.1, cy - 1.4, 2.2, 6.0), 1.1, color);
        }
        WinxToastKind::Success => {
            g.line(cx - 4.6, cy + 0.2, cx - 1.2, cy + 3.6, color, 1.9);
            g.line(cx - 1.2, cy + 3.6, cx + 4.8, cy - 3.6, color, 1.9);
        }
        WinxToastKind::Warning => {
            let triangle = [(cx, cy - 5.4), (cx + 5.4, cy + 4.4), (cx - 5.4, cy + 4.4)];
            g.fill_polygon(&triangle, color.with_alpha(0.22));
            g.line(
                triangle[0].0,
                triangle[0].1,
                triangle[1].0,
                triangle[1].1,
                color,
                1.4,
            );
            g.line(
                triangle[1].0,
                triangle[1].1,
                triangle[2].0,
                triangle[2].1,
                color,
                1.4,
            );
            g.line(
                triangle[2].0,
                triangle[2].1,
                triangle[0].0,
                triangle[0].1,
                color,
                1.4,
            );
            g.line(cx, cy - 1.8, cx, cy + 1.4, color, 1.7);
            g.fill_round_rect(Rect::new(cx - 0.9, cy + 2.4, 1.8, 1.8), 0.9, color);
        }
        WinxToastKind::Error => {
            g.line(cx - 4.2, cy - 4.2, cx + 4.2, cy + 4.2, color, 1.9);
            g.line(cx + 4.2, cy - 4.2, cx - 4.2, cy + 4.2, color, 1.9);
        }
        WinxToastKind::Loading => {
            for index in 0..8 {
                let angle = index as f32 * std::f32::consts::TAU / 8.0;
                let t = (index as f32 / 8.0 - loading_phase).rem_euclid(1.0);
                let alpha = 0.2 + 0.8 * (1.0 - t);
                let dot_x = cx + angle.cos() * 4.7 - 1.0;
                let dot_y = cy + angle.sin() * 4.7 - 1.0;
                g.fill_round_rect(
                    Rect::new(dot_x, dot_y, 2.0, 2.0),
                    1.0,
                    color.with_alpha(alpha),
                );
            }
        }
    }
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    if edge1 <= edge0 {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 离屏预览时构造几条示例通知。
pub(crate) fn preview_items() -> (Vec<WinxToastItem>, WinxToastAnchor) {
    let now = 1_700_000_000_000u64;
    let action = WinxToastAction {
        label: "查看详情".to_string(),
        action_id: "preview-detail".to_string(),
    };
    let items = vec![
        WinxToastItem {
            id: "preview-1".to_string(),
            kind: WinxToastKind::Success,
            title: "WinX 通知演示".to_string(),
            description: Some("灵动岛与媒体服务已就绪，点击可回传通知动作事件。".to_string()),
            icon: Some(PREVIEW_ICON_SOURCE.to_string()),
            duration_ms: Some(9000),
            dismissible: true,
            progress: None,
            action: Some(action),
            click_action_id: None,
            key: None,
            version: 1,
            updated_at_ms: now,
        },
        WinxToastItem {
            id: "preview-2".to_string(),
            kind: WinxToastKind::Loading,
            title: "正在刷新媒体信息".to_string(),
            description: Some("正在更新当前曲目与歌词…".to_string()),
            icon: None,
            duration_ms: None,
            dismissible: false,
            progress: Some(0.42),
            action: None,
            click_action_id: None,
            key: None,
            version: 1,
            updated_at_ms: now,
        },
        WinxToastItem {
            id: "preview-3".to_string(),
            kind: WinxToastKind::Error,
            title: "连接失败：请检查网络".to_string(),
            description: Some("请检查网络连接后重试，本地设置不会丢失。".to_string()),
            icon: None,
            duration_ms: None,
            dismissible: true,
            progress: None,
            action: None,
            click_action_id: Some("preview-account".to_string()),
            key: None,
            version: 1,
            updated_at_ms: now,
        },
        WinxToastItem {
            id: "preview-4".to_string(),
            kind: WinxToastKind::Warning,
            title: "系统通知示例".to_string(),
            description: Some("这是一条通知示例，可点击卡片或关闭。".to_string()),
            icon: None,
            duration_ms: Some(7000),
            dismissible: true,
            progress: None,
            action: None,
            click_action_id: None,
            key: None,
            version: 1,
            updated_at_ms: now,
        },
        WinxToastItem {
            id: "preview-5".to_string(),
            kind: WinxToastKind::Info,
            title: "已切换到深色主题".to_string(),
            description: None,
            icon: None,
            duration_ms: Some(4000),
            dismissible: true,
            progress: None,
            action: None,
            click_action_id: None,
            key: None,
            version: 1,
            updated_at_ms: now,
        },
    ];
    (items, WinxToastAnchor::BottomRight)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_gfx() -> Gfx {
        Gfx::new_layered(CANVAS_W as u32, CANVAS_H as u32, 96.0).unwrap()
    }

    fn sample(id: &str, kind: WinxToastKind, duration_ms: Option<u64>) -> WinxToastItem {
        WinxToastItem {
            id: id.to_string(),
            kind,
            title: format!("通知 {id}"),
            description: Some("描述文字".to_string()),
            icon: None,
            duration_ms,
            dismissible: true,
            progress: None,
            action: None,
            click_action_id: None,
            key: None,
            version: 1,
            updated_at_ms: 0,
        }
    }

    #[test]
    fn stores_and_removes_custom_icon_images_by_trimmed_source() {
        let mut ui = ToastUi::new();
        let image = ImageData::new(1, 2, 2, std::sync::Arc::from([0u8, 0, 255, 255].repeat(4)));
        ui.set_icon_image("  data:image/png;base64,AAAA  ", image);
        assert!(ui.icon_images.contains_key("data:image/png;base64,AAAA"));
        ui.remove_icon(" data:image/png;base64,AAAA ");
        assert!(ui.icon_images.is_empty());
    }

    #[test]
    fn queues_after_three_and_clears_queue() {
        let gfx = test_gfx();
        let mut ui = ToastUi::new();
        let items = (0..5)
            .map(|index| sample(&format!("t{index}"), WinxToastKind::Info, Some(4000)))
            .collect();
        ui.sync_items(items, WinxToastAnchor::TopLeft, CANVAS_H, &gfx);
        ui.step(0.016);
        assert_eq!(ui.queued_count(), 2);
        assert_eq!(ui.queue_label, "还有 2 条通知");
        assert_eq!(ui.hit_test(20.0, 20.0), Some(ToastHit::Queue));

        let events = ui.on_click(&ToastHit::Queue);
        assert_eq!(
            events,
            vec![WinxToastEvent::ClearQueue {
                ids: vec!["t3".to_string(), "t4".to_string()],
            }]
        );
        assert_eq!(ui.active.len(), 3);
        assert_eq!(ui.queued_count(), 0);
        assert!(ui.queue_label.is_empty());
    }

    #[test]
    fn visible_timer_pauses_on_hover_and_expires() {
        let gfx = test_gfx();
        let mut ui = ToastUi::new();
        ui.sync_items(
            vec![sample("a", WinxToastKind::Info, Some(1000))],
            WinxToastAnchor::BottomRight,
            CANVAS_H,
            &gfx,
        );
        ui.step(0.016);

        let (redraw, events) = ui.tick(400.0, 1000);
        assert!(redraw, "倒计时进度条需要触发单帧重绘");
        assert!(events.is_empty());
        assert!(
            ui.wants_continuous_frames(),
            "倒计时进度条应保持 vsync 连续帧平滑推进"
        );

        assert!(ui.set_hover(Some(ToastHit::Card("a".to_string()))));
        assert!(ui.pointer_over());
        assert!(
            !ui.wants_continuous_frames(),
            "悬停暂停后停止连续帧，避免静止界面常驻重绘"
        );
        let (_, events) = ui.tick(2000.0, 3000);
        assert!(events.is_empty());

        assert!(ui.set_hover(None));
        assert!(!ui.pointer_over());
        assert!(ui.wants_continuous_frames());
        let (redraw, events) = ui.tick(700.0, 3700);
        assert!(redraw);
        assert_eq!(
            events,
            vec![WinxToastEvent::Dismiss {
                id: "a".to_string(),
            }]
        );
        assert!(ui.active.is_empty());
        assert!(ui.has_entries());
        assert!(ui.wants_continuous_frames(), "退场动画期间保持连续帧");
    }

    #[test]
    fn explicit_progress_glides_between_updates() {
        let gfx = test_gfx();
        let mut ui = ToastUi::new();
        let mut item = sample("load", WinxToastKind::Loading, None);
        item.progress = Some(0.2);
        ui.sync_items(
            vec![item.clone()],
            WinxToastAnchor::BottomRight,
            CANVAS_H,
            &gfx,
        );
        for _ in 0..120 {
            if !ui.step(0.016) {
                break;
            }
        }
        assert!((ui.active[0].progress_shown - 0.2).abs() < 0.0005);
        assert!(!ui.wants_continuous_frames());

        item.progress = Some(0.8);
        ui.sync_items(vec![item], WinxToastAnchor::BottomRight, CANVAS_H, &gfx);
        assert!(
            (ui.active[0].progress_shown - 0.2).abs() < 0.001,
            "进度更新不应在下一帧前直接跳变"
        );
        assert!(ui.wants_continuous_frames());
        let mut frames = 0;
        while ui.active[0].progress_animating() && frames < 240 {
            let previous = ui.active[0].progress_shown;
            ui.step(0.016);
            frames += 1;
            assert!(ui.active[0].progress_shown >= previous);
            assert!(ui.active[0].progress_shown <= 0.8 + 0.0001);
        }
        assert!(frames > 0 && frames < 240, "进度平滑应在有限帧内收敛");
        assert!((ui.active[0].progress_shown - 0.8).abs() < 0.001);
        assert!(!ui.wants_continuous_frames());
    }

    #[test]
    fn action_card_and_close_clicks_emit_expected_events() {
        let gfx = test_gfx();
        let mut ui = ToastUi::new();
        let mut a = sample("a", WinxToastKind::Info, Some(5000));
        a.action = Some(WinxToastAction {
            label: "查看".to_string(),
            action_id: "act-1".to_string(),
        });
        a.key = Some("k1".to_string());
        let mut b = sample("b", WinxToastKind::Success, Some(5000));
        b.click_action_id = Some("card-act".to_string());
        b.key = Some("k2".to_string());
        let c = sample("c", WinxToastKind::Warning, Some(5000));
        ui.sync_items(vec![a, b, c], WinxToastAnchor::BottomRight, CANVAS_H, &gfx);
        ui.step(0.016);

        let events = ui.on_click(&ToastHit::Action("a".to_string()));
        assert_eq!(
            events,
            vec![WinxToastEvent::Action {
                id: "a".to_string(),
                action_id: "act-1".to_string(),
                key: Some("k1".to_string()),
            }]
        );
        let events = ui.on_click(&ToastHit::Card("b".to_string()));
        assert_eq!(
            events,
            vec![WinxToastEvent::Action {
                id: "b".to_string(),
                action_id: "card-act".to_string(),
                key: Some("k2".to_string()),
            }]
        );
        let events = ui.on_click(&ToastHit::Close("c".to_string()));
        assert_eq!(
            events,
            vec![WinxToastEvent::Dismiss {
                id: "c".to_string(),
            }]
        );
        assert!(ui.active.is_empty());
    }

    #[test]
    fn closing_a_visible_card_promotes_the_queue() {
        let gfx = test_gfx();
        let mut ui = ToastUi::new();
        let items = (0..4)
            .map(|index| sample(&format!("t{index}"), WinxToastKind::Info, Some(4000)))
            .collect();
        ui.sync_items(items, WinxToastAnchor::TopLeft, CANVAS_H, &gfx);
        ui.step(0.016);
        assert_eq!(ui.queued_count(), 1);

        let events = ui.on_click(&ToastHit::Close("t0".to_string()));
        assert_eq!(
            events,
            vec![WinxToastEvent::Dismiss {
                id: "t0".to_string(),
            }]
        );
        assert_eq!(ui.queued_count(), 0);
        assert!(ui
            .active
            .iter()
            .take(MAX_VISIBLE)
            .any(|entry| entry.item.id == "t3" && entry.visible));
        assert!(ui.queue_label.is_empty());
    }

    #[test]
    fn anchors_place_the_stack_flush_with_the_canvas_padding() {
        let gfx = test_gfx();
        let mut top = ToastUi::new();
        top.sync_items(
            vec![sample("a", WinxToastKind::Info, None)],
            WinxToastAnchor::TopLeft,
            CANVAS_H,
            &gfx,
        );
        top.step(0.016);
        let boxes = top.boxes();
        assert_eq!(boxes.len(), 1);
        assert!((boxes[0].rect.y - STACK_PAD).abs() < 0.01);
        assert!((boxes[0].rect.x - CARD_X).abs() < 0.01);

        let mut bottom = ToastUi::new();
        bottom.sync_items(
            vec![sample("a", WinxToastKind::Info, None)],
            WinxToastAnchor::BottomRight,
            CANVAS_H,
            &gfx,
        );
        bottom.step(0.016);
        let boxes = bottom.boxes();
        assert_eq!(boxes.len(), 1);
        assert!((boxes[0].rect.bottom() - (CANVAS_H - STACK_PAD)).abs() < 0.01);
    }

    #[test]
    fn queued_entries_time_out_without_touching_visible_timers() {
        let gfx = test_gfx();
        let mut ui = ToastUi::new();
        let items = (0..5)
            .map(|index| sample(&format!("t{index}"), WinxToastKind::Info, Some(5000)))
            .collect();
        ui.sync_items(items, WinxToastAnchor::TopLeft, CANVAS_H, &gfx);
        ui.step(0.016);

        let (redraw, events) = ui.tick(0.0, QUEUE_TIMEOUT_MS + 1);
        assert!(redraw);
        assert_eq!(
            events,
            vec![
                WinxToastEvent::Dismiss {
                    id: "t3".to_string(),
                },
                WinxToastEvent::Dismiss {
                    id: "t4".to_string(),
                },
            ]
        );
        assert_eq!(ui.queued_count(), 0);
        assert_eq!(ui.active.len(), 3);
    }
}
