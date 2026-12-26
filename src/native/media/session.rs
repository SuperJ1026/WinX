//! SMTC 会话筛选、媒体属性快照构建与播放命令转发。

use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession, GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus,
};

use super::adapters::kugou::cover as kugou_cover;
use super::adapters::netease;
use super::adapters::netease::elog::NeteaseHotkeyAction;
use super::adapters::qqmusic;
use super::artwork::{AppIconCache, ArtworkCache};
use super::{MediaCommand, MediaSnapshot};

pub(super) fn is_priority_music_aumid(aumid: &str) -> bool {
    kugou_cover::is_kugou_aumid(aumid)
        || netease::is_netease_aumid(aumid)
        || qqmusic::is_qqmusic_aumid(aumid)
}

/// 媒体会话排序权重：同播放状态下三大音乐平台优先，播放中优先于暂停中。
pub(super) fn media_session_rank(
    priority_platform: bool,
    status: GlobalSystemMediaTransportControlsSessionPlaybackStatus,
) -> Option<u8> {
    match status {
        GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing => {
            Some(if priority_platform { 3 } else { 2 })
        }
        GlobalSystemMediaTransportControlsSessionPlaybackStatus::Paused => {
            Some(if priority_platform { 1 } else { 0 })
        }
        _ => None,
    }
}

pub(super) fn poll_sessions(
    manager: &GlobalSystemMediaTransportControlsSessionManager,
    current_session: &mut Option<GlobalSystemMediaTransportControlsSession>,
    artwork: &mut ArtworkCache,
    app_icons: &mut AppIconCache,
) -> MediaSnapshot {
    let Ok(sessions) = manager.GetSessions() else {
        *current_session = None;
        return MediaSnapshot::default();
    };
    let count = sessions.Size().unwrap_or(0);
    let mut candidates = Vec::new();

    for index in 0..count {
        let Ok(session) = sessions.GetAt(index) else {
            continue;
        };
        let status = session
            .GetPlaybackInfo()
            .ok()
            .and_then(|info| info.PlaybackStatus().ok())
            .unwrap_or(GlobalSystemMediaTransportControlsSessionPlaybackStatus::Closed);
        let priority_platform = session
            .SourceAppUserModelId()
            .ok()
            .map(|id| is_priority_music_aumid(&id.to_string_lossy()))
            .unwrap_or(false);
        if let Some(rank) = media_session_rank(priority_platform, status) {
            candidates.push((rank, session));
        }
    }
    // 稳定排序：同权重会话保持系统返回顺序；三大音乐平台始终排在其它媒体之前。
    candidates.sort_by_key(|left| std::cmp::Reverse(left.0));

    for (_, session) in candidates {
        if let Some(snapshot) = snapshot_from_session(&session, artwork, app_icons) {
            *current_session = Some(session);
            return snapshot;
        }
    }

    *current_session = None;
    MediaSnapshot::default()
}

