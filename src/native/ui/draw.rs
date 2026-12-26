//! UiState 的 Direct2D 绘制实现（收起/展开、媒体面板、音量行、歌词与频谱）。

use super::*;

impl UiState {
    pub fn draw(&self, g: &Gfx) {
        let appear_value = self.appear.value.clamp(0.0, 1.2);
        let appear_alpha = smoothstep(0.0, 0.55, appear_value).min(1.0);
        if appear_alpha <= 0.001 {
            return;
        }

        let (_, base_h) = self.window_size();
        let (visual_w, visual_h) = self.visual_size();
        let width_progress = self.expansion_width_progress();
        let height_progress = ((base_h - COLLAPSED_H) / (EXPANDED_H - COLLAPSED_H)).clamp(0.0, 1.0);
        let radius_progress = smoothstep(0.0, 1.0, self.expand_h.value.clamp(0.0, 1.0));
        let radius = (COLLAPSED_H * 0.5 + (EXPANDED_RADIUS - COLLAPSED_H * 0.5) * radius_progress)
            .min(visual_h * 0.5)
            .max(0.0);

        // 顶部贴屏，不可见时从屏幕顶边后方滑入并带轻微回弹；自动避让时继续向上收缩。
        let avoid = self.avoid.value.clamp(0.0, 1.0);
        let avoid_shift = avoid * (COLLAPSED_H - AVOID_SLIVER_H);
        let ox = (CANVAS_W - visual_w) * 0.5;
        let oy = -(1.0 - appear_value) * (visual_h + 30.0) - avoid_shift;

        g.set_transform(1.0, 1.0, ox, oy);
        self.draw_shadow(
            g,
            visual_w,
            visual_h,
            radius,
            appear_alpha * (1.0 - 0.72 * avoid),
        );
        self.draw_body(g, visual_w, visual_h, radius, appear_alpha);
        g.push_clip(Rect::new(0.0, 0.0, visual_w, visual_h));

        let cx = visual_w * 0.5;
        let cy = visual_h * 0.5;
        let collapsed_alpha = (1.0 - smoothstep(0.0, 0.45, width_progress)) * appear_alpha;
        let expanded_progress =
            smoothstep(0.30, 0.95, width_progress) * smoothstep(0.20, 0.92, height_progress);
        let expanded_alpha = expanded_progress * appear_alpha;
        let media_p = self.media_presence.value.clamp(0.0, 1.0);

        if collapsed_alpha > 0.002 {
            let press = self.press_spring.value.clamp(0.0, 1.0);
            let scale = 1.0 - 0.10 * width_progress - 0.05 * press;
            g.set_transform(
                scale,
                scale,
                ox + cx * (1.0 - scale),
                oy + cy * (1.0 - scale),
            );
            if media_p < 0.999 {
                self.draw_collapsed_clock(g, cx, cy, collapsed_alpha * (1.0 - media_p));
            }
            if media_p > 0.001 {
                self.draw_collapsed_media(g, cx, cy, collapsed_alpha * media_p);
            }
            g.reset_transform();
        }
        if expanded_alpha > 0.002 {
            let eased = ease_out_cubic(expanded_progress);
            let scale = 0.92 + 0.08 * eased;
            g.set_transform(
                scale,
                scale,
                ox + cx * (1.0 - scale),
                oy + cy * (1.0 - scale),
            );
            if media_p < 0.999 {
                self.draw_expanded_clock(
                    g,
                    visual_w,
                    visual_h,
                    expanded_alpha * (1.0 - media_p),
                    eased,
                );
            }
            if media_p > 0.001 {
                self.draw_expanded_media(g, visual_w, visual_h, expanded_alpha * media_p, eased);
            }
            g.reset_transform();
        }

        g.pop_clip();
        g.reset_transform();

        // 避让态在贴顶极小边界中央绘制一条主题色短条，提示可继续上移唤出或点击展开。
        if !self.expanded && avoid > 0.02 {
            let reveal = smoothstep(0.12, 0.88, avoid);
            let bar_w = AVOID_HANDLE_W * (0.72 + 0.28 * reveal);
            let bar = Rect::new(CANVAS_W * 0.5 - bar_w * 0.5, 2.1, bar_w, 2.8);
            self.fill_accent_rect(g, bar, bar.h * 0.5, appear_alpha * reveal * 0.92);
        }
    }

