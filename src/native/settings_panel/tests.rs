use super::draw::draw_panel;
use super::*;

#[test]
fn hit_test_covers_panel_controls_and_rejects_outside() {
    assert_eq!(
        hit_at(CLOSE_RECT.x + 4.0, CLOSE_RECT.y + 4.0, true, true),
        Some(PanelHit::Close)
    );
    assert_eq!(
        hit_at(
            LYRICS_ISLAND_RECT.x + 4.0,
            LYRICS_ISLAND_RECT.y + 4.0,
            true,
            true
        ),
        Some(PanelHit::LyricsIsland)
    );
    assert_eq!(
        hit_at(
            LYRICS_OVERLAY_RECT.x + 4.0,
            LYRICS_OVERLAY_RECT.y + 4.0,
            true,
            true
        ),
        Some(PanelHit::LyricsOverlay)
    );
    assert_eq!(
        hit_at(
            FULLSCREEN_SWITCH_RECT.x + 4.0,
            FULLSCREEN_SWITCH_RECT.y + 4.0,
            true,
            true
        ),
        Some(PanelHit::Fullscreen)
    );
    assert_eq!(
        hit_at(
            AUDIO_SPECTRUM_SWITCH_RECT.x + 4.0,
            AUDIO_SPECTRUM_SWITCH_RECT.y + 4.0,
            true,
            true
        ),
        Some(PanelHit::AudioSpectrum)
    );
    assert_eq!(
        hit_at(
            THEME_SYSTEM_RECT.x + 4.0,
            THEME_SYSTEM_RECT.y + 4.0,
            true,
            true
        ),
        Some(PanelHit::Theme(ThemeChoice::System))
    );
    assert_eq!(
        hit_at(
            THEME_LIGHT_RECT.x + 4.0,
            THEME_LIGHT_RECT.y + 4.0,
            true,
            true
        ),
        Some(PanelHit::Theme(ThemeChoice::Light))
    );
    assert_eq!(
        hit_at(
            AUTO_START_SWITCH_RECT.x + 4.0,
            AUTO_START_SWITCH_RECT.y + 4.0,
            true,
            true
        ),
        Some(PanelHit::AutoStart)
    );
    assert_eq!(
        hit_at(
            AUTO_AVOID_SWITCH_RECT.x + 4.0,
            AUTO_AVOID_SWITCH_RECT.y + 4.0,
            true,
            true
        ),
        Some(PanelHit::AutoAvoid)
    );
    assert_eq!(
        hit_at(AVOID_NEAR_RECT.x + 4.0, AVOID_NEAR_RECT.y + 4.0, true, true),
        Some(PanelHit::AvoidSensitivity(AvoidSensitivity::Near))
    );
    assert_eq!(
        hit_at(
            AVOID_STANDARD_RECT.x + 4.0,
            AVOID_STANDARD_RECT.y + 4.0,
            true,
            true
        ),
        Some(PanelHit::AvoidSensitivity(AvoidSensitivity::Standard))
    );
    assert_eq!(
        hit_at(AVOID_FAR_RECT.x + 4.0, AVOID_FAR_RECT.y + 4.0, true, true),
        Some(PanelHit::AvoidSensitivity(AvoidSensitivity::Far))
    );
    assert_eq!(
        hit_at(
            QUICK_DOUYIN_SWITCH_RECT.x + 4.0,
            QUICK_DOUYIN_SWITCH_RECT.y + 4.0,
            true,
            true
        ),
        Some(PanelHit::QuickDouyin)
    );
    let primary = monitor_rect(MonitorChoice::Primary);
    assert_eq!(
        hit_at(primary.x + 4.0, primary.y + 4.0, true, true),
        Some(PanelHit::Monitor(MonitorChoice::Primary))
    );
    assert_eq!(
        hit_at(
            OFFSET_MINUS_RECT.x + 4.0,
            OFFSET_MINUS_RECT.y + 4.0,
            true,
            true
        ),
        Some(PanelHit::OffsetMinus)
    );
    assert_eq!(
        hit_at(OFFSET_TRACK_X + 10.0, OFFSET_TRACK_Y, true, true),
        Some(PanelHit::OffsetSlider)
    );
    assert_eq!(
        hit_at(
            OFFSET_PLUS_RECT.x + 4.0,
            OFFSET_PLUS_RECT.y + 4.0,
            true,
            true
        ),
        Some(PanelHit::OffsetPlus)
    );
    assert_eq!(
        hit_at(
            OFFSET_RESET_RECT.x + 4.0,
            OFFSET_RESET_RECT.y + 4.0,
            true,
            true
        ),
        Some(PanelHit::OffsetReset)
    );
    assert_eq!(
        hit_at(
            TOGGLE_ISLAND_RECT.x + 4.0,
            TOGGLE_ISLAND_RECT.y + 4.0,
            true,
            true
        ),
        Some(PanelHit::ToggleIsland)
    );
    assert_eq!(
        hit_at(
            OPEN_DOUYIN_RECT.x + 4.0,
            OPEN_DOUYIN_RECT.y + 4.0,
            true,
            true
        ),
        Some(PanelHit::OpenDouyin)
    );
    // 快捷刷抖音关闭时不显示按钮，命中测试也不应响应。
    assert_eq!(
        hit_at(
            OPEN_DOUYIN_RECT.x + 4.0,
            OPEN_DOUYIN_RECT.y + 4.0,
            true,
            false
        ),
        None
    );
    assert_eq!(
        hit_at(
            CLOSE_PANEL_RECT.x + 4.0,
            CLOSE_PANEL_RECT.y + 4.0,
            true,
            true
        ),
        Some(PanelHit::ClosePanel)
    );
    assert_eq!(
        hit_at(EXIT_RECT.x + 4.0, EXIT_RECT.y + 4.0, true, true),
        Some(PanelHit::Exit)
    );
    // 隐藏退出按钮时命中测试也不应响应。
    assert_eq!(
        hit_at(EXIT_RECT.x + 4.0, EXIT_RECT.y + 4.0, false, true),
        None
    );
    assert_eq!(hit_at(1.0, 1.0, true, true), None);
    assert_eq!(hit_at(CARD.right() + 4.0, 200.0, true, true), None);
}

