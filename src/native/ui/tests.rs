use super::*;

fn sample_media() -> MediaSnapshot {
    MediaSnapshot {
        active: true,
        title: "夜曲".to_string(),
        artist: "周杰伦".to_string(),
        album: String::new(),
        album_artist: String::new(),
        playing: true,
        position_ms: 75_000,
        duration_ms: 226_000,
        can_prev: true,
        can_next: true,
        can_seek: true,
        artwork: None,
        lyrics: None,
        accent: None,
        source_icon: None,
        volume_available: true,
        volume_percent: 64,
        volume_muted: false,
        lyric_position_offset_ms: 0,
        is_live: false,
        live_label: String::new(),
    }
}

#[test]
fn preview_sizes_match_island_modes() {
    let collapsed = UiState::preview("collapsed");
    let (w, h) = collapsed.window_size();
    assert!((w - COLLAPSED_W).abs() < 0.01);
    assert!((h - COLLAPSED_H).abs() < 0.01);
    let (ox, oy) = collapsed.island_origin();
    assert!((ox - (CANVAS_W - COLLAPSED_W) * 0.5).abs() < 0.01);
    assert_eq!(oy, 0.0);

    let expanded = UiState::preview("expanded");
    let (w, h) = expanded.window_size();
    assert!((w - EXPANDED_W).abs() < 0.01);
    assert!((h - EXPANDED_H).abs() < 0.01);
}

#[test]
fn hide_animation_slides_out_and_cancels_smoothly() {
    let mut ui = UiState::new();
    ui.on_show(false);
    for _ in 0..120 {
        ui.step(1.0 / 60.0);
    }
    assert!(ui.appear.value > 0.99);
    ui.begin_hide();
    assert!(!ui.hide_settled());
    let mut frames = 0;
    while !ui.hide_settled() && frames < 240 {
        ui.step(1.0 / 60.0);
        frames += 1;
        assert!(ui.appear.value <= 1.001);
    }
    assert!(ui.hide_settled(), "隐藏动画应在 4 秒内收敛");
    assert!(frames > 1, "隐藏应该经过多帧滑出而不是瞬间消失");
    ui.finish_hide();
    assert_eq!(ui.appear.value, 0.0);
    assert!(!ui.is_expanded());

    // 隐藏途中重新显示：从当前弹簧位置弹回，而不是重新从顶部滑入。
    ui.on_show(true);
    for _ in 0..120 {
        ui.step(1.0 / 60.0);
    }
    ui.begin_hide();
    for _ in 0..8 {
        ui.step(1.0 / 60.0);
    }
    let mid = ui.appear.value;
    assert!(mid < 1.0 && mid > 0.0);
    ui.cancel_hide();
    for _ in 0..240 {
        ui.step(1.0 / 60.0);
    }
    assert!((ui.appear.value - 1.0).abs() < 0.01);
}

#[test]
fn clicking_island_expands_and_collapses() {
    let mut ui = UiState::new();
    ui.on_show(false);
    assert!(!ui.is_expanded());
    let (w, h) = ui.window_size();
    let (ox, oy) = ui.island_origin();
    let cx = ox + w * 0.5;
    let cy = oy + h * 0.5;
    assert!(ui.mouse_down(cx, cy));
    assert!(ui.mouse_up(cx, cy).is_none());
    assert!(ui.is_expanded());

    for _ in 0..150 {
        ui.step(1.0 / 60.0);
    }
    let (w, h) = ui.window_size();
    assert!((w - EXPANDED_W).abs() < 0.2);
    assert!((h - EXPANDED_H).abs() < 0.2);

    let (ox, oy) = ui.island_origin();
    let cx = ox + w * 0.5;
    let cy = oy + h * 0.5;
    assert!(ui.mouse_down(cx, cy));
    assert!(ui.mouse_up(cx, cy).is_none());
    assert!(!ui.is_expanded());
}

#[test]
fn press_state_squishes_and_hover_peeks() {
    let mut ui = UiState::new();
    ui.on_show(false);
    let (base_w, base_h) = ui.window_size();
    let (ox, oy) = ui.island_origin();
    let cx = ox + base_w * 0.5;
    let cy = oy + base_h * 0.5;
    assert!(ui.pointer_moved(Some((cx, cy))));
    for _ in 0..30 {
        ui.step(1.0 / 60.0);
    }
    let (peek_w, peek_h) = ui.visual_size();
    assert!(peek_w > base_w + 4.0);
    assert!(peek_h > base_h);

    assert!(ui.mouse_down(cx, cy));
    for _ in 0..20 {
        ui.step(1.0 / 60.0);
    }
    let (pressed_w, pressed_h) = ui.visual_size();
    assert!(pressed_w < base_w);
    assert!(pressed_h < base_h);
}

