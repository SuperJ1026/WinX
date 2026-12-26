use super::*;

#[test]
fn parses_island_and_theme_commands() {
    assert_eq!(parse_command("").unwrap(), None);
    assert_eq!(parse_command("help").unwrap(), Some(Command::Help));
    assert_eq!(
        parse_command("open expanded").unwrap(),
        Some(Command::Open { expanded: true })
    );
    assert_eq!(
        parse_command("open").unwrap(),
        Some(Command::Open { expanded: false })
    );
    assert_eq!(
        parse_command("theme Light").unwrap(),
        Some(Command::Theme(Some("light".to_string())))
    );
    assert_eq!(
        parse_command("lyrics").unwrap(),
        Some(Command::Lyrics(None))
    );
    assert_eq!(
        parse_command("lyrics island").unwrap(),
        Some(Command::Lyrics(Some("island".to_string())))
    );
    assert_eq!(
        parse_command("lyrics overlay").unwrap(),
        Some(Command::Lyrics(Some("overlay".to_string())))
    );
    assert_eq!(
        parse_command("lyrics toggle").unwrap(),
        Some(Command::Lyrics(Some("toggle".to_string())))
    );
    assert_eq!(
        parse_command("fullscreen off").unwrap(),
        Some(Command::Fullscreen(Some("off".to_string())))
    );
    assert_eq!(
        parse_command("monitor display2").unwrap(),
        Some(Command::Monitor(Some("display2".to_string())))
    );
    assert_eq!(
        parse_command("offset +200").unwrap(),
        Some(Command::LyricOffset(Some("+200".to_string())))
    );
    assert_eq!(
        parse_command("douyin open").unwrap(),
        Some(Command::QuickDouyin(Some("open".to_string())))
    );
    assert_eq!(
        parse_command("douyin").unwrap(),
        Some(Command::QuickDouyin(None))
    );
    assert_eq!(
        parse_command("spectrum off").unwrap(),
        Some(Command::AudioSpectrum(Some("off".to_string())))
    );
    assert_eq!(
        parse_command("spectrum").unwrap(),
        Some(Command::AudioSpectrum(None))
    );
    assert_eq!(
        parse_command("volume").unwrap(),
        Some(Command::Volume(None))
    );
    assert_eq!(
        parse_command("volume 60").unwrap(),
        Some(Command::Volume(Some("60".to_string())))
    );
    assert_eq!(
        parse_command("vol +10").unwrap(),
        Some(Command::Volume(Some("+10".to_string())))
    );
    assert_eq!(
        parse_command("volume mute").unwrap(),
        Some(Command::Volume(Some("mute".to_string())))
    );
    assert_eq!(
        parse_command("startup on").unwrap(),
        Some(Command::AutoStart(Some("on".to_string())))
    );
    assert_eq!(
        parse_command("autostart").unwrap(),
        Some(Command::AutoStart(None))
    );
    assert_eq!(
        parse_command("avoid on").unwrap(),
        Some(Command::AutoAvoid(Some("on".to_string())))
    );
    assert_eq!(
        parse_command("avoid far").unwrap(),
        Some(Command::AutoAvoid(Some("far".to_string())))
    );
    assert_eq!(
        parse_command("avoid").unwrap(),
        Some(Command::AutoAvoid(None))
    );
    assert_eq!(parse_command("settings").unwrap(), Some(Command::Settings));
    assert_eq!(parse_command("panel").unwrap(), Some(Command::Settings));
    assert_eq!(parse_command("quit").unwrap(), Some(Command::Quit));
    assert!(parse_command("unknown-cmd").is_err());
}

#[test]
fn parses_media_and_seek_commands() {
    assert_eq!(
        parse_command("media mock").unwrap(),
        Some(Command::Media(MediaAction::Mock))
    );
    assert_eq!(
        parse_command("media real").unwrap(),
        Some(Command::Media(MediaAction::Real))
    );
    assert_eq!(
        parse_command("playpause").unwrap(),
        Some(Command::PlayPause)
    );
    assert_eq!(
        parse_command("seek 1:15").unwrap(),
        Some(Command::Seek(75_000))
    );
    assert_eq!(
        parse_command("seek 75s").unwrap(),
        Some(Command::Seek(75_000))
    );
    assert_eq!(
        parse_command("seek 75000").unwrap(),
        Some(Command::Seek(75_000))
    );
    assert!(parse_command("seek 1:75").is_err());
    assert!(parse_command("seek abc").is_err());
}

#[test]
fn parses_toast_commands_with_title_and_description() {
    assert_eq!(
        parse_command("toast success 已保存 | 3 个文件已更新").unwrap(),
        Some(Command::Toast(ToastCommand::Add {
            kind: WinxToastKind::Success,
            title: Some("已保存".to_string()),
            description: Some("3 个文件已更新".to_string()),
        }))
    );
    assert_eq!(
        parse_command("toast loading").unwrap(),
        Some(Command::Toast(ToastCommand::Add {
            kind: WinxToastKind::Loading,
            title: None,
            description: None,
        }))
    );
    assert_eq!(
        parse_command("toast progress 0.8").unwrap(),
        Some(Command::Toast(ToastCommand::Progress(0.8)))
    );
    assert_eq!(
        parse_command("toast burst 7").unwrap(),
        Some(Command::Toast(ToastCommand::Burst(7)))
    );
    assert_eq!(
        parse_command("toast dismiss console-3").unwrap(),
        Some(Command::Toast(ToastCommand::Dismiss(
            "console-3".to_string()
        )))
    );
    assert_eq!(
        parse_command("anchor tl").unwrap(),
        Some(Command::Toast(ToastCommand::Anchor(
            WinxToastAnchor::TopLeft
        )))
    );
    assert!(parse_command("toast progress abc").is_err());
}

#[test]
fn demo_items_include_action_progress_click_and_queue() {
    let items = demo_toast_items();
    assert_eq!(items.len(), 5);
    assert!(items[0].action.is_some());
    assert_eq!(items[1].progress, Some(0.42));
    assert!(items[2].click_action_id.is_some());
    assert!(items[3].duration_ms.is_some());
}