#[test]
fn slider_maps_between_offset_bounds_and_snaps_to_50ms() {
    assert_eq!(offset_from_x(OFFSET_TRACK_X), LYRIC_OFFSET_MIN_MS);
    assert_eq!(
        offset_from_x(OFFSET_TRACK_X + OFFSET_TRACK_W),
        LYRIC_OFFSET_MAX_MS
    );
    assert_eq!(offset_from_x(OFFSET_TRACK_X + OFFSET_TRACK_W * 0.5), 0);
    assert_eq!(offset_from_x(OFFSET_TRACK_X - 40.0), LYRIC_OFFSET_MIN_MS);
    assert_eq!(
        offset_from_x(OFFSET_TRACK_X + OFFSET_TRACK_W + 40.0),
        LYRIC_OFFSET_MAX_MS
    );
    let sampled = offset_from_x(OFFSET_TRACK_X + OFFSET_TRACK_W * 0.625);
    assert_eq!(sampled % 50, 0);
    assert_eq!(format_offset(150), "+150 ms");
    assert_eq!(format_offset(-150), "-150 ms");
    assert_eq!(format_offset(0), "0 ms");
}

#[test]
fn preview_renders_opaque_panel_and_controls() {
    let path = std::env::temp_dir().join(format!(
        "winx-settings-panel-preview-{}.png",
        std::process::id()
    ));
    render_preview_png(&path, 1.5, false).expect("应能渲染设置面板预览");
    assert!(std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) > 8_000);
    let _ = std::fs::remove_file(&path);

    let gfx = Gfx::new_layered(CANVAS_W as u32, CANVAS_H as u32, 96.0).unwrap();
    gfx.begin_draw();
    gfx.clear(Color::new(0.0, 0.0, 0.0, 0.0));
    let view = PanelView {
        light: false,
        lyrics: LyricsDisplayMode::Island,
        hide_on_fullscreen: true,
        monitor: MonitorChoice::Cursor,
        lyric_offset_ms: 0,
        quick_douyin: false,
        show_audio_spectrum: true,
        theme_mode: ThemeChoice::System,
        auto_start: false,
        auto_avoid: true,
        avoid_sensitivity: AvoidSensitivity::Standard,
        island_visible: false,
        hover: None,
        pressed: None,
        show_exit: true,
        save_error: None,
        preview_mode: false,
    };
    draw_panel(&gfx, &view);
    gfx.end_draw().unwrap();
    // 画布角落透明，卡片内部不透明。
    assert!(gfx.sample_alpha(0, 0).unwrap() < 4);
    assert!(
        gfx.sample_alpha(CANVAS_W as u32 / 2, CANVAS_H as u32 / 2)
            .unwrap()
            > 200
    );
    assert!(gfx.sample_alpha(30, 30).unwrap() > 200);
}