#[test]
fn media_buttons_send_commands_without_collapsing() {
    let mut ui = UiState::new();
    ui.on_show(false);
    ui.expand();
    ui.set_media(sample_media());
    for _ in 0..180 {
        ui.step(1.0 / 60.0);
    }
    assert!(ui.is_expanded());
    let (ox, oy) = ui.island_origin();
    let rect = ui.expanded_rect();
    let (prev, play, next) = UiState::media_control_rects(rect.x, rect.y);

    let click = |ui: &mut UiState, r: Rect| {
        let x = ox + r.x + r.w * 0.5;
        let y = oy + r.y + r.h * 0.5;
        assert!(ui.mouse_down(x, y));
        ui.mouse_up(x, y)
    };
    assert_eq!(click(&mut ui, prev), Some(MediaCommand::Previous));
    assert_eq!(click(&mut ui, play), Some(MediaCommand::Toggle));
    assert_eq!(click(&mut ui, next), Some(MediaCommand::Next));
    assert!(ui.is_expanded());

    // 点击文字区域仍然折叠灵动岛。
    let x = ox + rect.x + 130.0;
    let y = oy + rect.y + 47.0;
    assert!(ui.mouse_down(x, y));
    assert_eq!(ui.mouse_up(x, y), None);
    assert!(!ui.is_expanded());
}

#[test]
fn media_text_is_truncated_by_display_width() {
    assert_eq!(truncate_display("夜曲", 6.8), "夜曲");
    assert_eq!(truncate_display("一二三四五六七八", 4.0), "一二三四…");
    assert!(truncate_display("ABCDEFGHIJKLMNOPQRSTUV", 6.8).ends_with('…'));
}

#[test]
fn playback_progress_advances_locally_while_playing() {
    let mut ui = UiState::new();
    ui.set_media(sample_media());
    assert!((ui.progress_ratio() - 75_000.0 / 226_000.0).abs() < 0.001);
    ui.advance_media_phase(0.08);
    assert!((ui.media_position_ms - 75_080.0).abs() < 0.5);

    let paused = MediaSnapshot {
        playing: false,
        position_ms: 90_000,
        ..sample_media()
    };
    ui.set_media(paused);
    assert!((ui.media_position_ms - 90_000.0).abs() < 0.5);
    ui.advance_media_phase(0.08);
    assert!((ui.media_position_ms - 90_000.0).abs() < 0.5);
}

#[test]
fn progress_can_be_dragged_and_seeks_on_release() {
    let mut ui = UiState::new();
    ui.on_show(false);
    ui.expand();
    ui.set_media(sample_media());
    for _ in 0..180 {
        ui.step(1.0 / 60.0);
    }
    let (ox, oy) = ui.island_origin();
    let rect = ui.expanded_rect();
    let track = UiState::progress_track_rect(rect.x, rect.y);
    let y = oy + track.y + track.h * 0.5;

    let x1 = ox + track.x + track.w * 0.25;
    assert!(ui.mouse_down(x1, y));
    assert!(ui.dragging_progress);
    assert!((ui.progress_ratio() - 0.25).abs() < 0.01);

    let x2 = ox + track.x + track.w * 0.75;
    assert!(ui.pointer_moved(Some((x2, y))));
    assert!((ui.progress_ratio() - 0.75).abs() < 0.01);
    let expected = (ui.media.duration_ms as f32 * 0.75).round() as u64;
    assert_eq!(ui.mouse_up(x2, y), Some(MediaCommand::Seek(expected)));
    assert!(ui.is_expanded());
    assert!(!ui.dragging_progress);
    assert!((ui.media_position_ms - expected as f32).abs() < 1.0);

    // 单击进度条任意位置也应跳转，而不是折叠灵动岛。
    let x3 = ox + track.x + track.w * 0.4;
    assert!(ui.mouse_down(x3, y));
    let expected_click = (ui.media.duration_ms as f32 * 0.4).round() as u64;
    assert_eq!(ui.mouse_up(x3, y), Some(MediaCommand::Seek(expected_click)));
    assert!(ui.is_expanded());
}

#[test]
fn progress_drag_is_disabled_when_player_cannot_seek() {
    let mut ui = UiState::new();
    ui.on_show(false);
    ui.expand();
    ui.set_media(MediaSnapshot {
        can_seek: false,
        position_ms: 30_000,
        ..sample_media()
    });
    for _ in 0..180 {
        ui.step(1.0 / 60.0);
    }
    let (ox, oy) = ui.island_origin();
    let rect = ui.expanded_rect();
    let track = UiState::progress_track_rect(rect.x, rect.y);
    let y = oy + track.y + track.h * 0.5;
    let x = ox + track.x + track.w * 0.5;

    assert!(ui.pointer_moved(Some((x, y))));
    assert!(!ui.wants_hand());
    assert!(ui.mouse_down(x, y));
    assert!(!ui.dragging_progress);
    assert_eq!(ui.mouse_up(x, y), None);
    assert!(ui.is_expanded());
    assert!((ui.progress_ratio() - 30_000.0 / 226_000.0).abs() < 0.001);
}

