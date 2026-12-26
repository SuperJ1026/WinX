use std::time::SystemTime;

use windows::Media::Control::GlobalSystemMediaTransportControlsSessionPlaybackStatus;

use super::artwork::{
    artwork_fingerprint, artwork_retry_delay, decode_artwork_bytes, ARTWORK_SIZE,
};
use super::extras::{DouyinPosition, MediaExtras};
use super::mock::{apply_mock_volume, mock_volume_default, MockMedia};
use super::session::{is_priority_music_aumid, media_session_rank, netease_hotkey_action};
use super::*;
use crate::native::lyrics::LyricLine;
use crate::native::media::adapters::douyin::{DouyinContent, DouyinHints};
use crate::native::media::adapters::kugou::position::{blend_kugou_sample, KugouAnchor};
use crate::native::media::adapters::netease::elog::NeteaseHotkeyAction;
use crate::native::media::image_decode;

#[test]
fn rounded_mask_clears_corners_and_keeps_center() {
    let mut image = ImageData::new(0, 16, 16, Arc::from([255u8; 16 * 16 * 4]));
    image.round_corners(16.0 / 58.0);
    assert_eq!(image.pixels[0], 0);
    let center = ((8 * 16 + 8) * 4) as usize;
    assert_eq!(image.pixels[center + 3], 255);
    assert_eq!(image.pixels[center], 255);
}

#[test]
fn prioritizes_three_music_platform_sessions_over_other_media() {
    use GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status;
    assert!(is_priority_music_aumid("Kugou.exe"));
    assert!(is_priority_music_aumid("cloudmusic.exe"));
    assert!(is_priority_music_aumid("网易云音乐"));
    assert!(is_priority_music_aumid("Tencent.QQMusic"));
    assert!(is_priority_music_aumid("QQ音乐"));
    assert!(!is_priority_music_aumid("MSEdge"));
    assert!(!is_priority_music_aumid("Chrome"));
    assert!(!is_priority_music_aumid("PotPlayerMini64.exe"));
    assert_eq!(media_session_rank(true, Status::Playing), Some(3));
    assert_eq!(media_session_rank(false, Status::Playing), Some(2));
    assert_eq!(media_session_rank(true, Status::Paused), Some(1));
    assert_eq!(media_session_rank(false, Status::Paused), Some(0));
    assert_eq!(media_session_rank(true, Status::Closed), None);
    assert_eq!(media_session_rank(true, Status::Stopped), None);
}

#[test]
fn maps_media_commands_to_netease_hotkeys() {
    assert_eq!(
        netease_hotkey_action(MediaCommand::Previous, true),
        Some(NeteaseHotkeyAction::Prev)
    );
    assert_eq!(
        netease_hotkey_action(MediaCommand::Next, false),
        Some(NeteaseHotkeyAction::Next)
    );
    assert_eq!(
        netease_hotkey_action(MediaCommand::Toggle, true),
        Some(NeteaseHotkeyAction::PlayPause)
    );
    assert_eq!(
        netease_hotkey_action(MediaCommand::Play, false),
        Some(NeteaseHotkeyAction::PlayPause)
    );
    assert_eq!(netease_hotkey_action(MediaCommand::Play, true), None);
    assert_eq!(
        netease_hotkey_action(MediaCommand::Pause, true),
        Some(NeteaseHotkeyAction::PlayPause)
    );
    assert_eq!(netease_hotkey_action(MediaCommand::Pause, false), None);
    assert_eq!(
        netease_hotkey_action(MediaCommand::Seek(30_000), true),
        None
    );
    assert_eq!(
        netease_hotkey_action(MediaCommand::SetVolume(40), true),
        None
    );
    assert_eq!(
        netease_hotkey_action(MediaCommand::VolumeStep(-2), true),
        None
    );
    assert_eq!(netease_hotkey_action(MediaCommand::ToggleMute, true), None);
    assert!(MediaCommand::SetVolume(40).is_volume());
    assert!(MediaCommand::VolumeStep(2).is_volume());
    assert!(MediaCommand::ToggleMute.is_volume());
    assert!(!MediaCommand::Seek(10).is_volume());
    assert!(!MediaCommand::Toggle.is_volume());
}