#[test]
fn shared_offset_clamps_and_saves_settings() {
    let dir = std::env::temp_dir().join(format!(
        "winx-settings-panel-shared-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let shared = PanelShared {
        lyrics_display: Arc::new(AtomicU8::new(LyricsDisplayMode::Island.to_u8())),
        hide_on_fullscreen: Arc::new(AtomicBool::new(true)),
        monitor: Arc::new(AtomicU8::new(MonitorChoice::Cursor.to_u8())),
        lyric_offset_ms: Arc::new(AtomicI32::new(0)),
        quick_douyin: Arc::new(AtomicBool::new(false)),
        show_audio_spectrum: Arc::new(AtomicBool::new(true)),
        theme_mode: Arc::new(AtomicU8::new(ThemeChoice::System.to_u8())),
        auto_start: Arc::new(AtomicBool::new(false)),
        auto_avoid: Arc::new(AtomicBool::new(true)),
        avoid_sensitivity: Arc::new(AtomicU8::new(AvoidSensitivity::Standard.to_u8())),
        island_hwnd: Arc::new(AtomicIsize::new(0)),
        island_visible: Arc::new(AtomicBool::new(true)),
        data_dir: Mutex::new(dir.clone()),
        show_exit: AtomicBool::new(false),
        exit_requested: Arc::new(AtomicBool::new(false)),
    };
    assert!(shared.set_offset(99_999));
    assert_eq!(shared.settings().lyric_offset_ms, LYRIC_OFFSET_MAX_MS);
    shared
        .lyrics_display
        .store(LyricsDisplayMode::Overlay.to_u8(), Ordering::SeqCst);
    shared
        .monitor
        .store(MonitorChoice::Display3.to_u8(), Ordering::SeqCst);
    shared
        .theme_mode
        .store(ThemeChoice::Dark.to_u8(), Ordering::SeqCst);
    shared.auto_start.store(true, Ordering::SeqCst);
    shared.auto_avoid.store(false, Ordering::SeqCst);
    shared
        .avoid_sensitivity
        .store(AvoidSensitivity::Far.to_u8(), Ordering::SeqCst);
    shared.save().expect("应保存设置");
    assert_eq!(
        settings::load(&dir),
        WinxSettings {
            lyrics_display: LyricsDisplayMode::Overlay,
            hide_on_fullscreen: true,
            monitor: MonitorChoice::Display3,
            lyric_offset_ms: LYRIC_OFFSET_MAX_MS,
            quick_douyin: false,
            show_audio_spectrum: true,
            theme_mode: ThemeChoice::Dark,
            auto_start: true,
            auto_avoid: false,
            avoid_sensitivity: AvoidSensitivity::Far,
        }
    );
    assert!(shared.island_visible.load(Ordering::SeqCst));
    shared.toggle_island();
    assert!(!shared.island_visible.load(Ordering::SeqCst));
    shared.toggle_island();
    assert!(shared.island_visible.load(Ordering::SeqCst));
    let _ = std::fs::remove_dir_all(&dir);
}