#[test]
fn long_titles_measure_and_scroll_inside_title_rect() {
    let gfx = Gfx::new_layered(512, 120, 96.0).unwrap();
    let mut ui = UiState::new();
    ui.on_show(false);
    ui.expand();
    let mut media = sample_media();
    media.title = "Whataya Want from Me (Long Title Version)".to_string();
    ui.set_media(media);
    ui.refresh_media_metrics(&gfx);
    assert!(ui.title_width > TITLE_VIEW_WIDTH);
    assert!(ui.media_title_compact.ends_with('…'));
    assert!(
        gfx.measure_text(&ui.media_title_compact, Font::Emphasis, 1000.0)
            .width
            <= 88.5
    );

    // 初始停顿阶段不滚动；持续步进后应处于滚动中且偏移不超过上限。
    assert_eq!(ui.title_scroll_offset, 0.0);
    let mut moved = false;
    for _ in 0..180 {
        assert!(ui.step(1.0 / 60.0));
        if ui.title_scroll_offset > 1.0 {
            moved = true;
        }
    }
    assert!(moved);
    let max_offset = ui.title_width - TITLE_VIEW_WIDTH + TITLE_END_GAP;
    assert!(ui.title_scroll_offset <= max_offset + 0.01);

    // 收起后滚动复位。
    ui.collapse();
    for _ in 0..10 {
        ui.step(1.0 / 60.0);
    }
    assert_eq!(ui.title_scroll_offset, 0.0);
}

#[test]
fn island_lyrics_expand_collapsed_capsule_and_switch_modes() {
    let gfx = Gfx::new_layered(512, 120, 96.0).unwrap();
    let mut ui = UiState::new();
    ui.on_show(false);
    let media = MediaSnapshot {
        lyrics: Some(Arc::new(crate::native::lyrics::mock_lyrics(226_000))),
        ..sample_media()
    };
    ui.set_media(media);
    ui.prepare_preview(&gfx);
    assert!(ui.show_island_lyric());
    assert!(ui.lyric_collapsed_width > 40.0);
    let (width, height) = ui.window_size();
    assert!(width > COLLAPSED_W + 20.0 && width <= EXPANDED_W + 0.01);
    assert!((height - COLLAPSED_H).abs() < 0.01);
    // 收起态因歌词变宽绝不能被误判为展开进度，否则封面/歌词会被淡出成空白胶囊。
    assert_eq!(ui.expansion_width_progress(), 0.0);
    assert!(ui.lyric_anim_elapsed < DECRYPT_SECS);
    // 解密动画在帧循环中推进直至 0.65s。
    for _ in 0..60 {
        ui.step(1.0 / 60.0);
    }
    assert!((ui.lyric_anim_elapsed - DECRYPT_SECS).abs() < 0.02);

    // 切到独立歌词窗口模式：灵动岛内歌词被清空，胶囊收回默认宽度。
    assert!(ui.set_lyrics_display_mode(LyricsDisplayMode::Overlay));
    assert!(!ui.show_island_lyric());
    for _ in 0..120 {
        ui.step(1.0 / 60.0);
    }
    let (width, _) = ui.window_size();
    assert!((width - COLLAPSED_W).abs() < 0.5);

    // 切回灵动岛内歌词：按当前播放位置重新选取当前行并排版。
    assert!(ui.set_lyrics_display_mode(LyricsDisplayMode::Island));
    ui.refresh_media_metrics(&gfx);
    assert!(ui.show_island_lyric());
    assert!(ui.lyric_capsule_width() > COLLAPSED_W);
}

#[test]
fn long_island_lyrics_scroll_within_viewport() {
    let gfx = Gfx::new_layered(512, 120, 96.0).unwrap();
    let mut ui = UiState::new();
    ui.on_show(false);
    let mut lyrics = crate::native::lyrics::mock_lyrics(226_000);
    let long_line = "Was that saying writes and found out the truth behind my eyes";
    for line in &mut lyrics.lines {
        line.text = long_line.to_string();
    }
    ui.set_media(MediaSnapshot {
        lyrics: Some(Arc::new(lyrics)),
        ..sample_media()
    });
    ui.prepare_preview(&gfx);
    assert_eq!(ui.lyric_collapsed_text, long_line);
    assert!(!ui.lyric_collapsed_text.ends_with('…'));
    assert!(ui.collapsed_lyric_marquee_active());
    assert!((ui.lyric_capsule_width() - EXPANDED_W).abs() < 0.01);
    assert_eq!(ui.lyric_scroll_offset(true), 0.0);

    let mut max_seen = 0.0f32;
    for _ in 0..300 {
        assert!(ui.step(1.0 / 60.0));
        max_seen = max_seen.max(ui.lyric_scroll_offset(true));
    }
    let (max_offset, _) = ui.lyric_marquee_params(true);
    assert!(max_offset > 40.0);
    assert!(max_seen > 20.0);
    assert!(max_seen <= max_offset + 0.01);

    // 展开态第二行更窄（160），同样保留完整文本并启用视口内滚动。
    ui.expand();
    for _ in 0..180 {
        ui.step(1.0 / 60.0);
    }
    assert!(ui.expanded_lyric_marquee_active());
    assert_eq!(ui.lyric_expanded_text, long_line);
    assert!(ui.lyric_expanded_width > EXPANDED_LYRIC_MAX_TEXT_W);
}