fn snapshot_from_session(
    session: &GlobalSystemMediaTransportControlsSession,
    artwork: &mut ArtworkCache,
    app_icons: &mut AppIconCache,
) -> Option<MediaSnapshot> {
    let info = session.GetPlaybackInfo().ok()?;
    let status = info.PlaybackStatus().ok()?;
    let playing = status == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing;
    let paused = status == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Paused;
    if !playing && !paused {
        return None;
    }

    let properties = session.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
    let title = properties
        .Title()
        .map(|value| value.to_string_lossy().trim().to_string())
        .unwrap_or_default();
    if title.is_empty() {
        return None;
    }
    let album_artist = properties
        .AlbumArtist()
        .map(|value| value.to_string_lossy().trim().to_string())
        .unwrap_or_default();
    let mut artist = properties
        .Artist()
        .map(|value| value.to_string_lossy().trim().to_string())
        .unwrap_or_default();
    if artist.is_empty() {
        artist = album_artist.clone();
    }
    let album = properties
        .AlbumTitle()
        .map(|value| value.to_string_lossy().trim().to_string())
        .unwrap_or_default();

    let (mut position_ms, mut duration_ms) = (0u64, 0u64);
    if let Ok(timeline) = session.GetTimelineProperties() {
        let start = timeline.StartTime().map(|time| time.Duration).unwrap_or(0);
        let end = timeline.EndTime().map(|time| time.Duration).unwrap_or(0);
        let position = timeline.Position().map(|time| time.Duration).unwrap_or(0);
        duration_ms = ((end - start).max(0) / 10_000) as u64;
        position_ms = ((position - start).max(0) / 10_000) as u64;
        if duration_ms > 0 {
            position_ms = position_ms.min(duration_ms);
        }
    }

    let controls = info.Controls().ok();
    let can_prev = controls
        .as_ref()
        .and_then(|controls| controls.IsPreviousEnabled().ok())
        .unwrap_or(true);
    let can_next = controls
        .as_ref()
        .and_then(|controls| controls.IsNextEnabled().ok())
        .unwrap_or(true);
    let can_seek = controls
        .as_ref()
        .and_then(|controls| controls.IsPlaybackPositionEnabled().ok())
        .unwrap_or(false);

    let source_aumid = session
        .SourceAppUserModelId()
        .ok()
        .map(|value| value.to_string_lossy().trim().to_string())
        .filter(|value| !value.is_empty());
    let track_key = format!("{title}\0{artist}\0{album}\0{album_artist}");
    let (artwork, artwork_accent) = artwork.resolve(&properties, &track_key);
    let (source_icon, icon_accent) = if artwork.is_none() {
        app_icons.resolve(source_aumid.as_deref())
    } else {
        (None, None)
    };
    let accent = artwork_accent.or(icon_accent);

    Some(MediaSnapshot {
        active: true,
        title,
        artist,
        album,
        album_artist,
        playing,
        position_ms,
        duration_ms,
        can_prev,
        can_next,
        can_seek,
        artwork,
        lyrics: None,
        accent,
        source_icon,
        volume_available: false,
        volume_percent: 0,
        volume_muted: false,
        lyric_position_offset_ms: 0,
        is_live: false,
        live_label: String::new(),
    })
}

pub(super) fn netease_hotkey_action(
    command: MediaCommand,
    playing: bool,
) -> Option<NeteaseHotkeyAction> {
    match command {
        MediaCommand::Previous => Some(NeteaseHotkeyAction::Prev),
        MediaCommand::Toggle => Some(NeteaseHotkeyAction::PlayPause),
        MediaCommand::Play => (!playing).then_some(NeteaseHotkeyAction::PlayPause),
        MediaCommand::Pause => playing.then_some(NeteaseHotkeyAction::PlayPause),
        MediaCommand::Next => Some(NeteaseHotkeyAction::Next),
        MediaCommand::Seek(_)
        | MediaCommand::SetVolume(_)
        | MediaCommand::VolumeStep(_)
        | MediaCommand::ToggleMute => None,
    }
}

pub(super) fn apply_command(
    session: &GlobalSystemMediaTransportControlsSession,
    command: MediaCommand,
) {
    let result = match command {
        MediaCommand::Previous => session
            .TrySkipPreviousAsync()
            .and_then(|operation| operation.join().map(|_| ())),
        MediaCommand::Toggle => session
            .TryTogglePlayPauseAsync()
            .and_then(|operation| operation.join().map(|_| ())),
        MediaCommand::Play => session
            .TryPlayAsync()
            .and_then(|operation| operation.join().map(|_| ())),
        MediaCommand::Pause => session
            .TryPauseAsync()
            .and_then(|operation| operation.join().map(|_| ())),
        MediaCommand::Next => session
            .TrySkipNextAsync()
            .and_then(|operation| operation.join().map(|_| ())),
        MediaCommand::Seek(position_ms) => session
            .TryChangePlaybackPositionAsync(position_ms as i64 * 10_000)
            .and_then(|operation| operation.join().map(|_| ())),
        MediaCommand::SetVolume(_) | MediaCommand::VolumeStep(_) | MediaCommand::ToggleMute => {
            return;
        }
    };
    let _ = result;
}