#[test]
fn decodes_artwork_bytes_from_rendered_png() {
    unsafe {
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }
    let path = std::env::temp_dir().join("winx-netease-artwork-test.png");
    let _ = std::fs::remove_file(&path);
    winx_ui::render_to_png(&path, 32, 32, 96.0, |gfx| {
        gfx.clear(winx_ui::gfx::Color::rgb(0x336699));
    })
    .expect("应渲染测试 PNG");
    let bytes = std::fs::read(&path).expect("应读取测试 PNG");
    let image = decode_artwork_bytes(&bytes, 0x1234).expect("应解码封面字节");
    assert_eq!(image.id, 0x1234);
    assert_eq!((image.width, image.height), (ARTWORK_SIZE, ARTWORK_SIZE));
    assert!(image.pixels.chunks_exact(4).any(|pixel| pixel[3] > 0));
    let _ = std::fs::remove_file(&path);
}

#[test]
fn mock_media_advances_cycles_and_honors_commands() {
    let mut mock = MockMedia::new();
    mock.set_enabled(true);
    let t0 = Instant::now();
    mock.last_tick = t0;
    let first = mock.snapshot(t0 + Duration::from_millis(500));
    assert!(first.active && first.playing);
    assert_eq!(first.title, "夜曲");
    assert_eq!(first.position_ms, 75_500);
    assert!(first.artwork.is_some());
    assert!(first.accent.is_some());

    mock.apply(MediaCommand::Pause, t0 + Duration::from_millis(600));
    let paused = mock.snapshot(t0 + Duration::from_secs(2));
    assert!(!paused.playing);
    assert_eq!(paused.position_ms, 75_600);

    mock.apply(MediaCommand::Next, t0 + Duration::from_secs(2));
    let second = mock.snapshot(t0 + Duration::from_secs(2));
    assert_eq!(second.title, "晴天");
    assert_eq!(second.position_ms, 0);
    assert!(second.artwork.is_none());

    mock.apply(MediaCommand::Seek(100_000), t0 + Duration::from_secs(2));
    mock.apply(MediaCommand::Play, t0 + Duration::from_secs(2));
    let seeked = mock.snapshot(t0 + Duration::from_millis(2_250));
    assert_eq!(seeked.title, "晴天");
    assert!(seeked.playing);
    assert_eq!(seeked.position_ms, 100_250);

    mock.apply(
        MediaCommand::Seek(268_000),
        t0 + Duration::from_millis(2_500),
    );
    let wrapped = mock.snapshot(t0 + Duration::from_millis(5_000));
    assert_eq!(wrapped.title, "海阔天空");
    assert_eq!(wrapped.position_ms, 1_500);
    assert!(wrapped.artwork.is_some());
}

#[test]
fn artwork_scaling_preserves_aspect_ratio() {
    assert_eq!(image_decode::scaled_dimensions(120, 120, 160), (160, 160));
    assert_eq!(image_decode::scaled_dimensions(1920, 1080, 160), (284, 160));
    assert_eq!(image_decode::scaled_dimensions(1080, 1920, 160), (160, 284));
    assert_eq!(image_decode::scaled_dimensions(64, 64, 160), (160, 160));
}

#[test]
fn artwork_center_crop_takes_middle_square() {
    // 4×2 图像，每个像素用其 (x, y) 编码以便验证裁剪位置。
    let mut data = vec![0u8; 4 * 2 * 4];
    for y in 0..2u8 {
        for x in 0..4u8 {
            let index = (y as usize * 4 + x as usize) * 4;
            data[index] = x;
            data[index + 1] = y;
            data[index + 2] = 99;
            data[index + 3] = 255;
        }
    }
    let cropped = image_decode::center_crop_square(&data, 4, 2, 2).expect("应裁剪出 2×2");
    assert_eq!(cropped.len(), 2 * 2 * 4);
    // 居中裁剪应取 x=1,2 两列、y=0,1 两行。
    assert_eq!(&cropped[0..4], &[1, 0, 99, 255]);
    assert_eq!(&cropped[4..8], &[2, 0, 99, 255]);
    assert_eq!(&cropped[8..12], &[1, 1, 99, 255]);
    assert_eq!(&cropped[12..16], &[2, 1, 99, 255]);
    assert!(image_decode::center_crop_square(&cropped, 2, 2, 3).is_none());
    assert!(image_decode::center_crop_square(&data[..8], 4, 2, 2).is_none());
}

