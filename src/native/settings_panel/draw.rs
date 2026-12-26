//! 设置面板的 Direct2D 绘制实现（卡片、分组、开关、分段按钮与对话框控件）。

use super::*;

fn error_color(light: bool) -> Color {
    if light {
        Color::rgb(0xDC2626)
    } else {
        Color::rgb(0xF87171)
    }
}

pub(super) fn draw_panel(gfx: &Gfx, view: &PanelView<'_>) {
    let light = view.light;
    let palette = theme::palette(light);
    let accent = palette.lyric;

    gfx.draw_soft_shadow(CARD, 24.0, 28.0, 9.0, 0.32 * palette.shadow_scale);
    gfx.fill_surface_round_rect_tone(CARD, 24.0, 0.965, palette.surface());
    gfx.stroke_round_rect(CARD.inset(0.5, 0.5), 23.5, palette.overlay(0.13), 1.0);
    gfx.stroke_round_rect(CARD.inset(1.3, 1.3), 22.7, palette.overlay(0.04), 1.0);

    // 头部：品牌块 + 标题 + 关闭按钮。
    let logo = Rect::new(36.0, 28.0, 38.0, 38.0);
    gfx.glow_tinted(
        logo.x + logo.w * 0.5,
        logo.y + logo.h * 0.5,
        30.0,
        24.0,
        Color::rgb(0xC8812D),
        if light { 0.22 } else { 0.42 },
    );
    gfx.fill_accent_round_rect(logo, 13.0, 1.0);
    draw_icon(
        gfx,
        Icon::Sparkle,
        logo.inset(8.0, 8.0),
        Color::rgb(0xFFFFFF),
    );

    gfx.text(
        "WinX 设置",
        Font::TitleLarge,
        Rect::new(86.0, 25.0, 260.0, 24.0),
        palette.text_primary,
        TextAlign::Left,
        VAlign::Center,
    );
    gfx.text(
        concat!(
            "Windows 灵动岛 · 原生设置面板 · v",
            env!("CARGO_PKG_VERSION")
        ),
        Font::Caption,
        Rect::new(86.0, 47.0, 370.0, 16.0),
        palette.text_secondary,
        TextAlign::Left,
        VAlign::Center,
    );

    if view.hover == Some(PanelHit::Close) || view.pressed == Some(PanelHit::Close) {
        gfx.fill_round_rect(CLOSE_RECT, 8.0, palette.overlay(0.08));
    }
    let close_inset = CLOSE_RECT.inset(8.5, 8.5);
    gfx.line(
        close_inset.x,
        close_inset.y,
        close_inset.right(),
        close_inset.bottom(),
        palette.icon,
        1.7,
    );
    gfx.line(
        close_inset.right(),
        close_inset.y,
        close_inset.x,
        close_inset.bottom(),
        palette.icon,
        1.7,
    );

    gfx.line(36.0, 74.0, 464.0, 74.0, palette.overlay(0.08), 1.0);

    // 歌词显示位置。
    draw_section_label(
        gfx,
        palette,
        Rect::new(36.0, 80.0, 200.0, 20.0),
        Rect::new(36.0, 100.0, 200.0, 16.0),
        "歌词显示位置",
        "灵动岛内或独立歌词胶囊",
    );
    gfx.fill_round_rect(
        Rect::new(264.0, 80.0, 200.0, 34.0),
        11.0,
        palette.overlay(0.06),
    );
    gfx.stroke_round_rect(
        Rect::new(264.5, 80.5, 199.0, 33.0),
        10.5,
        palette.overlay(0.07),
        1.0,
    );
    draw_segment(
        gfx,
        palette,
        LYRICS_ISLAND_RECT,
        "灵动岛内",
        view.lyrics == LyricsDisplayMode::Island,
        view.hover == Some(PanelHit::LyricsIsland),
        view.pressed == Some(PanelHit::LyricsIsland),
    );
    draw_segment(
        gfx,
        palette,
        LYRICS_OVERLAY_RECT,
        "独立歌词胶囊",
        view.lyrics == LyricsDisplayMode::Overlay,
        view.hover == Some(PanelHit::LyricsOverlay),
        view.pressed == Some(PanelHit::LyricsOverlay),
    );

    // 全屏自动隐藏。
    draw_section_label(
        gfx,
        palette,
        Rect::new(36.0, 128.0, 260.0, 20.0),
        Rect::new(36.0, 148.0, 320.0, 16.0),
        "全屏时自动隐藏",
        "全屏应用、游戏或演示时自动避让",
    );
    let switch_track = Rect::new(414.0, 132.0, 42.0, 24.0);
    if view.hover == Some(PanelHit::Fullscreen) || view.pressed == Some(PanelHit::Fullscreen) {
        gfx.fill_round_rect(FULLSCREEN_SWITCH_RECT, 14.0, palette.overlay(0.05));
    }
    if view.hide_on_fullscreen {
        gfx.fill_accent_round_rect(switch_track, 12.0, 1.0);
    } else {
        gfx.fill_round_rect(switch_track, 12.0, palette.overlay(0.14));
        gfx.stroke_round_rect(
            switch_track.inset(0.5, 0.5),
            11.5,
            palette.overlay(0.10),
            1.0,
        );
    }
    let knob_x = if view.hide_on_fullscreen {
        switch_track.x + switch_track.w - 21.0
    } else {
        switch_track.x + 3.0
    };
    let knob = Rect::new(knob_x, switch_track.y + 3.0, 18.0, 18.0);
    gfx.fill_round_rect(knob, 9.0, Color::rgb(0xFFFFFF));
    gfx.stroke_round_rect(knob, 9.0, Color::rgba(0x000000, 0.10), 0.8);

    gfx.line(36.0, 172.0, 464.0, 172.0, palette.overlay(0.07), 1.0);

    // 真实音频频谱（默认开启）：展开媒体面板右侧与歌词胶囊内显示跳动频谱。
    draw_section_label(
        gfx,
        palette,
        Rect::new(36.0, 182.0, 260.0, 20.0),
        Rect::new(36.0, 202.0, 360.0, 16.0),
        "音频频谱",
        "展开媒体面板和歌词胶囊右侧显示真实跳动频谱（默认开启）",
    );
    let spectrum_track = Rect::new(414.0, 186.0, 42.0, 24.0);
    if view.hover == Some(PanelHit::AudioSpectrum) || view.pressed == Some(PanelHit::AudioSpectrum)
    {
        gfx.fill_round_rect(AUDIO_SPECTRUM_SWITCH_RECT, 14.0, palette.overlay(0.05));
    }
    if view.show_audio_spectrum {
        gfx.fill_accent_round_rect(spectrum_track, 12.0, 1.0);
    } else {
        gfx.fill_round_rect(spectrum_track, 12.0, palette.overlay(0.14));
        gfx.stroke_round_rect(
            spectrum_track.inset(0.5, 0.5),
            11.5,
            palette.overlay(0.10),
            1.0,
        );
    }
    let spectrum_knob_x = if view.show_audio_spectrum {
        spectrum_track.x + spectrum_track.w - 21.0
    } else {
        spectrum_track.x + 3.0
    };
    let spectrum_knob = Rect::new(spectrum_knob_x, spectrum_track.y + 3.0, 18.0, 18.0);
    gfx.fill_round_rect(spectrum_knob, 9.0, Color::rgb(0xFFFFFF));
    gfx.stroke_round_rect(spectrum_knob, 9.0, Color::rgba(0x000000, 0.10), 0.8);

    gfx.line(36.0, 226.0, 464.0, 226.0, palette.overlay(0.07), 1.0);

    // 主题模式（跟随系统 / 浅色 / 深色）。
    draw_section_label(
        gfx,
        palette,
        Rect::new(36.0, 234.0, 200.0, 20.0),
        Rect::new(36.0, 252.0, 226.0, 16.0),
        "主题模式",
        "跟随系统或固定浅色 / 深色主题",
    );
    gfx.fill_round_rect(
        Rect::new(264.0, 232.0, 200.0, 34.0),
        11.0,
        palette.overlay(0.06),
    );
    gfx.stroke_round_rect(
        Rect::new(264.5, 232.5, 199.0, 33.0),
        10.5,
        palette.overlay(0.07),
        1.0,
    );
    for (rect, mode, label) in [
        (THEME_SYSTEM_RECT, ThemeChoice::System, "系统"),
        (THEME_LIGHT_RECT, ThemeChoice::Light, "浅色"),
        (THEME_DARK_RECT, ThemeChoice::Dark, "深色"),
    ] {
        draw_segment(
            gfx,
            palette,
            rect,
            label,
            view.theme_mode == mode,
            view.hover == Some(PanelHit::Theme(mode)),
            view.pressed == Some(PanelHit::Theme(mode)),
        );
    }

    gfx.line(36.0, 274.0, 464.0, 274.0, palette.overlay(0.07), 1.0);

    // 开机自动启动。
    draw_section_label(
        gfx,
        palette,
        Rect::new(36.0, 282.0, 260.0, 20.0),
        Rect::new(36.0, 300.0, 360.0, 16.0),
        "开机自动启动",
        "登录 Windows 后自动启动 WinX（当前用户启动项）",
    );
    let auto_start_track = Rect::new(414.0, 286.0, 42.0, 24.0);
    if view.hover == Some(PanelHit::AutoStart) || view.pressed == Some(PanelHit::AutoStart) {
        gfx.fill_round_rect(AUTO_START_SWITCH_RECT, 14.0, palette.overlay(0.05));
    }
    if view.auto_start {
        gfx.fill_accent_round_rect(auto_start_track, 12.0, 1.0);
    } else {
        gfx.fill_round_rect(auto_start_track, 12.0, palette.overlay(0.14));
        gfx.stroke_round_rect(
            auto_start_track.inset(0.5, 0.5),
            11.5,
            palette.overlay(0.10),
            1.0,
        );
    }
    let auto_start_knob_x = if view.auto_start {
        auto_start_track.x + auto_start_track.w - 21.0
    } else {
        auto_start_track.x + 3.0
    };
    let auto_start_knob = Rect::new(auto_start_knob_x, auto_start_track.y + 3.0, 18.0, 18.0);
    gfx.fill_round_rect(auto_start_knob, 9.0, Color::rgb(0xFFFFFF));
    gfx.stroke_round_rect(auto_start_knob, 9.0, Color::rgba(0x000000, 0.10), 0.8);

    gfx.line(36.0, 326.0, 464.0, 326.0, palette.overlay(0.07), 1.0);

    // 鼠标自动避让：靠近向上收缩保留极小边界；灵敏度可选近/中/远触发距离。
    draw_section_label(
        gfx,
        palette,
        Rect::new(36.0, 334.0, 196.0, 20.0),
        Rect::new(36.0, 352.0, 196.0, 16.0),
        "鼠标自动避让",
        "靠近上收 · 边界上推唤出",
    );
    gfx.fill_round_rect(
        Rect::new(236.0, 332.0, 158.0, 34.0),
        11.0,
        palette.overlay(0.06),
    );
    gfx.stroke_round_rect(
        Rect::new(236.5, 332.5, 157.0, 33.0),
        10.5,
        palette.overlay(0.07),
        1.0,
    );
    for (rect, sensitivity, label) in [
        (AVOID_NEAR_RECT, AvoidSensitivity::Near, "近"),
        (AVOID_STANDARD_RECT, AvoidSensitivity::Standard, "中"),
        (AVOID_FAR_RECT, AvoidSensitivity::Far, "远"),
    ] {
        draw_segment(
            gfx,
            palette,
            rect,
            label,
            view.avoid_sensitivity == sensitivity,
            view.hover == Some(PanelHit::AvoidSensitivity(sensitivity)),
            view.pressed == Some(PanelHit::AvoidSensitivity(sensitivity)),
        );
    }
    let auto_avoid_track = Rect::new(414.0, 336.0, 42.0, 24.0);
    if view.hover == Some(PanelHit::AutoAvoid) || view.pressed == Some(PanelHit::AutoAvoid) {
        gfx.fill_round_rect(AUTO_AVOID_SWITCH_RECT, 14.0, palette.overlay(0.05));
    }
    if view.auto_avoid {
        gfx.fill_accent_round_rect(auto_avoid_track, 12.0, 1.0);
    } else {
        gfx.fill_round_rect(auto_avoid_track, 12.0, palette.overlay(0.14));
        gfx.stroke_round_rect(
            auto_avoid_track.inset(0.5, 0.5),
            11.5,
            palette.overlay(0.10),
            1.0,
        );
    }
    let auto_avoid_knob_x = if view.auto_avoid {
        auto_avoid_track.x + auto_avoid_track.w - 21.0
    } else {
        auto_avoid_track.x + 3.0
    };
    let auto_avoid_knob = Rect::new(auto_avoid_knob_x, auto_avoid_track.y + 3.0, 18.0, 18.0);
    gfx.fill_round_rect(auto_avoid_knob, 9.0, Color::rgb(0xFFFFFF));
    gfx.stroke_round_rect(auto_avoid_knob, 9.0, Color::rgba(0x000000, 0.10), 0.8);

    gfx.line(36.0, 376.0, 464.0, 376.0, palette.overlay(0.07), 1.0);

    // 停靠显示器。
    draw_section_label(
        gfx,
        palette,
        Rect::new(36.0, 384.0, 240.0, 20.0),
        Rect::new(36.0, 404.0, 360.0, 16.0),
        "停靠显示器",
        "多屏时固定停靠，或跟随鼠标所在屏幕",
    );
    for choice in MONITOR_OPTIONS {
        let rect = monitor_rect(choice);
        draw_chip(
            gfx,
            palette,
            rect,
            monitor_label(choice),
            view.monitor == choice,
            view.hover == Some(PanelHit::Monitor(choice)),
            view.pressed == Some(PanelHit::Monitor(choice)),
        );
    }

    gfx.line(36.0, 462.0, 464.0, 462.0, palette.overlay(0.07), 1.0);

    // 歌词偏移校准。
    gfx.text(
        "歌词偏移校准",
        Font::Emphasis,
        Rect::new(36.0, 472.0, 200.0, 20.0),
        palette.text_primary,
        TextAlign::Left,
        VAlign::Center,
    );
    draw_right_text(
        gfx,
        &format_offset(view.lyric_offset_ms),
        Font::Emphasis,
        Rect::new(300.0, 472.0, 164.0, 20.0),
        accent,
    );

    draw_small_button(
        gfx,
        palette,
        OFFSET_MINUS_RECT,
        "−50",
        view.hover == Some(PanelHit::OffsetMinus),
        view.pressed == Some(PanelHit::OffsetMinus),
    );
    draw_small_button(
        gfx,
        palette,
        OFFSET_PLUS_RECT,
        "+50",
        view.hover == Some(PanelHit::OffsetPlus),
        view.pressed == Some(PanelHit::OffsetPlus),
    );
    draw_small_button(
        gfx,
        palette,
        OFFSET_RESET_RECT,
        "重置",
        view.hover == Some(PanelHit::OffsetReset),
        view.pressed == Some(PanelHit::OffsetReset),
    );

    let track = Rect::new(OFFSET_TRACK_X, OFFSET_TRACK_Y - 2.0, OFFSET_TRACK_W, 4.0);
    gfx.fill_round_rect(track, 2.0, palette.overlay(0.14));
    let center_x = OFFSET_TRACK_X + OFFSET_TRACK_W * 0.5;
    let thumb_x = OFFSET_TRACK_X + offset_ratio(view.lyric_offset_ms) * OFFSET_TRACK_W;
    let active_left = thumb_x.min(center_x);
    let active_right = thumb_x.max(center_x);
    if active_right - active_left > 1.0 {
        gfx.fill_accent_round_rect(
            Rect::new(active_left, track.y, active_right - active_left, track.h),
            2.0,
            0.95,
        );
    }
    gfx.line(
        center_x,
        OFFSET_TRACK_Y - 5.0,
        center_x,
        OFFSET_TRACK_Y + 5.0,
        palette.overlay(0.22),
        1.0,
    );
    let thumb = Rect::new(thumb_x - 7.5, OFFSET_TRACK_Y - 7.5, 15.0, 15.0);
    gfx.draw_soft_shadow(thumb, 7.5, 4.0, 1.5, 0.20 * palette.shadow_scale);
    gfx.fill_round_rect(thumb, 7.5, Color::rgb(0xFFFFFF));
    gfx.stroke_round_rect(thumb, 7.5, accent, 1.6);

    gfx.text(
        "范围 -5000 ~ +5000 ms · 正值歌词提前，负值延后",
        Font::Caption,
        Rect::new(36.0, 540.0, 428.0, 16.0),
        palette.text_secondary,
        TextAlign::Left,
        VAlign::Center,
    );

    gfx.line(36.0, 564.0, 464.0, 564.0, palette.overlay(0.07), 1.0);

    // 快捷刷抖音（可选功能，默认关闭）。
    draw_section_label(
        gfx,
        palette,
        Rect::new(36.0, 572.0, 260.0, 20.0),
        Rect::new(36.0, 592.0, 360.0, 16.0),
        "快捷刷抖音",
        "可选功能，默认关闭；开启后快速打开应用内抖音窗口",
    );
    let quick_track = Rect::new(414.0, 576.0, 42.0, 24.0);
    if view.hover == Some(PanelHit::QuickDouyin) || view.pressed == Some(PanelHit::QuickDouyin) {
        gfx.fill_round_rect(QUICK_DOUYIN_SWITCH_RECT, 14.0, palette.overlay(0.05));
    }
    if view.quick_douyin {
        gfx.fill_accent_round_rect(quick_track, 12.0, 1.0);
    } else {
        gfx.fill_round_rect(quick_track, 12.0, palette.overlay(0.14));
        gfx.stroke_round_rect(
            quick_track.inset(0.5, 0.5),
            11.5,
            palette.overlay(0.10),
            1.0,
        );
    }
    let quick_knob_x = if view.quick_douyin {
        quick_track.x + quick_track.w - 21.0
    } else {
        quick_track.x + 3.0
    };
    let quick_knob = Rect::new(quick_knob_x, quick_track.y + 3.0, 18.0, 18.0);
    gfx.fill_round_rect(quick_knob, 9.0, Color::rgb(0xFFFFFF));
    gfx.stroke_round_rect(quick_knob, 9.0, Color::rgba(0x000000, 0.10), 0.8);

    gfx.line(36.0, 614.0, 464.0, 614.0, palette.overlay(0.07), 1.0);

    if let Some(error) = view.save_error {
        gfx.text(
            &format!("设置保存失败：{error}"),
            Font::Caption,
            Rect::new(36.0, 626.0, 428.0, 16.0),
            error_color(light),
            TextAlign::Left,
            VAlign::Center,
        );
    } else {
        gfx.fill_round_rect(Rect::new(36.0, 625.0, 6.0, 6.0), 3.0, accent);
        gfx.text(
            "显隐：Ctrl+Alt+Q · 右键打开设置",
            Font::Caption,
            Rect::new(48.0, 620.0, 416.0, 14.0),
            palette.text_secondary,
            TextAlign::Left,
            VAlign::Center,
        );
        gfx.fill_round_rect(Rect::new(36.0, 641.0, 6.0, 6.0), 3.0, accent);
        gfx.text(
            "媒体源优先：酷狗 / 网易云音乐 / QQ 音乐 高于其它媒体",
            Font::Caption,
            Rect::new(48.0, 636.0, 416.0, 14.0),
            palette.text_secondary,
            TextAlign::Left,
            VAlign::Center,
        );
    }

    // 底部按钮：按灵动岛当前显隐状态切换文案与动作。
    let primary_hover = view.hover == Some(PanelHit::ToggleIsland);
    let toggle_label = if view.island_visible {
        "隐藏灵动岛"
    } else {
        "显示灵动岛"
    };
    draw_primary_button(
        gfx,
        TOGGLE_ISLAND_RECT,
        toggle_label,
        primary_hover,
        view.pressed == Some(PanelHit::ToggleIsland),
    );
    draw_secondary_button(
        gfx,
        palette,
        CLOSE_PANEL_RECT,
        "关闭面板",
        view.hover == Some(PanelHit::ClosePanel),
        view.pressed == Some(PanelHit::ClosePanel),
    );
    if view.show_exit {
        draw_danger_button(
            gfx,
            palette,
            EXIT_RECT,
            "退出 WinX",
            view.hover == Some(PanelHit::Exit),
            view.pressed == Some(PanelHit::Exit),
        );
    }
    if view.quick_douyin {
        draw_secondary_button(
            gfx,
            palette,
            OPEN_DOUYIN_RECT,
            "刷抖音",
            view.hover == Some(PanelHit::OpenDouyin),
            view.pressed == Some(PanelHit::OpenDouyin),
        );
    } else if view.preview_mode && !view.show_exit {
        draw_right_text(
            gfx,
            "WinX",
            Font::Caption,
            Rect::new(360.0, 678.0, 104.0, 20.0),
            palette.text_secondary,
        );
    }
}