    fn draw_shadow(&self, g: &Gfx, width: f32, height: f32, radius: f32, alpha: f32) {
        let p = self.palette();
        g.draw_soft_shadow(
            Rect::new(0.0, 0.0, width, height),
            radius,
            26.0,
            5.0,
            0.34 * p.shadow_scale * alpha,
        );
    }

    fn draw_body(&self, g: &Gfx, width: f32, height: f32, radius: f32, alpha: f32) {
        let p = self.palette();
        // 主体向上延伸超过画布顶边，顶部圆角被自然裁掉，形成贴顶胶囊。
        let body = Rect::new(0.0, -radius - 4.0, width, height + radius + 4.0);
        g.fill_surface_round_rect_tone(body, radius, alpha, p.surface());
        let hover = self.hover_spring.value.clamp(0.0, 1.0);
        let rim_alpha = (0.13 + 0.06 * hover) * alpha;
        g.stroke_round_rect(
            body.inset(0.5, 0.5),
            (radius - 0.5).max(0.0),
            p.overlay(rim_alpha),
            1.0,
        );
        g.stroke_round_rect(
            body.inset(1.4, 1.4),
            (radius - 1.4).max(0.0),
            p.overlay(0.045 * alpha),
            1.0,
        );
    }

    fn draw_collapsed_clock(&self, g: &Gfx, cx: f32, cy: f32, alpha: f32) {
        let hover = self.hover_spring.value.clamp(0.0, 1.0);
        let p = self.palette();

        g.glow(
            cx - 21.0,
            cy,
            25.0,
            16.0,
            GlowKind::Warm,
            0.34 * p.glow_scale * alpha * (0.72 + 0.28 * hover),
        );

        let orb = Rect::new(cx - 29.0, cy - 8.0, 16.0, 16.0);
        g.fill_accent_round_rect(orb, 8.0, alpha);
        draw_icon(
            g,
            Icon::Sparkle,
            Rect::new(orb.x + 3.0, orb.y + 3.0, 10.0, 10.0),
            Color::rgb(0xFFFFFF).with_alpha(alpha),
        );

        let time_color = p.hover_text(p.text_primary, hover).with_alpha(alpha);
        g.text(
            &self.clock.time,
            Font::Subtitle,
            Rect::new(cx - 7.0, cy - 10.0, 52.0, 20.0),
            time_color,
            TextAlign::Left,
            VAlign::Center,
        );
    }