#[test]
fn fallback_clock_keeps_metadata_duration_over_inferred_lyric_duration() {
    let mut extras = MediaExtras::new();
    let mut snapshot = MediaSnapshot {
        active: true,
        title: "UTC_TEST_METADATA_DURATION".to_string(),
        artist: "UTC_TEST_ARTIST".to_string(),
        playing: true,
        duration_ms: 210_000,
        ..MediaSnapshot::default()
    };
    extras.lyrics = Some(Arc::new(Lyrics {
        total_ms: Some(90_000),
        lines: vec![LyricLine {
            start_ms: 0,
            end_ms: 90_000,
            text: "test".to_string(),
            words: Vec::new(),
        }],
    }));
    extras.apply(&mut snapshot, false, Instant::now());
    assert_eq!(snapshot.duration_ms, 210_000);
}

#[test]
fn fallback_clock_estimates_progress_and_resets_on_track_change() {
    let mut extras = MediaExtras::new();
    let mut snapshot = MediaSnapshot {
        active: true,
        title: "模拟曲目".to_string(),
        artist: "测试歌手".to_string(),
        playing: true,
        duration_ms: 0,
        can_prev: true,
        can_next: true,
        can_seek: true,
        ..MediaSnapshot::default()
    };
    let t0 = Instant::now();
    extras.apply(&mut snapshot, false, t0);
    assert_eq!(snapshot.position_ms, 0);
    assert!(!snapshot.can_seek);

    extras.lyrics = Some(Arc::new(Lyrics {
        total_ms: Some(200_000),
        lines: vec![LyricLine {
            start_ms: 0,
            end_ms: 10_000,
            text: "第一句".to_string(),
            words: Vec::new(),
        }],
    }));
    let t1 = t0 + Duration::from_secs(2);
    extras.apply(&mut snapshot, false, t1);
    assert_eq!(snapshot.duration_ms, 200_000);
    assert_eq!(snapshot.position_ms, 2_000);
    assert!(snapshot.lyrics.is_some());
    assert_eq!(
        snapshot.lyrics.as_ref().unwrap().current_text(2_000),
        Some("第一句")
    );

    snapshot.playing = false;
    let t2 = t1 + Duration::from_secs(1);
    extras.apply(&mut snapshot, false, t2);
    assert_eq!(snapshot.position_ms, 3_000);
    let t3 = t2 + Duration::from_secs(2);
    extras.apply(&mut snapshot, false, t3);
    assert_eq!(snapshot.position_ms, 3_000);

    // 播放器给出精确时间轴时停止估算并沿用其 seek 能力。
    snapshot.playing = true;
    snapshot.duration_ms = 210_000;
    snapshot.position_ms = 50_000;
    snapshot.can_seek = true;
    let mut t4 = t3 + Duration::from_millis(500);
    extras.apply(&mut snapshot, true, t4);
    assert_eq!(snapshot.position_ms, 50_000);
    assert_eq!(snapshot.duration_ms, 210_000);
    assert!(snapshot.can_seek);

    // 切歌后回退时钟从 0 重新开始，歌词缓存清空。
    snapshot.title = "下一首".to_string();
    snapshot.duration_ms = 0;
    snapshot.position_ms = 0;
    snapshot.can_seek = false;
    t4 += Duration::from_secs(3);
    extras.apply(&mut snapshot, false, t4);
    assert_eq!(snapshot.position_ms, 0);
    assert!(snapshot.lyrics.is_none());
    assert!(!snapshot.can_seek);
}