fn draw_right_text(gfx: &Gfx, text: &str, font: Font, rect: Rect, color: Color) {
    let width = gfx.text_width(text, font);
    gfx.text(
        text,
        font,
        Rect::new(rect.right() - width, rect.y, width.max(1.0), rect.h),
        color,
        TextAlign::Left,
        VAlign::Center,
    );
}

fn draw_section_label(
    gfx: &Gfx,
    palette: theme::Palette,
    label_rect: Rect,
    hint_rect: Rect,
    label: &str,
    hint: &str,
) {
    gfx.text(
        label,
        Font::Emphasis,
        label_rect,
        palette.text_primary,
        TextAlign::Left,
        VAlign::Center,
    );
    gfx.text(
        hint,
        Font::Caption,
        hint_rect,
        palette.text_secondary,
        TextAlign::Left,
        VAlign::Center,
    );
}

fn draw_segment(
    gfx: &Gfx,
    palette: theme::Palette,
    rect: Rect,
    label: &str,
    selected: bool,
    hovered: bool,
    pressed: bool,
) {
    if selected {
        gfx.fill_accent_round_rect(rect, 8.0, if pressed { 0.82 } else { 0.96 });
    } else if hovered || pressed {
        gfx.fill_round_rect(
            rect,
            8.0,
            palette.overlay(if pressed { 0.11 } else { 0.06 }),
        );
    }
    let text_color = if selected {
        Color::rgb(0xFFFFFF)
    } else if hovered {
        palette.text_primary
    } else {
        palette.text_secondary
    };
    gfx.text(
        label,
        Font::Label,
        rect,
        text_color,
        TextAlign::Center,
        VAlign::Center,
    );
}