    fn draw_collapsed_media(&self, g: &Gfx, cx: f32, cy: f32, alpha: f32) {
        let hover = self.hover_spring.value.clamp(0.0, 1.0);
        let p = self.palette();
        let show_lyric = self.show_island_lyric();
        let lyric_view_w = self
            .lyric_collapsed_width
            .min(self.island_lyric_max_text_w());
        let spectrum_reserve = self.lyric_spectrum_reserve();
        let tile_x = if show_lyric {
            let content_w = LYRIC_TILE_SIZE + LYRIC_TILE_GAP + lyric_view_w + spectrum_reserve;
            cx - content_w * 0.5
        } else {
            cx - 59.0
        };
        let tile = Rect::new(
            tile_x,
            cy - LYRIC_TILE_SIZE * 0.5,
            LYRIC_TILE_SIZE,
            LYRIC_TILE_SIZE,
        );
        self.media_glow(
            g,
            tile.x + tile.w * 0.5,
            tile.y + tile.h * 0.5,
            18.0,
            13.0,
            0.26 * p.glow_scale * alpha,
            GlowKind::Warm,
        );
        if let Some(artwork) = self.media.artwork.as_ref() {
            g.fill_round_rect(tile, 6.5, p.art_tile_bg.with_alpha(alpha));
            g.draw_image(artwork, tile, alpha);
            g.stroke_round_rect(
                tile.inset(0.5, 0.5),
                6.0,
                p.overlay(0.18).with_alpha(alpha),
                1.0,
            );
        } else if let Some(icon) = self.media.source_icon.as_ref() {
            // 没有专辑封面时展示来源播放器/浏览器图标（Shell 图标位图自带透明边距）。
            g.fill_round_rect(tile, 6.5, p.art_tile_bg.with_alpha(alpha));
            g.draw_image(icon, tile.inset(2.0, 2.0), alpha);
            g.stroke_round_rect(
                tile.inset(0.5, 0.5),
                6.0,
                p.overlay(0.18).with_alpha(alpha),
                1.0,
            );
        } else {
            self.fill_accent_rect(g, tile, 6.5, alpha);
            self.draw_equalizer(
                g,
                Rect::new(tile.x + 4.5, tile.y + 4.5, 11.0, 11.0),
                4,
                alpha,
            );
        }
        if show_lyric {
            let text_color = p.hover_text(p.text_primary, hover);
            let progress = (self.lyric_anim_elapsed / DECRYPT_SECS).clamp(0.0, 1.0) as f32;
            let text_x = tile.x + tile.w + LYRIC_TILE_GAP;
            let text_y = cy - COLLAPSED_LYRIC_LINE_H * 0.5;
            if self.collapsed_lyric_marquee_active() {
                g.push_clip(Rect::new(
                    text_x,
                    text_y,
                    lyric_view_w,
                    COLLAPSED_LYRIC_LINE_H,
                ));
                draw_decrypt_glyphs(
                    g,
                    &self.lyric_collapsed_text,
                    &self.lyric_collapsed_slots,
                    ISLAND_LYRIC_FONT,
                    text_x - self.lyric_scroll_offset(true),
                    text_y,
                    COLLAPSED_LYRIC_LINE_H,
                    text_color,
                    self.lyric_highlight_color(&p),
                    alpha,
                    progress,
                    self.lyric_seed,
                    Some(self.karaoke_state()),
                );
                g.pop_clip();
            } else {
                draw_decrypt_glyphs(
                    g,
                    &self.lyric_collapsed_text,
                    &self.lyric_collapsed_slots,
                    ISLAND_LYRIC_FONT,
                    text_x,
                    text_y,
                    COLLAPSED_LYRIC_LINE_H,
                    text_color,
                    self.lyric_highlight_color(&p),
                    alpha,
                    progress,
                    self.lyric_seed,
                    Some(self.karaoke_state()),
                );
            }
            if self.show_audio_spectrum {
                let spectrum = Rect::new(
                    text_x + lyric_view_w + LYRIC_SPECTRUM_GAP,
                    cy - LYRIC_SPECTRUM_H * 0.5,
                    LYRIC_SPECTRUM_W,
                    LYRIC_SPECTRUM_H,
                );
                self.draw_compact_spectrum(g, spectrum, alpha);
            }
        } else {
            let title_color = p.hover_text(p.text_primary, hover).with_alpha(alpha);
            g.text(
                &self.media_title_compact,
                Font::Emphasis,
                Rect::new(cx - 32.0, cy - 10.0, 90.0, 20.0),
                title_color,
                TextAlign::Left,
                VAlign::Center,
            );
        }
    }

    fn draw_expanded_clock(&self, g: &Gfx, width: f32, height: f32, alpha: f32, eased: f32) {
        let ex = (width - EXPANDED_W) * 0.5;
        let ey = (height - EXPANDED_H) * 0.5;
        let hover = self.hover_spring.value.clamp(0.0, 1.0);
        let p = self.palette();

        g.glow(
            ex + 43.0,
            ey + 47.0,
            34.0,
            26.0,
            GlowKind::Warm,
            (0.20 + 0.06 * hover) * p.glow_scale * alpha * eased,
        );
        g.glow(
            ex + 338.0,
            ey + 48.0,
            44.0,
            36.0,
            GlowKind::Ember,
            0.10 * p.glow_scale * alpha * eased,
        );

        let logo = Rect::new(ex + 24.0, ey + 28.0, 38.0, 38.0);
        g.fill_accent_round_rect(logo, 12.5, alpha);
        draw_icon(
            g,
            Icon::Sparkle,
            Rect::new(logo.x + 9.0, logo.y + 9.0, 20.0, 20.0),
            Color::rgb(0xFFFFFF).with_alpha(alpha),
        );

        g.text(
            &self.clock.time,
            Font::Display,
            Rect::new(ex + 76.0, ey + 16.0, 146.0, 62.0),
            p.text_primary.with_alpha(alpha),
            TextAlign::Left,
            VAlign::Center,
        );

        g.fill_rect(
            Rect::new(ex + 232.0, ey + 26.0, 1.0, 42.0),
            p.overlay(0.10).with_alpha(alpha),
        );
        g.text(
            &self.clock.date,
            Font::SubtitleMedium,
            Rect::new(ex + 252.0, ey + 24.0, 120.0, 21.0),
            p.text_primary.with_alpha(0.94 * alpha),
            TextAlign::Left,
            VAlign::Center,
        );
        g.text(
            &self.clock.weekday,
            Font::Caption,
            Rect::new(ex + 252.0, ey + 46.0, 120.0, 19.0),
            p.text_secondary.with_alpha(alpha),
            TextAlign::Left,
            VAlign::Center,
        );
    }

