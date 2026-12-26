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