#[test]
fn first_observation_anchors_progress_from_lyric_file_mtime() {
    let mut extras = MediaExtras::new();
    let mut snapshot = MediaSnapshot {
        active: true,
        title: "初始曲目".to_string(),
        artist: "测试歌手".to_string(),
        playing: true,
        can_seek: true,
        ..MediaSnapshot::default()
    };
    let t0 = Instant::now();
    extras.apply(&mut snapshot, false, t0);
    assert_eq!(snapshot.position_ms, 0);

    // 模拟歌词文件在 75 秒前写入/更新（酷狗开始播放时会更新缓存文件）。
    extras.lyrics = Some(Arc::new(Lyrics {
        total_ms: Some(200_000),
        lines: vec![LyricLine {
            start_ms: 0,
            end_ms: 10_000,
            text: "第一句".to_string(),
            words: Vec::new(),
        }],
    }));
    extras.lyrics_modified = Some(SystemTime::now() - Duration::from_secs(75));
    extras.apply(&mut snapshot, false, t0 + Duration::from_millis(10));
    assert_eq!(snapshot.duration_ms, 200_000);
    assert!(
        snapshot.position_ms >= 74_900 && snapshot.position_ms <= 75_600,
        "anchored position={}",
        snapshot.position_ms
    );

    // 运行中观察到切歌时不使用 mtime，直接从 0 起步并发进。
    snapshot.title = "下一首".to_string();
    snapshot.duration_ms = 0;
    snapshot.position_ms = 0;
    snapshot.can_seek = false;
    let t1 = t0 + Duration::from_millis(20);
    extras.apply(&mut snapshot, false, t1);
    assert_eq!(snapshot.position_ms, 0);
    assert!(snapshot.lyrics.is_none());

    extras.lyrics = Some(Arc::new(Lyrics {
        total_ms: Some(200_000),
        lines: vec![],
    }));
    extras.lyrics_modified = Some(SystemTime::now() - Duration::from_secs(50));
    extras.apply(&mut snapshot, false, t1 + Duration::from_millis(10));
    assert_eq!(snapshot.duration_ms, 200_000);
    assert!(
        snapshot.position_ms < 100,
        "track change must not use stale mtime anchor: {}",
        snapshot.position_ms
    );
}

#[test]
fn kugou_second_precision_samples_blend_smoothly() {
    let t0 = Instant::now();
    let anchor = KugouAnchor {
        key: "k".to_string(),
        position_ms: 91_000,
        duration_ms: 229_000,
        last_tick: t0,
        playing: true,
        last_ui_position_ms: 91_000,
    };
    // 同一显示秒（界面仍显示 01:31）内保持平滑外推，不向回跳。
    assert_eq!(
        blend_kugou_sample(
            Some(&anchor),
            "k",
            91_000,
            229_000,
            true,
            t0 + Duration::from_millis(500)
        ),
        91_500
    );
    // 新显示秒与预测一致。
    assert_eq!(
        blend_kugou_sample(
            Some(&anchor),
            "k",
            92_000,
            229_000,
            true,
            t0 + Duration::from_secs(1)
        ),
        92_000
    );
    // 界面时间领先于预测时向前对齐。
    assert_eq!(
        blend_kugou_sample(
            Some(&anchor),
            "k",
            93_500,
            229_000,
            true,
            t0 + Duration::from_millis(500)
        ),
        93_500
    );
    // 大幅向后拖动（seek）立即采纳。
    assert_eq!(
        blend_kugou_sample(
            Some(&anchor),
            "k",
            10_000,
            229_000,
            true,
            t0 + Duration::from_millis(500)
        ),
        10_000
    );
    // 标签值长时间不刷新时继续按本地时钟外推，不回退。
    assert_eq!(
        blend_kugou_sample(
            Some(&anchor),
            "k",
            91_000,
            229_000,
            true,
            t0 + Duration::from_secs(3)
        ),
        94_000
    );
    // 暂停时若标签发生变化则对齐显示时间；没有变化则保持当前锚点。
    assert_eq!(
        blend_kugou_sample(
            Some(&anchor),
            "k",
            95_000,
            229_000,
            false,
            t0 + Duration::from_millis(500)
        ),
        95_000
    );
    // 刚暂停且界面标签尚未刷新：推进到暂停时刻，不因旧标签向回跳。
    assert_eq!(
        blend_kugou_sample(
            Some(&anchor),
            "k",
            91_000,
            229_000,
            false,
            t0 + Duration::from_millis(500)
        ),
        91_500
    );
    let paused = KugouAnchor {
        playing: false,
        position_ms: 91_500,
        last_ui_position_ms: 91_000,
        ..anchor.clone()
    };
    // 已暂停且标签未变化：位置保持不动。
    assert_eq!(
        blend_kugou_sample(
            Some(&paused),
            "k",
            91_000,
            229_000,
            false,
            t0 + Duration::from_secs(3)
        ),
        91_500
    );
    // 切歌（key 变化）不沿用旧锚点。
    assert_eq!(
        blend_kugou_sample(Some(&anchor), "other", 5_000, 229_000, true, t0),
        5_000
    );
}

