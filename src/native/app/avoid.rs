//! 灵动岛鼠标自动避让状态机与触发区几何（纯逻辑，可脱离窗口单测）。

use crate::native::ui::AVOID_SLIVER_H;
use crate::settings::AvoidSensitivity;

/// 鼠标进入极小贴顶边界后，累计向上移动达到该距离（DIP）才向下正常显示。
const AVOID_REVEAL_UP_DIP: f32 = 2.0;

/// 自动避让状态机输出。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AvoidSignal {
    None,
    /// 鼠标初次靠近触发区：向上收缩只保留极小边界。
    Retract,
    /// 鼠标抵达极小边界且仍在向上移动：向下正常显示。
    Reveal,
    /// 鼠标离开触发区：恢复正常显示。
    Restore,
}

/// 自动避让光标状态机（纯逻辑，便于单测）。
#[derive(Default)]
pub(super) struct AvoidTracker {
    last_cursor: Option<(i32, i32)>,
    in_zone: bool,
    /// 极小边界内累计的向上移动距离（物理像素，非向上时衰减）。
    up_travel: f32,
}

impl AvoidTracker {
    /// 重新布防：要求下一次先离开触发区再靠近，避免显示/收起/点击后立即误触发。
    pub(super) fn reset_armed(&mut self) {
        self.last_cursor = None;
        self.in_zone = true;
        self.up_travel = 0.0;
    }

    pub(super) fn step(
        &mut self,
        cursor: (i32, i32),
        in_zone: bool,
        in_sliver: bool,
        scale: f32,
        avoiding: bool,
    ) -> AvoidSignal {
        let dy = self
            .last_cursor
            .map(|(_, previous_y)| previous_y - cursor.1)
            .unwrap_or(0);
        if in_sliver {
            if dy > 0 {
                self.up_travel += dy as f32;
            } else {
                // 静止或下移：衰减之前的累计量，防止抖动误判为持续向上。
                self.up_travel = (self.up_travel - scale.max(0.5)).max(0.0);
            }
        } else {
            self.up_travel = 0.0;
        }

        let threshold = AVOID_REVEAL_UP_DIP * scale.max(0.5);
        let signal = if avoiding {
            if in_sliver && self.up_travel >= threshold {
                self.up_travel = 0.0;
                self.in_zone = in_zone;
                self.last_cursor = Some(cursor);
                return AvoidSignal::Reveal;
            }
            if !in_zone {
                self.up_travel = 0.0;
                self.in_zone = false;
                self.last_cursor = Some(cursor);
                return AvoidSignal::Restore;
            }
            AvoidSignal::None
        } else if in_zone && !self.in_zone {
            self.up_travel = 0.0;
            self.in_zone = true;
            self.last_cursor = Some(cursor);
            return AvoidSignal::Retract;
        } else {
            AvoidSignal::None
        };
        self.in_zone = in_zone;
        self.last_cursor = Some(cursor);
        signal
    }
}

pub(super) fn cursor_in_avoid_zone(
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    cursor: (i32, i32),
    scale: f32,
    sensitivity: AvoidSensitivity,
) -> bool {
    let x = cursor.0 as f32;
    let y = cursor.1 as f32;
    let margin_x = sensitivity.horizontal_margin_dip() * scale;
    let margin_bottom = sensitivity.bottom_margin_dip() * scale;
    x >= left - margin_x
        && x < left + width + margin_x
        && y >= top
        && y < top + height + margin_bottom
}

pub(super) fn cursor_in_avoid_sliver(
    left: f32,
    top: f32,
    width: f32,
    cursor: (i32, i32),
    scale: f32,
) -> bool {
    let x = cursor.0 as f32;
    let y = cursor.1 as f32;
    x >= left && x < left + width && y >= top && y < top + AVOID_SLIVER_H * scale
}
