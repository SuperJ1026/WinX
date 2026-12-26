use super::*;

#[test]
fn avoid_zone_and_tiny_sliver_geometry() {
    let (left, top, width, height) = (900.0, 0.0, 144.0, 34.0);
    // 靠近（标准：左右 24、下方 22 的外扩区域）命中触发区。
    assert!(cursor_in_avoid_zone(
        left,
        top,
        width,
        height,
        (888, 40),
        1.0,
        AvoidSensitivity::Standard
    ));
    assert!(cursor_in_avoid_zone(
        left,
        top,
        width,
        height,
        (960, 55),
        1.0,
        AvoidSensitivity::Standard
    ));
    assert!(!cursor_in_avoid_zone(
        left,
        top,
        width,
        height,
        (960, 57),
        1.0,
        AvoidSensitivity::Standard
    ));
    assert!(!cursor_in_avoid_zone(
        left,
        top,
        width,
        height,
        (875, 20),
        1.0,
        AvoidSensitivity::Standard
    ));
    // 近 / 远灵敏度扩展或收紧触发区。
    assert!(!cursor_in_avoid_zone(
        left,
        top,
        width,
        height,
        (960, 50),
        1.0,
        AvoidSensitivity::Near
    ));
    assert!(cursor_in_avoid_zone(
        left,
        top,
        width,
        height,
        (960, 65),
        1.0,
        AvoidSensitivity::Far
    ));
    // 极小边界仅覆盖顶部 AVOID_SLIVER_H 高度。
    assert!(cursor_in_avoid_sliver(left, top, width, (960, 5), 1.0));
    assert!(!cursor_in_avoid_sliver(left, top, width, (960, 7), 1.0));
    assert!(!cursor_in_avoid_sliver(left, top, width, (890, 3), 1.0));
}

#[test]
fn avoid_tracker_retracts_on_approach_and_only_reveals_on_upward_sliver_push() {
    let mut tracker = AvoidTracker::default();
    tracker.reset_armed();
    // 首次在远处：解除初始布防（避免启动/显示时恰好停在区域内被立刻收起）。
    assert_eq!(
        tracker.step((960, 120), false, false, 1.0, false),
        AvoidSignal::None
    );
    // 初次靠近触发区：向上收缩。
    assert_eq!(
        tracker.step((960, 50), true, false, 1.0, false),
        AvoidSignal::Retract
    );
    // 到达极小边界且继续向上移动：触发正常显示。
    assert_eq!(
        tracker.step((960, 4), true, true, 1.0, true),
        AvoidSignal::Reveal
    );

    // 另一种情形：从侧面进入边界后必须继续向上移动才唤出。
    let mut tracker = AvoidTracker::default();
    tracker.reset_armed();
    assert_eq!(
        tracker.step((800, 5), false, false, 1.0, false),
        AvoidSignal::None
    );
    // 从侧面水平进入极小边界（同 y，无向上位移）：先收缩，不直接唤出。
    assert_eq!(
        tracker.step((960, 5), true, true, 1.0, false),
        AvoidSignal::Retract
    );
    // 停在边界：无向上移动，不唤出。
    assert_eq!(
        tracker.step((960, 5), true, true, 1.0, true),
        AvoidSignal::None
    );
    // 缓慢上移 1px（未达阈值 2px）：仍不唤出。
    assert_eq!(
        tracker.step((960, 4), true, true, 1.0, true),
        AvoidSignal::None
    );
    // 继续上移累计达到阈值：正常向下显示。
    assert_eq!(
        tracker.step((960, 3), true, true, 1.0, true),
        AvoidSignal::Reveal
    );
    // 已恢复显示且仍在区域内：不会再次立即收缩。
    assert_eq!(
        tracker.step((960, 2), true, true, 1.0, false),
        AvoidSignal::None
    );
    // 离开触发区后再靠近：重新收缩。
    assert_eq!(
        tracker.step((960, 100), false, false, 1.0, false),
        AvoidSignal::None
    );
    assert_eq!(
        tracker.step((960, 50), true, false, 1.0, false),
        AvoidSignal::Retract
    );
    // 收缩状态下离开触发区：恢复正常显示。
    assert_eq!(
        tracker.step((960, 100), false, false, 1.0, true),
        AvoidSignal::Restore
    );
}