#[test]
fn artwork_retry_delay_backs_off_and_caps() {
    assert_eq!(artwork_retry_delay(0), Duration::from_millis(1000));
    assert_eq!(artwork_retry_delay(1), Duration::from_millis(2000));
    assert_eq!(artwork_retry_delay(2), Duration::from_millis(4000));
    assert_eq!(artwork_retry_delay(3), Duration::from_millis(4000));
    assert_eq!(artwork_retry_delay(200), Duration::from_millis(4000));
}

#[test]
fn artwork_fingerprint_tracks_thumbnail_content_changes() {
    let placeholder = b"kugou-default-placeholder";
    let real_cover = b"real-album-cover";
    assert_eq!(
        artwork_fingerprint(placeholder),
        artwork_fingerprint(placeholder)
    );
    assert_ne!(
        artwork_fingerprint(placeholder),
        artwork_fingerprint(real_cover)
    );
}

#[test]
fn mock_media_volume_commands_update_in_memory_state() {
    let mut state = mock_volume_default();
    assert!(state.available && state.percent == 64 && !state.muted);
    apply_mock_volume(&mut state, MediaCommand::SetVolume(35));
    assert_eq!(state.percent, 35);
    apply_mock_volume(&mut state, MediaCommand::VolumeStep(5));
    assert_eq!(state.percent, 40);
    apply_mock_volume(&mut state, MediaCommand::ToggleMute);
    assert!(state.muted);
    apply_mock_volume(&mut state, MediaCommand::VolumeStep(2));
    assert_eq!(state.percent, 42);
    assert!(!state.muted, "调节音量后应恢复非静音");
    apply_mock_volume(&mut state, MediaCommand::SetVolume(0));
    assert_eq!(state.percent, 0);
    apply_mock_volume(&mut state, MediaCommand::SetVolume(150));
    assert_eq!(state.percent, 100);
}