fn draw_chip(
    gfx: &Gfx,
    palette: theme::Palette,
    rect: Rect,
    label: &str,
    selected: bool,
    hovered: bool,
    pressed: bool,
) {
    if selected {
        gfx.fill_accent_round_rect(rect, 9.0, if pressed { 0.82 } else { 0.96 });
    } else {
        gfx.fill_round_rect(
            rect,
            9.0,
            palette.overlay(if pressed {
                0.12
            } else if hovered {
                0.075
            } else {
                0.045
            }),
        );
        gfx.stroke_round_rect(rect.inset(0.5, 0.5), 8.5, palette.overlay(0.07), 1.0);
    }
    let text_color = if selected {
        Color::rgb(0xFFFFFF)
    } else if hovered {
        palette.text_primary
    } else {
        palette.text_secondary
    };
    gfx.text(
        label,
        Font::Label,
        rect,
        text_color,
        TextAlign::Center,
        VAlign::Center,
    );
}

fn draw_small_button(
    gfx: &Gfx,
    palette: theme::Palette,
    rect: Rect,
    label: &str,
    hovered: bool,
    pressed: bool,
) {
    gfx.fill_round_rect(
        rect,
        9.0,
        palette.overlay(if pressed {
            0.13
        } else if hovered {
            0.09
        } else {
            0.06
        }),
    );
    gfx.stroke_round_rect(rect.inset(0.5, 0.5), 8.5, palette.overlay(0.07), 1.0);
    gfx.text(
        label,
        Font::Label,
        rect,
        palette.text_primary,
        TextAlign::Center,
        VAlign::Center,
    );
}