    fn draw_expanded_media(&self, g: &Gfx, width: f32, height: f32, alpha: f32, eased: f32) {
        let content_w = if self.show_audio_spectrum {
            MEDIA_EXPANDED_W
        } else {
            EXPANDED_W
        };
        let ex = (width - content_w) * 0.5;
        let ey = (height - EXPANDED_H) * 0.5;
        let hover = self.hover_spring.value.clamp(0.0, 1.0);
        let p = self.palette();

        self.media_glow(
            g,
            ex + 49.0,
            ey + 47.0,
            42.0,
            32.0,
            (0.20 + 0.05 * hover) * p.glow_scale * alpha * eased,
            GlowKind::Warm,
        );
        if self.show_audio_spectrum {
            self.media_glow(
                g,
                ex + 428.0,
                ey + 47.0,
                44.0,
                32.0,
                0.11 * p.glow_scale * alpha * eased,
                GlowKind::Ember,
            );
        } else {
            self.media_glow(
                g,
                ex + 336.0,
                ey + 47.0,
                34.0,
                30.0,
                0.09 * p.glow_scale * alpha * eased,
                GlowKind::Ember,
            );
        }

        let tile = Rect::new(ex + 20.0, ey + 18.0, 58.0, 58.0);
        if let Some(artwork) = self.media.artwork.as_ref() {
            g.fill_round_rect(tile, 16.0, p.art_tile_bg.with_alpha(alpha));
            g.draw_image(artwork, tile, alpha);
            g.stroke_round_rect(
                tile.inset(0.5, 0.5),
                15.5,
                p.overlay(0.16).with_alpha(alpha),
                1.0,
            );
        } else if let Some(icon) = self.media.source_icon.as_ref() {
            // 没有专辑封面时展示来源播放器/浏览器图标。
            g.fill_round_rect(tile, 16.0, p.art_tile_bg.with_alpha(alpha));
            g.draw_image(icon, tile.inset(7.0, 7.0), alpha);
            g.stroke_round_rect(
                tile.inset(0.5, 0.5),
                15.5,
                p.overlay(0.16).with_alpha(alpha),
                1.0,
            );
        } else {
            self.fill_accent_rect(g, tile, 16.0, alpha);
            self.draw_equalizer(
                g,
                Rect::new(tile.x + 13.0, tile.y + 15.0, 32.0, 28.0),
                4,
                alpha,
            );
        }

        let text_x = ex + 92.0;
        let title_rect = Rect::new(text_x, ey + 15.0, TITLE_VIEW_WIDTH, 21.0);
        if self.title_width > TITLE_VIEW_WIDTH + 0.5 {
            // 完整标题超出可用宽度：在标题矩形内平滑来回滚动，两端停顿；
            // 展开态由 UiState::step 持续推进滚动相位并保持动画帧。
            g.push_clip(title_rect);
            g.text(
                &self.media_title_full,
                Font::TitleLarge,
                Rect::new(
                    title_rect.x - self.title_scroll_offset,
                    title_rect.y,
                    self.title_width + 4.0,
                    title_rect.h,
                ),
                p.text_primary.with_alpha(alpha),
                TextAlign::Left,
                VAlign::Center,
            );
            g.pop_clip();
        } else {
            g.text(
                &self.media_title_full,
                Font::TitleLarge,
                title_rect,
                p.text_primary.with_alpha(alpha),
                TextAlign::Left,
                VAlign::Center,
            );
        }
        if self.dragging_progress && !self.drag_time_label.is_empty() {
            g.text(
                &self.drag_time_label,
                Font::BodyCompact,
                Rect::new(text_x, ey + 37.0, 160.0, 17.0),
                p.text_primary.with_alpha(0.94 * alpha),
                TextAlign::Left,
                VAlign::Center,
            );
        } else if self.show_island_lyric() && !self.lyric_expanded_text.is_empty() {
            let progress = (self.lyric_anim_elapsed / DECRYPT_SECS).clamp(0.0, 1.0) as f32;
            let text_y = ey + 37.0;
            if self.expanded_lyric_marquee_active() {
                g.push_clip(Rect::new(
                    text_x,
                    text_y,
                    EXPANDED_LYRIC_MAX_TEXT_W,
                    EXPANDED_LYRIC_LINE_H,
                ));
                draw_decrypt_glyphs(
                    g,
                    &self.lyric_expanded_text,
                    &self.lyric_expanded_slots,
                    EXPANDED_LYRIC_FONT,
                    text_x - self.lyric_scroll_offset(false),
                    text_y,
                    EXPANDED_LYRIC_LINE_H,
                    p.text_primary,
                    self.lyric_highlight_color(&p),
                    alpha,
                    progress,
                    self.lyric_seed,
                    Some(self.karaoke_state()),
                );
                g.pop_clip();
            } else {
                draw_decrypt_glyphs(
                    g,
                    &self.lyric_expanded_text,
                    &self.lyric_expanded_slots,
                    EXPANDED_LYRIC_FONT,
                    text_x,
                    text_y,
                    EXPANDED_LYRIC_LINE_H,
                    p.text_primary,
                    self.lyric_highlight_color(&p),
                    alpha,
                    progress,
                    self.lyric_seed,
                    Some(self.karaoke_state()),
                );
            }
        } else {
            g.text(
                &self.media_artist_full,
                Font::BodyCompact,
                Rect::new(text_x, ey + 37.0, 160.0, 17.0),
                p.text_secondary.with_alpha(alpha),
                TextAlign::Left,
                VAlign::Center,
            );
        }

        if self.media.is_live {
            // 直播内容没有可拖动进度：在进度条位置显示「直播中 · 8人观看」红色徽标。
            self.draw_live_badge(g, Self::progress_track_rect(ex, ey), alpha);
        } else {
            let progress = self.progress_ratio();
            let progress_hover = self.hover_progress.value.clamp(0.0, 1.0);
            let track = Self::progress_track_rect(ex, ey);
            g.fill_round_rect(
                track,
                track.h * 0.5,
                p.overlay(0.13 + 0.07 * progress_hover).with_alpha(alpha),
            );
            if progress > 0.004 {
                let fill = Rect::new(track.x, track.y, (track.w * progress).max(track.h), track.h);
                self.fill_accent_rect(g, fill, track.h * 0.5, alpha);
            }
            let center_y = track.y + track.h * 0.5;
            let thumb_x = track.x + track.w * progress;
            let thumb_radius = 3.0 + 1.4 * progress_hover;
            if progress_hover > 0.05 {
                let halo_radius = thumb_radius + 2.5 * progress_hover;
                g.fill_round_rect(
                    Rect::new(
                        thumb_x - halo_radius,
                        center_y - halo_radius,
                        halo_radius * 2.0,
                        halo_radius * 2.0,
                    ),
                    halo_radius,
                    p.overlay(0.14 * progress_hover).with_alpha(alpha),
                );
            }
            g.fill_round_rect(
                Rect::new(
                    thumb_x - thumb_radius,
                    center_y - thumb_radius,
                    thumb_radius * 2.0,
                    thumb_radius * 2.0,
                ),
                thumb_radius,
                p.progress_thumb.with_alpha(0.95 * alpha),
            );
        }

        if self.media.volume_available {
            self.draw_volume_controls(g, ex, ey, alpha);
        }

        let (prev, play, next) = Self::media_control_rects(ex, ey);
        self.draw_media_button(
            g,
            prev,
            Icon::Previous,
            self.hover_prev.value,
            self.press_prev.value,
            false,
            self.media.can_prev,
            alpha,
        );
        let play_icon = if self.media.playing {
            Icon::Pause
        } else {
            Icon::Play
        };
        self.draw_media_button(
            g,
            play,
            play_icon,
            self.hover_play.value,
            self.press_play.value,
            true,
            true,
            alpha,
        );
        self.draw_media_button(
            g,
            next,
            Icon::Next,
            self.hover_next.value,
            self.press_next.value,
            false,
            self.media.can_next,
            alpha,
        );

        if self.show_audio_spectrum {
            // 右侧：真实音频频谱（WASAPI 回环 + FFT）。
            g.fill_rect(
                Rect::new(ex + SPECTRUM_DIVIDER_X, ey + 24.0, 1.0, 46.0),
                p.overlay(0.10).with_alpha(alpha),
            );
            self.draw_spectrum(g, ex, ey, alpha);
        }
    }