#[test]
fn preview_timeline_offset_shifts_lyrics_without_changing_progress() {
    let gfx = Gfx::new_layered(512, 120, 96.0).unwrap();
    let mut ui = UiState::new();
    ui.on_show(false);
    let lyrics = Arc::new(crate::native::lyrics::Lyrics {
        total_ms: Some(202_000),
        lines: vec![
            crate::native::lyrics::LyricLine {
                start_ms: 0,
                end_ms: 35_000,
                text: "你比从前快乐".to_string(),
                words: Vec::new(),
            },
            crate::native::lyrics::LyricLine {
                start_ms: 98_730,
                end_ms: 102_960,
                text: "叫我如何能够说的出口".to_string(),
                words: Vec::new(),
            },
        ],
    });
    let mut media = sample_media();
    media.title = "你比从前快乐 (Live)".to_string();
    media.position_ms = 10_000;
    media.duration_ms = 60_055;
    media.lyrics = Some(Arc::clone(&lyrics));
    media.lyric_position_offset_ms = 89_564;
    ui.set_media(media);
    ui.prepare_preview(&gfx);
    // 试听片段 00:10 应定位到原曲 01:39.56 的歌词行，进度条仍显示片段进度。
    assert_eq!(ui.lyric_line, "叫我如何能够说的出口");
    assert!((ui.progress_ratio() - 10_000.0 / 60_055.0).abs() < 0.001);

    // 偏移归零（完整歌曲时间轴）时同一进度应显示前奏第一行。
    ui.set_media(MediaSnapshot {
        position_ms: 10_000,
        duration_ms: 202_000,
        lyrics: Some(lyrics),
        lyric_position_offset_ms: 0,
        ..sample_media()
    });
    ui.refresh_media_metrics(&gfx);
    assert_eq!(ui.lyric_line, "你比从前快乐");
}

#[test]
fn lyric_offset_shifts_current_line_and_hover_pauses_marquee() {
    let gfx = Gfx::new_layered(512, 120, 96.0).unwrap();
    let mut ui = UiState::new();
    ui.on_show(false);
    let mut lyrics = crate::native::lyrics::mock_lyrics(226_000);
    let long_line = "Was that saying writes and found out the truth behind my eyes";
    for line in &mut lyrics.lines {
        line.text = long_line.to_string();
    }
    ui.set_media(MediaSnapshot {
        position_ms: 75_000,
        duration_ms: 226_000,
        lyrics: Some(Arc::new(lyrics)),
        ..sample_media()
    });
    ui.prepare_preview(&gfx);
    let initial_start = ui.lyric_line_start;
    assert_eq!(initial_start, 68_000);
    // 正值让歌词提前：75s + 6s = 81s -> 进入下一行（80s）并重置滚动/解密。
    assert!(ui.set_lyric_offset_ms(6_000));
    ui.refresh_media_metrics(&gfx);
    assert_eq!(ui.lyric_line_start, 80_000);
    assert_eq!(ui.lyric_anim_elapsed, 0.0);
    assert_eq!(ui.lyric_scroll_phase, 0.0);

    // 等解密完成并滚动一段后，悬停灵动岛应暂停跑马灯相位。
    for _ in 0..240 {
        ui.step(1.0 / 60.0);
    }
    let phase_before_hover = ui.lyric_scroll_phase;
    assert!(phase_before_hover > 0.0);
    ui.hover = Some(Hit::Island);
    for _ in 0..60 {
        ui.step(1.0 / 60.0);
    }
    assert_eq!(ui.lyric_scroll_phase, phase_before_hover);
    ui.hover = None;
    for _ in 0..30 {
        ui.step(1.0 / 60.0);
    }
    assert!(ui.lyric_scroll_phase > phase_before_hover);
}