fn draw_primary_button(gfx: &Gfx, rect: Rect, label: &str, hovered: bool, pressed: bool) {
    let opacity = if pressed {
        0.82
    } else if hovered {
        1.0
    } else {
        0.94
    };
    gfx.fill_accent_round_rect(rect, 11.0, opacity);
    gfx.text(
        label,
        Font::Label,
        rect,
        Color::rgb(0xFFFFFF),
        TextAlign::Center,
        VAlign::Center,
    );
}

fn draw_secondary_button(
    gfx: &Gfx,
    palette: theme::Palette,
    rect: Rect,
    label: &str,
    hovered: bool,
    pressed: bool,
) {
    gfx.fill_round_rect(
        rect,
        11.0,
        palette.overlay(if pressed {
            0.12
        } else if hovered {
            0.08
        } else {
            0.055
        }),
    );
    gfx.stroke_round_rect(
        rect.inset(0.5, 0.5),
        10.5,
        palette.overlay(if hovered { 0.14 } else { 0.09 }),
        1.0,
    );
    gfx.text(
        label,
        Font::Label,
        rect,
        palette.text_primary,
        TextAlign::Center,
        VAlign::Center,
    );
}

fn draw_danger_button(
    gfx: &Gfx,
    palette: theme::Palette,
    rect: Rect,
    label: &str,
    hovered: bool,
    pressed: bool,
) {
    gfx.fill_round_rect(
        rect,
        11.0,
        palette.overlay(if pressed {
            0.12
        } else if hovered {
            0.075
        } else {
            0.045
        }),
    );
    gfx.stroke_round_rect(
        rect.inset(0.5, 0.5),
        10.5,
        error_color(palette.light).with_alpha(if hovered { 0.45 } else { 0.22 }),
        1.0,
    );
    gfx.text(
        label,
        Font::Label,
        rect,
        error_color(palette.light),
        TextAlign::Center,
        VAlign::Center,
    );
}