    /// 直播徽标：红色圆角胶囊 + 白点 + 状态/在线人数文案，替代展开面板的进度条。
    fn draw_live_badge(&self, g: &Gfx, track: Rect, alpha: f32) {
        let label = self.media.live_label.trim();
        if label.is_empty() {
            return;
        }
        let text_width = g.measure_text(label, Font::Caption, 200.0).width;
        let badge_width = (10.0 + 5.0 + 5.0 + text_width + 10.0).min(track.w.max(0.0));
        // 位于副标题（ey+37..54）与音量行（ey+73.5 起）之间，高 16px 不重叠。
        let badge = Rect::new(track.x, track.y - 10.0, badge_width, 16.0);
        let live_color = Color::rgb(0xFE2C55);
        g.fill_round_rect(badge, 8.0, live_color.with_alpha(0.94 * alpha));
        g.fill_round_rect(
            Rect::new(badge.x + 9.0, badge.y + 5.5, 5.0, 5.0),
            2.5,
            Color::rgb(0xFFFFFF).with_alpha(0.96 * alpha),
        );
        g.text(
            label,
            Font::Caption,
            Rect::new(
                badge.x + 19.0,
                badge.y,
                (text_width + 2.0).min(badge.w - 22.0),
                badge.h,
            ),
            Color::rgb(0xFFFFFF).with_alpha(alpha),
            TextAlign::Left,
            VAlign::Center,
        );
    }