#[test]
fn cover_accent_transitions_smoothly_on_track_change() {
    let mut ui = UiState::new();
    ui.on_show(false);
    let mut media = sample_media();
    media.accent = Some(crate::native::media::accent::CoverAccent {
        primary: [230, 60, 40],
        secondary: [40, 90, 230],
    });
    ui.set_media(media);
    let target = [
        [230.0 / 255.0, 60.0 / 255.0, 40.0 / 255.0],
        [40.0 / 255.0, 90.0 / 255.0, 230.0 / 255.0],
    ];
    assert_eq!(ui.accent_target, Some(target));
    let start = ui.accent_current.expect("首次封面主色应从品牌色过渡");
    assert_ne!(start, target);
    ui.step(1.0 / 60.0);
    let after = ui.accent_current.unwrap();
    assert!(after[0][0] > start[0][0]);
    assert!(after[0][2] < start[0][2]);
    assert!(after[1][2] > start[1][2]);
    for _ in 0..180 {
        ui.step(1.0 / 60.0);
    }
    let settled = ui.accent_current.unwrap();
    for (pair, expected_pair) in settled.iter().zip(target) {
        for (actual, expected) in pair.iter().zip(expected_pair) {
            assert!((actual - expected).abs() < 0.005);
        }
    }
    assert!(ui.accent_color().is_some());
    assert!(ui.accent_gradient().is_some());
    let palette = ui.palette();
    let highlight = ui.lyric_highlight_color(&palette);
    assert!(
        (highlight.r - palette.lyric.r).abs() > 0.01
            || (highlight.b - palette.lyric.b).abs() > 0.01
    );
}

#[test]
fn media_expanded_widens_for_right_side_spectrum_without_overlap() {
    let mut ui = UiState::preview("media-expanded");
    let (width, height) = ui.window_size();
    assert!((width - MEDIA_EXPANDED_W).abs() < 0.01);
    assert!((height - EXPANDED_H).abs() < 0.01);
    // 时钟展开态保持原宽度，不因频谱预留空间而变宽。
    let clock = UiState::preview("expanded");
    assert!((clock.window_size().0 - EXPANDED_W).abs() < 0.01);

    let rect = ui.expanded_rect();
    let (prev, play, next) = UiState::media_control_rects(rect.x, rect.y);
    let spectrum = UiState::spectrum_rect(rect.x, rect.y);
    let track = UiState::progress_track_rect(rect.x, rect.y);
    assert!(prev.x < play.x && play.x < next.x);
    assert!(next.right() < spectrum.x, "频谱应位于控制按钮右侧");
    assert!(spectrum.right() <= rect.right(), "频谱不应超出胶囊右边界");
    assert!(spectrum.y >= rect.y && spectrum.bottom() <= rect.bottom());
    assert!(track.right() < spectrum.x);

    // 预览态带入示例频谱；柱高与峰值点应可见，且卡片宽度由媒体出现驱动。
    assert!(ui.spectrum_display.iter().cloned().fold(0.0f32, f32::max) > 0.8);
    assert!(ui.spectrum_peaks.iter().all(|&peak| peak > 0.2));
    ui.collapse();
    for _ in 0..240 {
        ui.step(1.0 / 60.0);
    }
    assert!((ui.window_size().0 - COLLAPSED_W).abs() < 0.2);
}

#[test]
fn real_audio_spectrum_drives_display_peaks_and_settles_on_pause() {
    let mut ui = UiState::new();
    ui.on_show(false);
    ui.set_media(sample_media());
    let mut bands = [0.0f32; SPECTRUM_BANDS];
    bands[2] = 0.9;
    bands[9] = 0.45;
    ui.set_audio_spectrum(bands);
    ui.advance_media_phase(0.033);
    // 快起：首帧即跟随真实频谱目标；无输入频段保持静止。
    assert!(ui.spectrum_display[2] > 0.55);
    assert!((ui.spectrum_display[9] - 0.45 * 0.72).abs() < 0.15);
    assert_eq!(ui.spectrum_display[0], 0.0);
    assert!(ui.spectrum_peaks[2] >= ui.spectrum_display[2]);
    assert!(ui.media_needs_animation());

    // 持续输入：峰值随更高电平抬升。
    bands[2] = 1.0;
    ui.set_audio_spectrum(bands);
    for _ in 0..10 {
        ui.advance_media_phase(0.033);
    }
    assert!(ui.spectrum_display[2] > 0.95);
    assert!(ui.spectrum_peaks[2] > 0.95);

    // 暂停后目标归零：柱高与峰值回落，能量清零后动画停止。
    ui.set_media(MediaSnapshot {
        playing: false,
        ..sample_media()
    });
    ui.set_audio_spectrum([0.0; SPECTRUM_BANDS]);
    for _ in 0..120 {
        ui.advance_media_phase(0.033);
    }
    assert!(ui.spectrum_display.iter().all(|&value| value < 0.006));
    assert!(ui.spectrum_peaks.iter().all(|&value| value < 0.012));
    assert!(!ui.media_needs_animation());
}