#[test]
fn douyin_page_clock_extrapolates_ua_samples_and_freezes_on_pause() {
    let mut extras = MediaExtras::new();
    let content = DouyinContent::Page {
        key: "douyin:page:test".to_string(),
        live: false,
    };
    let hints = DouyinHints {
        url: "https://www.douyin.com/?recommend=1".to_string(),
        document_title: "抖音-记录美好生活".to_string(),
        author: Some("口罩哥研报60秒".to_string()),
        title: Some("tibo 出来应战！".to_string()),
        duration_ms: Some(82_000),
        ..Default::default()
    };
    let t0 = Instant::now();
    let mut snapshot = MediaSnapshot {
        active: true,
        title: "抖音".to_string(),
        playing: true,
        can_seek: true,
        ..Default::default()
    };
    extras.apply_source(&mut snapshot, false, t0, false, false, true);
    assert!(snapshot.lyrics.is_none());
    let sample_at = t0.checked_sub(Duration::from_millis(200)).unwrap_or(t0);
    extras.apply_douyin_for_test(
        &mut snapshot,
        &content,
        &hints,
        t0,
        false,
        None,
        Some((33_000, sample_at)),
    );
    assert_eq!(snapshot.title, "tibo 出来应战！");
    assert_eq!(snapshot.artist, "@口罩哥研报60秒");
    assert_eq!(snapshot.duration_ms, 82_000);
    assert!(snapshot.position_ms >= 33_000 && snapshot.position_ms <= 33_400);
    assert!(!snapshot.is_live);
    assert_eq!(snapshot.live_label, "");
    assert!(snapshot.can_seek);
    let pos0 = snapshot.position_ms;
    let t1 = t0 + Duration::from_secs(1);
    extras.apply_douyin_for_test(&mut snapshot, &content, &hints, t1, false, None, None);
    assert_eq!(snapshot.position_ms, pos0 + 1000);

    // 与预测相差 < 1500ms 的采样不跳变（避免 UIA 秒级标签造成进度抖动）。
    let t2 = t1 + Duration::from_secs(1);
    let predicted = snapshot.position_ms + 1000;
    let sampled = predicted + 600;
    let sample_at2 = t2.checked_sub(Duration::from_millis(100)).unwrap_or(t2);
    extras.apply_douyin_for_test(
        &mut snapshot,
        &content,
        &hints,
        t2,
        false,
        None,
        Some((sampled, sample_at2)),
    );
    assert!(snapshot.position_ms.abs_diff(predicted) <= 700);

    // 偏差较大的新采样重新锚定。
    let t3 = t2 + Duration::from_secs(1);
    extras.apply_douyin_for_test(
        &mut snapshot,
        &content,
        &hints,
        t3,
        false,
        None,
        Some((55_000, t3)),
    );
    assert_eq!(snapshot.position_ms, 55_000);

    // 暂停时直接用采样值并冻结。
    snapshot.playing = false;
    let t4 = t3 + Duration::from_secs(2);
    let sample_at4 = t4.checked_sub(Duration::from_millis(100)).unwrap_or(t4);
    extras.apply_douyin_for_test(
        &mut snapshot,
        &content,
        &hints,
        t4,
        false,
        None,
        Some((56_000, sample_at4)),
    );
    assert_eq!(snapshot.position_ms, 56_000);
    let t5 = t4 + Duration::from_secs(2);
    extras.apply_douyin_for_test(&mut snapshot, &content, &hints, t5, false, None, None);
    assert_eq!(snapshot.position_ms, 56_000);

    // 恢复播放从暂停位置继续（不补算暂停期间的时间），超出总时长时截断。
    snapshot.playing = true;
    let resume_at = t5 + Duration::from_secs(100);
    extras.apply_douyin_for_test(
        &mut snapshot,
        &content,
        &hints,
        resume_at,
        false,
        None,
        None,
    );
    assert_eq!(snapshot.position_ms, 56_000);
    extras.apply_douyin_for_test(
        &mut snapshot,
        &content,
        &hints,
        resume_at + Duration::from_secs(100),
        false,
        None,
        None,
    );
    assert_eq!(snapshot.position_ms, 82_000);
}

#[test]
fn douyin_quick_exact_position_drives_progress_and_enables_seek() {
    let mut extras = MediaExtras::new();
    let content = DouyinContent::Page {
        key: "douyin:page:quick".to_string(),
        live: false,
    };
    let hints = DouyinHints {
        author: Some("林闪闪".to_string()),
        title: Some("这才是大心脏选手！".to_string()),
        duration_ms: Some(120_000),
        ..Default::default()
    };
    let t0 = Instant::now();
    let mut snapshot = MediaSnapshot {
        active: true,
        title: "抖音".to_string(),
        playing: true,
        can_seek: false,
        ..Default::default()
    };
    extras.apply_source(&mut snapshot, false, t0, false, false, true);
    extras.apply_douyin_for_test(
        &mut snapshot,
        &content,
        &hints,
        t0,
        false,
        Some(30_000),
        None,
    );
    assert_eq!(snapshot.position_ms, 30_000);
    assert_eq!(snapshot.duration_ms, 120_000);
    assert!(snapshot.can_seek);
    assert!(!snapshot.can_prev && !snapshot.can_next);

    let t1 = t0 + Duration::from_secs(1);
    extras.apply_douyin_for_test(
        &mut snapshot,
        &content,
        &hints,
        t1,
        false,
        Some(31_000),
        None,
    );
    assert_eq!(snapshot.position_ms, 31_000);

    snapshot.playing = false;
    let t2 = t1 + Duration::from_secs(2);
    extras.apply_douyin_for_test(
        &mut snapshot,
        &content,
        &hints,
        t2,
        false,
        Some(31_500),
        None,
    );
    assert_eq!(snapshot.position_ms, 31_500);
    assert!(snapshot.can_seek);
}