    /// 展开媒体态音量行：静音按钮 + 可拖动音量条 + 百分比/「静音」文字。
    fn draw_volume_controls(&self, g: &Gfx, ex: f32, ey: f32, alpha: f32) {
        let p = self.palette();
        let boost = self.volume_boost.clamp(0.0, 1.0);
        let hover_mute = self.hover_mute.value.clamp(0.0, 1.0);
        let press_mute = self.press_mute.value.clamp(0.0, 1.0);
        let hover_volume = self.hover_volume.value.clamp(0.0, 1.0);
        let muted = self.media.volume_muted;

        // 静音按钮：柔和悬停底色 + 按压缩放，图标随静音状态切换。
        let mute_rect = Self::volume_mute_rect(ex, ey);
        let scale = 1.0 - 0.10 * press_mute;
        let w = mute_rect.w * scale;
        let h = mute_rect.h * scale;
        let button = Rect::new(
            mute_rect.x + (mute_rect.w - w) * 0.5,
            mute_rect.y + (mute_rect.h - h) * 0.5,
            w,
            h,
        );
        let button_hover = hover_mute.max(boost * 0.5);
        if button_hover > 0.01 {
            g.fill_round_rect(
                button,
                button.w * 0.5,
                p.overlay(0.10 * button_hover).with_alpha(alpha),
            );
        }
        let icon = if muted {
            Icon::VolumeMuted
        } else {
            Icon::Volume
        };
        let icon_size = 14.0;
        let cx = button.x + button.w * 0.5;
        let cy = button.y + button.h * 0.5;
        draw_icon(
            g,
            icon,
            Rect::new(
                cx - icon_size * 0.5,
                cy - icon_size * 0.5,
                icon_size,
                icon_size,
            ),
            p.icon
                .with_alpha((0.86 + 0.14 * hover_mute) * (1.0 - 0.25 * press_mute) * alpha),
        );

        // 音量条：样式与进度条呼应，静音时填充变淡但仍显示当前标量位置。
        let track = Self::volume_track_rect(ex, ey);
        let ratio = self.volume_ratio();
        let highlight = hover_volume.max(boost * 0.7);
        g.fill_round_rect(
            track,
            track.h * 0.5,
            p.overlay(0.13 + 0.07 * hover_volume + 0.08 * boost)
                .with_alpha(alpha),
        );
        if ratio > 0.004 {
            let fill = Rect::new(track.x, track.y, (track.w * ratio).max(track.h), track.h);
            self.fill_accent_rect(
                g,
                fill,
                track.h * 0.5,
                alpha * if muted { 0.55 } else { 1.0 },
            );
        }
        let center_y = track.y + track.h * 0.5;
        let thumb_x = track.x + track.w * ratio;
        let thumb_radius = 2.6 + 1.2 * highlight;
        if highlight > 0.05 {
            let halo_radius = thumb_radius + 2.5 * highlight;
            g.fill_round_rect(
                Rect::new(
                    thumb_x - halo_radius,
                    center_y - halo_radius,
                    halo_radius * 2.0,
                    halo_radius * 2.0,
                ),
                halo_radius,
                p.overlay(0.14 * highlight).with_alpha(alpha),
            );
        }
        g.fill_round_rect(
            Rect::new(
                thumb_x - thumb_radius,
                center_y - thumb_radius,
                thumb_radius * 2.0,
                thumb_radius * 2.0,
            ),
            thumb_radius,
            p.progress_thumb.with_alpha(0.94 * alpha),
        );

        let label = if muted {
            "静音".to_string()
        } else {
            format!("{}%", self.volume_percent())
        };
        g.text(
            &label,
            Font::Caption,
            Self::volume_label_rect(ex, ey),
            p.text_secondary
                .mix(p.text_primary, 0.8 * boost)
                .with_alpha((0.82 + 0.18 * boost) * alpha),
            TextAlign::Left,
            VAlign::Center,
        );
    }