#[test]
fn lyric_capsule_shows_spectrum_and_setting_restores_original_layout() {
    let gfx = Gfx::new_layered(512, 120, 96.0).unwrap();
    let mut ui = UiState::new();
    ui.on_show(false);
    ui.set_media(MediaSnapshot {
        lyrics: Some(Arc::new(crate::native::lyrics::mock_lyrics(226_000))),
        ..sample_media()
    });
    ui.prepare_preview(&gfx);
    assert!(ui.show_audio_spectrum());

    // 开启频谱：歌词胶囊在最右侧预留紧凑频谱区，文本视口相应缩短。
    let reserve = LYRIC_SPECTRUM_GAP + LYRIC_SPECTRUM_W;
    let max_text_with_spectrum = ui.island_lyric_max_text_w();
    assert!((ISLAND_LYRIC_MAX_TEXT_W - reserve - max_text_with_spectrum).abs() < 0.01);
    let width_with_spectrum = ui.lyric_capsule_width();
    let spectrum = Rect::new(
        LYRIC_SIDE_PADDING
            + LYRIC_TILE_SIZE
            + LYRIC_TILE_GAP
            + ui.lyric_collapsed_width.min(max_text_with_spectrum)
            + LYRIC_SPECTRUM_GAP,
        0.0,
        LYRIC_SPECTRUM_W,
        LYRIC_SPECTRUM_H,
    );
    assert!(spectrum.x >= LYRIC_SIDE_PADDING + LYRIC_TILE_SIZE + LYRIC_TILE_GAP);
    assert!(
        spectrum.right() + LYRIC_SIDE_PADDING <= width_with_spectrum + 0.01,
        "紧凑频谱应完整落在歌词胶囊内"
    );

    // 频谱数据驱动歌词胶囊的跳动显示；关闭后清空并恢复原有的文本可视宽度。
    ui.set_audio_spectrum([0.9; SPECTRUM_BANDS]);
    ui.advance_media_phase(0.033);
    assert!(ui.spectrum_display[0] > 0.5);
    assert!(ui.set_show_audio_spectrum(false));
    assert!(!ui.show_audio_spectrum());
    assert!(ui.spectrum_display.iter().all(|&value| value == 0.0));
    assert!((ui.island_lyric_max_text_w() - ISLAND_LYRIC_MAX_TEXT_W).abs() < 0.01);
    let width_without_spectrum = ui.lyric_capsule_width();
    assert!(width_without_spectrum < width_with_spectrum);
    assert!(
        (width_with_spectrum - width_without_spectrum - reserve).abs() < 0.01
            || width_with_spectrum >= EXPANDED_W
    );
    for _ in 0..120 {
        ui.step(1.0 / 60.0);
    }
    assert!((ui.window_size().0 - width_without_spectrum).abs() < 0.5);

    // 再次开启恢复频谱预留与原始文本视口。
    assert!(ui.set_show_audio_spectrum(true));
    assert!((ui.island_lyric_max_text_w() - max_text_with_spectrum).abs() < 0.01);
}

#[test]
fn disabling_audio_spectrum_restores_expanded_media_width() {
    let mut ui = UiState::preview("media-expanded");
    assert!((ui.window_size().0 - MEDIA_EXPANDED_W).abs() < 0.01);
    assert!(ui.set_show_audio_spectrum(false));
    let (width, height) = ui.window_size();
    assert!((width - EXPANDED_W).abs() < 0.01);
    assert!((height - EXPANDED_H).abs() < 0.01);
    let rect = ui.expanded_rect();
    assert!((rect.w - EXPANDED_W).abs() < 0.01);
    let (_, _, next) = UiState::media_control_rects(rect.x, rect.y);
    assert!(
        next.right() <= rect.right(),
        "关闭频谱后控制按钮仍应完整落在胶囊内"
    );
    assert!(ui.spectrum_display.iter().all(|&value| value == 0.0));

    // 时钟展开态不受频谱开关影响。
    let mut clock = UiState::preview("expanded");
    clock.set_show_audio_spectrum(false);
    assert!((clock.window_size().0 - EXPANDED_W).abs() < 0.01);
}