#[test]
fn douyin_live_page_sets_live_label_and_disables_progress() {
    let mut extras = MediaExtras::new();
    let content = DouyinContent::Page {
        key: "douyin:page:live".to_string(),
        live: true,
    };
    let hints = DouyinHints {
        url: "https://live.douyin.com/77068115374".to_string(),
        document_title: "鱼昆鱼昆的抖音直播间 - 抖音直播".to_string(),
        author: Some("鱼昆鱼昆".to_string()),
        title: Some("欢迎来到北影鱼昆分院，萌新12变操练欢迎来玩！".to_string()),
        live_status: Some("直播中".to_string()),
        live_viewers: Some("8".to_string()),
        ..Default::default()
    };
    let t0 = Instant::now();
    let mut snapshot = MediaSnapshot {
        active: true,
        title: "抖音".to_string(),
        playing: true,
        position_ms: 5_000,
        duration_ms: 10_000,
        can_prev: true,
        can_next: true,
        can_seek: true,
        lyrics: Some(Arc::new(crate::native::lyrics::mock_lyrics(10_000))),
        ..Default::default()
    };
    extras.apply_source(&mut snapshot, true, t0, false, false, true);
    assert!(snapshot.lyrics.is_none());
    extras.apply_douyin_for_test(&mut snapshot, &content, &hints, t0, true, None, None);
    assert_eq!(
        snapshot.title,
        "欢迎来到北影鱼昆分院，萌新12变操练欢迎来玩！"
    );
    assert_eq!(snapshot.artist, "鱼昆鱼昆 · 8人观看");
    assert_eq!(snapshot.album, "抖音直播");
    assert!(snapshot.is_live);
    assert_eq!(snapshot.live_label, "直播中 · 8人观看");
    assert_eq!(snapshot.duration_ms, 0);
    assert_eq!(snapshot.position_ms, 0);
    assert!(!snapshot.can_seek && !snapshot.can_prev && !snapshot.can_next);
    assert!(snapshot.lyrics.is_none());
    assert_eq!(snapshot.lyric_position_offset_ms, 0);
}

trait ApplyDouyinTest {
    #[allow(clippy::too_many_arguments)]
    fn apply_douyin_for_test(
        &mut self,
        snapshot: &mut MediaSnapshot,
        content: &DouyinContent,
        hints: &DouyinHints,
        now: Instant,
        has_timeline: bool,
        exact_position_ms: Option<u64>,
        sampled_position: Option<(u64, Instant)>,
    );
}

impl ApplyDouyinTest for MediaExtras {
    fn apply_douyin_for_test(
        &mut self,
        snapshot: &mut MediaSnapshot,
        content: &DouyinContent,
        hints: &DouyinHints,
        now: Instant,
        has_timeline: bool,
        exact_position_ms: Option<u64>,
        sampled_position: Option<(u64, Instant)>,
    ) {
        let position = match (exact_position_ms, sampled_position) {
            (Some(position_ms), _) => DouyinPosition::Exact(position_ms),
            (None, Some((position_ms, sampled_at))) => DouyinPosition::Sampled {
                position_ms,
                sampled_at,
            },
            (None, None) => DouyinPosition::None,
        };
        self.apply_douyin(snapshot, content, hints, now, has_timeline, position);
    }
}