    fn draw_equalizer(&self, g: &Gfx, rect: Rect, bars: usize, alpha: f32) {
        if !self.show_audio_spectrum {
            // 关闭频谱后使用静态品牌星芒占位，不再绘制任何跳动条。
            let size = (rect.w.min(rect.h) * 0.9).max(8.0);
            draw_icon(
                g,
                Icon::Sparkle,
                Rect::new(
                    rect.x + (rect.w - size) * 0.5,
                    rect.y + (rect.h - size) * 0.5,
                    size,
                    size,
                ),
                Color::rgb(0xFFFFFF).with_alpha(0.92 * alpha),
            );
            return;
        }
        let playing = self.media.playing;
        let bars = bars.max(1);
        let gap = if bars > 1 {
            (rect.w * 0.16).max(1.2)
        } else {
            0.0
        };
        let bar_w = ((rect.w - gap * (bars.saturating_sub(1)) as f32) / bars as f32).max(1.2);
        let group = (SPECTRUM_BANDS / bars).max(1);
        for index in 0..bars {
            let start = (index * group).min(SPECTRUM_BANDS - 1);
            let end = if index + 1 == bars {
                SPECTRUM_BANDS
            } else {
                ((index + 1) * group).min(SPECTRUM_BANDS)
            };
            let level = self.spectrum_display[start..end.max(start + 1)]
                .iter()
                .cloned()
                .fold(0.0f32, f32::max);
            let height = (bar_w + (rect.h - bar_w) * level).clamp(bar_w, rect.h);
            let x = rect.x + index as f32 * (bar_w + gap);
            let y = rect.y + rect.h - height;
            let bar_alpha = (0.34 + 0.62 * level) * if playing { 1.0 } else { 0.72 } * alpha;
            g.fill_round_rect(
                Rect::new(x, y, bar_w, height),
                bar_w * 0.5,
                Color::rgb(0xFFFFFF).with_alpha(bar_alpha),
            );
        }
    }

    /// 绘制收起态歌词胶囊右侧的紧凑真实频谱（8 根圆角柱，按 2 段频段合并）。
    fn draw_compact_spectrum(&self, g: &Gfx, rect: Rect, alpha: f32) {
        let bars = LYRIC_SPECTRUM_BARS;
        let gap = 1.6f32;
        let bar_w = ((rect.w - gap * (bars.saturating_sub(1)) as f32) / bars as f32).max(1.0);
        let group = (SPECTRUM_BANDS / bars).max(1);
        let active = self.media.playing;
        let gradient = self.accent_gradient();
        for index in 0..bars {
            let start = (index * group).min(SPECTRUM_BANDS - 1);
            let end = if index + 1 == bars {
                SPECTRUM_BANDS
            } else {
                ((index + 1) * group).min(SPECTRUM_BANDS)
            };
            let level = self.spectrum_display[start..end.max(start + 1)]
                .iter()
                .cloned()
                .fold(0.0f32, f32::max);
            let height = (bar_w + (rect.h - bar_w) * level).clamp(bar_w, rect.h);
            let x = rect.x + index as f32 * (bar_w + gap);
            let y = rect.bottom() - height;
            let bar_alpha = (0.42 + 0.58 * level) * if active { 1.0 } else { 0.68 } * alpha;
            let bar = Rect::new(x, y, bar_w, height);
            if let Some((start_color, end_color)) = gradient {
                g.fill_gradient_round_rect(bar, bar_w * 0.5, bar_alpha, start_color, end_color);
            } else {
                g.fill_accent_round_rect(bar, bar_w * 0.5, bar_alpha);
            }
        }
    }