#[test]
fn auto_avoid_retracts_to_tiny_boundary_and_click_expands() {
    let mut ui = UiState::new();
    ui.on_show(false);
    let (width, height) = ui.window_size();
    assert!((width - COLLAPSED_W).abs() < 0.01);
    assert!((height - COLLAPSED_H).abs() < 0.01);
    ui.set_avoided(true);
    for _ in 0..120 {
        ui.step(1.0 / 60.0);
    }
    assert!(ui.is_avoiding());
    assert!((ui.avoid_shift() - (COLLAPSED_H - AVOID_SLIVER_H)).abs() < 0.05);
    // 窗口逻辑尺寸保持不变，只缩小可见/可命中区域为贴顶极小边界。
    assert!((ui.window_size().1 - COLLAPSED_H).abs() < 0.01);
    let (ox, _) = ui.island_origin();
    assert!(ui.contains_point(ox + width * 0.5, AVOID_SLIVER_H - 1.0));
    assert!(!ui.contains_point(ox + width * 0.5, AVOID_SLIVER_H + 2.0));
    assert!(!ui.contains_point(ox + width * 0.5, 20.0));

    // 点击贴顶极小边界直接展开灵动岛，并退出避让态。
    let click_x = ox + width * 0.5;
    let click_y = AVOID_SLIVER_H * 0.5;
    assert!(ui.contains_point(click_x, click_y));
    assert!(ui.mouse_down(click_x, click_y));
    assert!(ui.mouse_up(click_x, click_y).is_none());
    assert!(ui.is_expanded());
    assert!(!ui.is_avoiding());
    for _ in 0..120 {
        ui.step(1.0 / 60.0);
    }
    assert!(ui.avoid_shift() < 0.05);
    let (expanded_w, expanded_h) = ui.window_size();
    assert!((expanded_w - EXPANDED_W).abs() < 0.2);
    assert!((expanded_h - EXPANDED_H).abs() < 0.2);
}

#[test]
fn volume_row_geometry_stays_inside_panel_without_overlap() {
    let mut ui = UiState::preview("media-expanded");
    let (ox, oy) = ui.island_origin();
    let rect = ui.expanded_rect();
    let progress = UiState::progress_hit_rect(rect.x, rect.y);
    let mute = UiState::volume_mute_hit_rect(rect.x, rect.y);
    let volume = UiState::volume_hit_rect(rect.x, rect.y);
    let track = UiState::volume_track_rect(rect.x, rect.y);
    let label = UiState::volume_label_rect(rect.x, rect.y);
    let (_, _, next) = UiState::media_control_rects(rect.x, rect.y);
    assert!(progress.bottom() <= mute.y + 0.01);
    assert!(mute.right() <= volume.x + 0.01);
    assert!(volume.right() <= rect.right());
    assert!(track.x >= mute.x + VOLUME_ICON_SIZE + 2.0);
    assert!(track.right() <= label.x);
    assert!(label.right() <= rect.right());
    assert!(label.bottom() <= rect.bottom());
    assert!(track.bottom() < rect.bottom());
    assert!(mute.y >= next.bottom());

    // 命中优先级：进度条区域仍归进度条，音量行各归其位。
    let x = ox + volume.x + volume.w * 0.5;
    let y = oy + volume.y + volume.h * 0.5;
    ui.pointer_moved(Some((x, y)));
    assert!(matches!(ui.hover, Some(Hit::MediaVolume)));
    let mute_x = ox + mute.x + mute.w * 0.5;
    let mute_y = oy + mute.y + mute.h * 0.5;
    ui.pointer_moved(Some((mute_x, mute_y)));
    assert!(matches!(ui.hover, Some(Hit::MediaMute)));
}

#[test]
fn volume_slider_drag_and_mute_button_send_commands() {
    let mut ui = UiState::new();
    ui.on_show(false);
    ui.expand();
    ui.set_media(sample_media());
    for _ in 0..180 {
        ui.step(1.0 / 60.0);
    }
    let (ox, oy) = ui.island_origin();
    let rect = ui.expanded_rect();

    // 静音按钮：点击发送 ToggleMute，不折叠灵动岛。
    let mute = UiState::volume_mute_rect(rect.x, rect.y);
    let mute_x = ox + mute.x + mute.w * 0.5;
    let mute_y = oy + mute.y + mute.h * 0.5;
    assert!(ui.mouse_down(mute_x, mute_y));
    assert_eq!(ui.mouse_up(mute_x, mute_y), Some(MediaCommand::ToggleMute));
    assert!(ui.is_expanded());

    // 拖动音量条：按下立即生效，移动时实时产生 SetVolume，松手不重复发送。
    let track = UiState::volume_track_rect(rect.x, rect.y);
    let y = oy + track.y + track.h * 0.5;
    let x1 = ox + track.x + track.w * 0.25;
    assert!(ui.mouse_down(x1, y));
    assert!(ui.dragging_volume);
    assert_eq!(ui.volume_percent(), 25);
    assert_eq!(ui.take_pending_command(), Some(MediaCommand::SetVolume(25)));

    let x2 = ox + track.x + track.w * 0.75;
    assert!(ui.pointer_moved(Some((x2, y))));
    assert_eq!(ui.take_pending_command(), Some(MediaCommand::SetVolume(75)));
    assert!(ui.mouse_up(x2, y).is_none());
    assert!(!ui.dragging_volume);
    assert_eq!(ui.take_pending_command(), None);
    assert!(ui.is_expanded());
    // 松手后保持本地值直到快照确认，再与快照对齐。
    assert_eq!(ui.volume_percent(), 75);
    let updated = MediaSnapshot {
        volume_percent: 75,
        ..sample_media()
    };
    assert!(ui.set_media(updated));
    assert_eq!(ui.volume_override, None);
    assert_eq!(ui.volume_percent(), 75);

    // 快照包含静音状态与不可用应用会话时，命中区不再返回音量控件。
    assert!(ui.set_media(MediaSnapshot {
        volume_muted: true,
        volume_percent: 40,
        ..sample_media()
    }));
    assert_eq!(ui.volume_percent(), 40);
    assert!(ui.media.volume_muted);
    assert!(ui.set_media(MediaSnapshot {
        volume_available: false,
        ..sample_media()
    }));
    assert!(ui.mouse_down(x2, y));
    assert_eq!(ui.mouse_up(x2, y), None);
    assert!(!ui.is_expanded(), "无音量控件时点击该区域回到普通岛体命中");
}