    /// 绘制展开媒体态右侧频谱：16 根按真实频段电平跳动的圆角柱 + 峰值点。
    fn draw_spectrum(&self, g: &Gfx, ex: f32, ey: f32, alpha: f32) {
        let rect = Self::spectrum_rect(ex, ey);
        let p = self.palette();
        let active = self.media.playing;
        let bars = SPECTRUM_BANDS;
        let gap = SPECTRUM_BAR_GAP;
        let bar_w = ((rect.w - gap * (bars - 1) as f32) / bars as f32).max(1.2);
        let gradient = self.accent_gradient();
        for index in 0..bars {
            let level = self.spectrum_display[index].clamp(0.0, 1.0);
            let height = (bar_w + (rect.h - bar_w) * level).clamp(bar_w, rect.h);
            let x = rect.x + index as f32 * (bar_w + gap);
            let y = rect.bottom() - height;
            let bar_alpha = (0.34 + 0.62 * level) * if active { 1.0 } else { 0.72 } * alpha;
            let bar = Rect::new(x, y, bar_w, height);
            if let Some((start, end)) = gradient {
                g.fill_gradient_round_rect(bar, bar_w * 0.5, bar_alpha, start, end);
            } else {
                g.fill_accent_round_rect(bar, bar_w * 0.5, bar_alpha);
            }
            let peak = self.spectrum_peaks[index].clamp(level, 1.0);
            if peak > level + 0.025 && peak > 0.04 {
                let peak_height = (bar_w + (rect.h - bar_w) * peak).clamp(bar_w, rect.h);
                let cap_y = (rect.bottom() - peak_height).max(rect.y);
                let cap_h = 2.0f32.min(bar_w);
                g.fill_round_rect(
                    Rect::new(x, cap_y, bar_w, cap_h),
                    cap_h * 0.5,
                    p.text_primary.with_alpha(0.48 * alpha),
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_media_button(
        &self,
        g: &Gfx,
        rect: Rect,
        icon: Icon,
        hover: f32,
        press: f32,
        primary: bool,
        enabled: bool,
        alpha: f32,
    ) {
        let hover = hover.clamp(0.0, 1.0);
        let press = press.clamp(0.0, 1.0);
        let p = self.palette();
        let scale = 1.0 - 0.08 * press;
        let w = rect.w * scale;
        let h = rect.h * scale;
        let r = Rect::new(
            rect.x + (rect.w - w) * 0.5,
            rect.y + (rect.h - h) * 0.5,
            w,
            h,
        );
        let dim = if enabled { 1.0 } else { 0.32 };
        if primary {
            self.fill_accent_rect(g, r, r.w * 0.5, (0.90 + 0.10 * hover) * alpha * dim);
            if hover > 0.01 {
                g.fill_round_rect(r, r.w * 0.5, Color::rgba(0xFFFFFF, 0.12 * hover * alpha));
            }
        } else if hover > 0.01 {
            g.fill_round_rect(r, r.w * 0.5, p.overlay(0.09 * hover * alpha));
        }
        let size = if primary { 17.0 } else { 15.0 };
        let cx = r.x + r.w * 0.5;
        let cy = r.y + r.h * 0.5;
        let icon_color = if primary {
            Color::rgb(0xFFFFFF)
        } else {
            p.icon
        };
        draw_icon(
            g,
            icon,
            Rect::new(cx - size * 0.5, cy - size * 0.5, size, size),
            icon_color.with_alpha(alpha * dim),
        );
    }
}