#[test]
fn mouse_wheel_adjusts_volume_only_for_expanded_media() {
    let mut ui = UiState::new();
    ui.on_show(false);
    // 收起态不响应滚轮音量。
    let (ox, oy) = ui.island_origin();
    let (w, h) = ui.window_size();
    assert_eq!(ui.handle_mouse_wheel(ox + w * 0.5, oy + h * 0.5, 120), None);

    ui.expand();
    ui.set_media(sample_media());
    for _ in 0..180 {
        ui.step(1.0 / 60.0);
    }
    let rect = ui.expanded_rect();
    let x = ox + rect.x + 130.0;
    let y = oy + rect.y + 47.0;
    // 一整格滚轮向上：+2%，并点亮音量行高亮。
    assert_eq!(
        ui.handle_mouse_wheel(x, y, 120),
        Some(MediaCommand::VolumeStep(2))
    );
    assert!(ui.volume_boost > 0.9);
    // 向下滚动：-2%。
    assert_eq!(
        ui.handle_mouse_wheel(x, y, -120),
        Some(MediaCommand::VolumeStep(-2))
    );
    // 高精度滚轮拆分增量：累计满 120 才发一次。
    assert_eq!(ui.handle_mouse_wheel(x, y, 60), None);
    assert_eq!(
        ui.handle_mouse_wheel(x, y, 60),
        Some(MediaCommand::VolumeStep(2))
    );
    // 高亮随时间衰减并驱动动画帧，直到归零。
    for _ in 0..120 {
        ui.step(1.0 / 60.0);
    }
    assert_eq!(ui.volume_boost, 0.0);

    // 无可用输出设备时不响应滚轮。
    ui.set_media(MediaSnapshot {
        volume_available: false,
        ..sample_media()
    });
    assert_eq!(ui.handle_mouse_wheel(x, y, 120), None);
}

#[test]
fn live_media_shows_badge_and_disables_progress_interaction() {
    let mut ui = UiState::preview("media-expanded-live");
    assert!(ui.media.is_live);
    assert_eq!(ui.media.live_label, "直播中 · 8人观看");
    assert_eq!(
        ui.media.title,
        "欢迎来到北影鱼昆分院，萌新12变操练欢迎来玩！"
    );
    assert_eq!(ui.media.artist, "鱼昆鱼昆");
    assert_eq!(ui.progress_ratio(), 0.0);
    ui.hover = Some(Hit::MediaProgress);
    assert!(!ui.wants_hand(), "直播态进度条不可拖动");
    ui.hover = None;

    let (ox, oy) = ui.island_origin();
    let rect = ui.expanded_rect();
    // 徽标/原进度条位置（ey+62）点击应落到岛本体，而非 MediaProgress。
    let x = ox + rect.x + 140.0;
    let y = oy + rect.y + 62.0;
    assert_eq!(ui.hit_test(x, y), Some(Hit::Island));
    ui.mouse_down(x, y);
    assert!(!ui.dragging_progress);
    assert!(ui.mouse_up(x, y).is_none());
    assert!(!ui.dragging_progress);

    // 直播状态文案更新（在线人数变化）无需切歌即可反映。
    let changed = ui.set_media(MediaSnapshot {
        live_label: "直播中 · 12人观看".to_string(),
        ..ui.media.clone()
    });
    assert!(changed);
    assert_eq!(ui.media.live_label, "直播中 · 12人观看");

    // 非直播仍可拖动进度条。
    let mut normal = UiState::preview("media-expanded");
    let (ox, oy) = normal.island_origin();
    let rect = normal.expanded_rect();
    normal.mouse_down(ox + rect.x + 140.0, oy + rect.y + 62.0);
    assert!(normal.dragging_progress);
}
