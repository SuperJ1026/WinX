//! 歌词逐字解密动画的共享排版/绘制工具。
//!
//! 独立顶层歌词窗口与灵动岛内歌词模式共用同一套扫描前端、逐字乱码与交叉淡入逻辑，
//! 保证两种显示位置的动画手感一致。

use winx_ui::gfx::{Color, Font, Gfx, Rect, TextAlign, VAlign};

use super::lyrics::LyricWord;

/// 解密动画总时长（秒）。
pub(super) const DECRYPT_SECS: f64 = 0.65;

/// 卡拉 OK 进度输入：当前播放位置、当前行时间范围与逐字/逐词时间片段。
#[derive(Clone, Copy, Debug)]
pub(super) struct KaraokeState<'a> {
    pub position_ms: u64,
    pub line_start_ms: u64,
    pub line_end_ms: u64,
    pub words: &'a [LyricWord],
}

const SCRAMBLE_GLYPHS: [&str; 18] = [
    "0", "1", "2", "5", "7", "8", "#", "%", "&", "@", "*", "+", "=", "?", "/", "\\", "<", ">",
];

/// 单个字形在行内的排版槽位（相对行首的 DIP 坐标）。
pub(super) struct GlyphSlot {
    pub ch: char,
    pub byte_end: usize,
    pub x: f32,
    pub width: f32,
}

/// 为一行文本逐字测量宽度，生成用于解密动画定位的字形槽位。
pub(super) fn layout_slots(gfx: &Gfx, text: &str, font: Font) -> (Vec<GlyphSlot>, f32) {
    let mut slots = Vec::with_capacity(text.chars().count());
    let mut prefix = String::new();
    let mut prev_width = 0.0f32;
    for (byte_start, ch) in text.char_indices() {
        let byte_end = byte_start + ch.len_utf8();
        prefix.push(ch);
        let total = gfx.measure_text(&prefix, font, 100_000.0).width;
        let width = (total - prev_width).max(0.0);
        slots.push(GlyphSlot {
            ch,
            byte_end,
            x: prev_width,
            width,
        });
        prev_width = total;
    }
    (slots, prev_width)
}

/// 由行开始时间与文本生成稳定随机种子，保证同一句歌词每次动画可重现。
pub(super) fn line_seed(start_ms: u64, text: &str) -> u64 {
    let mut hash = 1469598103934665603u64 ^ start_ms;
    for byte in text.bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(1099511628211);
    }
    hash
}

fn splitmix64(value: u64) -> u64 {
    let mut x = value.wrapping_add(0x9E3779B97F4A7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D049BB133111EB);
    x ^ (x >> 31)
}

/// 按动画进度生成指定槽位当前显示的随机符号（约 16Hz 刷新）。
pub(super) fn scramble_glyph(seed: u64, index: usize, progress: f32) -> &'static str {
    let tick = ((progress * DECRYPT_SECS as f32 * 16.0) + index as f32 * 0.41).floor() as u64;
    let value = splitmix64(
        seed ^ (index as u64).wrapping_mul(0x9E3779B97F4A7C15)
            ^ tick.wrapping_mul(0xBF58476D1CE4E5B9),
    );
    SCRAMBLE_GLYPHS[(value as usize) % SCRAMBLE_GLYPHS.len()]
}

/// 绘制一行带解密进度与卡拉 OK 高亮的歌词字形。
///
/// `text_x`/`text_y` 为行首与行矩形顶部（DIP），`line_height` 为行高；
/// `text_color`/`highlight_color` 传入不透明基色，透明度统一由 `alpha` 控制。
/// 解密动画期间按进度逐字解锁；若提供 `karaoke`，卡拉 OK 扫过进度与解密动画**同时进行**：
/// 已解锁文字立即按逐字/逐词时间轴用 `highlight_color` 从左向右染色（未唱部分保持基色），
/// LRC 无逐词时间时按行时间均匀扫描。解锁完成后整行继续平滑卡拉 OK 高亮。
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_decrypt_glyphs(
    gfx: &Gfx,
    line_text: &str,
    slots: &[GlyphSlot],
    font: Font,
    text_x: f32,
    text_y: f32,
    line_height: f32,
    text_color: Color,
    highlight_color: Color,
    alpha: f32,
    progress: f32,
    seed: u64,
    karaoke: Option<KaraokeState<'_>>,
) {
    if line_text.is_empty() || slots.is_empty() || alpha <= 0.001 {
        return;
    }
    let progress = progress.clamp(0.0, 1.0);
    let sweep_x = karaoke
        .map(|karaoke| karaoke_sweep_x(slots, karaoke))
        .unwrap_or(0.0);
    if progress >= 1.0 {
        let total_width = slots.last().map(|slot| slot.x + slot.width).unwrap_or(0.0);
        let text_rect = Rect::new(text_x, text_y, total_width + 4.0, line_height);
        gfx.text(
            line_text,
            font,
            text_rect,
            text_color.with_alpha(alpha),
            TextAlign::Left,
            VAlign::Center,
        );
        if sweep_x > 0.35 {
            gfx.push_clip(Rect::new(
                text_x,
                text_y,
                sweep_x.min(total_width + 4.0),
                line_height,
            ));
            gfx.text(
                line_text,
                font,
                text_rect,
                highlight_color.with_alpha(alpha),
                TextAlign::Left,
                VAlign::Center,
            );
            gfx.pop_clip();
        }
        return;
    }

    // 平滑扫描前端：按字符为单位从左向右移动，并带一段跨字渐变锁定窗口。
    let eased = progress * progress * (3.0 - 2.0 * progress);
    let len = slots.len().max(1) as f32;
    let fade_chars = 2.6f32;
    let front = eased * (len + fade_chars);
    let prefix_count = if front > fade_chars {
        ((front - fade_chars).floor() as usize + 1).min(slots.len())
    } else {
        0
    };

    // 完全解锁的前缀整段一次绘制（保持字距/排版与最终静态文本一致）。
    if prefix_count > 0 {
        let last = &slots[prefix_count - 1];
        let prefix_width = last.x + last.width;
        let prefix = &line_text[..last.byte_end];
        let prefix_rect = Rect::new(text_x, text_y, prefix_width + 4.0, line_height);
        gfx.text(
            prefix,
            font,
            prefix_rect,
            text_color.with_alpha(alpha),
            TextAlign::Left,
            VAlign::Center,
        );
        // 卡拉 OK 已唱部分与解密动画同时渲染：已在色带内的解锁前缀立即用高亮色。
        let highlighted = sweep_x.min(prefix_width);
        if highlighted > 0.35 {
            gfx.push_clip(Rect::new(text_x, text_y, highlighted, line_height));
            gfx.text(
                prefix,
                font,
                prefix_rect,
                highlight_color.with_alpha(alpha),
                TextAlign::Left,
                VAlign::Center,
            );
            gfx.pop_clip();
        }
    }

    for (index, slot) in slots.iter().enumerate().skip(prefix_count) {
        if slot.ch == ' ' {
            continue;
        }
        let local = ((front - index as f32) / fade_chars).clamp(0.0, 1.0);
        let glyph_rect = Rect::new(text_x + slot.x, text_y, slot.width + 1.5, line_height);
        if local <= 0.0 {
            gfx.text(
                scramble_glyph(seed, index, progress),
                font,
                glyph_rect,
                highlight_color.with_alpha(0.78 * alpha),
                TextAlign::Center,
                VAlign::Center,
            );
        } else {
            let eased_local = local * local * (3.0 - 2.0 * local);
            if eased_local < 0.97 {
                gfx.text(
                    scramble_glyph(seed, index, progress),
                    font,
                    glyph_rect,
                    highlight_color.with_alpha(0.78 * alpha * (1.0 - eased_local)),
                    TextAlign::Center,
                    VAlign::Center,
                );
            }
            if eased_local > 0.03 {
                let mut buffer = [0u8; 4];
                let glyph = slot.ch.encode_utf8(&mut buffer);
                let reveal_alpha = alpha * eased_local;
                // 该字形已全部落在卡拉 OK 色带内直接高亮；跨越扫描边缘时裁剪叠加高亮。
                if sweep_x >= slot.x + slot.width {
                    gfx.text(
                        glyph,
                        font,
                        glyph_rect,
                        highlight_color.with_alpha(reveal_alpha),
                        TextAlign::Left,
                        VAlign::Center,
                    );
                } else {
                    gfx.text(
                        glyph,
                        font,
                        glyph_rect,
                        text_color.with_alpha(reveal_alpha),
                        TextAlign::Left,
                        VAlign::Center,
                    );
                    let highlighted_width = (sweep_x - slot.x).clamp(0.0, slot.width + 1.5);
                    if highlighted_width > 0.35 {
                        gfx.push_clip(Rect::new(
                            text_x + slot.x,
                            text_y,
                            highlighted_width,
                            line_height,
                        ));
                        gfx.text(
                            glyph,
                            font,
                            glyph_rect,
                            highlight_color.with_alpha(reveal_alpha),
                            TextAlign::Left,
                            VAlign::Center,
                        );
                        gfx.pop_clip();
                    }
                }
            }
        }
    }
}

/// 计算已唱部分的水平扫过位置（相对行首的像素宽度）。
fn karaoke_sweep_x(slots: &[GlyphSlot], karaoke: KaraokeState<'_>) -> f32 {
    if slots.is_empty() || karaoke.position_ms <= karaoke.line_start_ms {
        return 0.0;
    }
    let total_width = slots.last().map(|slot| slot.x + slot.width).unwrap_or(0.0);
    if karaoke.line_end_ms > karaoke.line_start_ms && karaoke.position_ms >= karaoke.line_end_ms {
        return total_width;
    }
    for (index, slot) in slots.iter().enumerate() {
        let (start, end) = char_time_range(index, slots.len(), karaoke);
        if karaoke.position_ms >= end {
            continue;
        }
        if karaoke.position_ms <= start {
            return slot.x;
        }
        let fraction = ((karaoke.position_ms - start) as f32
            / (end.saturating_sub(start).max(1)) as f32)
            .clamp(0.0, 1.0);
        return slot.x + slot.width * fraction;
    }
    total_width
}

/// 字符索引对应的开始/结束时间（毫秒）。
///
/// 有逐字/逐词时间时按词内字符均分时间（KRC/QRC 多数逐字/逐词）；没有逐词数据
/// （LRC）时按行时间在整行字符上均匀扫过；词间未覆盖的空格等字符按相邻词边界插值。
fn char_time_range(index: usize, slot_count: usize, karaoke: KaraokeState<'_>) -> (u64, u64) {
    if let Some(word) = karaoke
        .words
        .iter()
        .find(|word| index >= word.char_start && index < word.char_end)
    {
        let word_chars = (word.char_end - word.char_start).max(1) as u64;
        let offset = (index - word.char_start) as u64;
        let duration = word.end_ms.saturating_sub(word.start_ms).max(1);
        let start = word.start_ms + duration * offset / word_chars;
        let end = word.start_ms + duration * (offset + 1) / word_chars;
        return (start, end.max(start + 1));
    }
    if karaoke.words.is_empty() {
        let total = slot_count.max(1) as u64;
        let duration = karaoke
            .line_end_ms
            .saturating_sub(karaoke.line_start_ms)
            .max(1);
        let start = karaoke.line_start_ms + duration * index as u64 / total;
        let end = karaoke.line_start_ms + duration * (index as u64 + 1) / total;
        return (start, end.max(start + 1));
    }
    let previous_end = karaoke
        .words
        .iter()
        .filter(|word| word.char_end <= index)
        .map(|word| word.end_ms)
        .max()
        .unwrap_or(karaoke.line_start_ms);
    let next_start = karaoke
        .words
        .iter()
        .filter(|word| word.char_start > index)
        .map(|word| word.start_ms)
        .min()
        .unwrap_or(karaoke.line_end_ms)
        .max(previous_end + 1);
    (previous_end, next_start)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_measures_chinese_and_latin_lines() {
        let gfx = Gfx::new_layered(640, 120, 96.0).unwrap();
        let (slots, width) = layout_slots(&gfx, "Hello 世界", Font::TitleLarge);
        assert_eq!(slots.len(), 8);
        assert!(width > 40.0 && width < 300.0);
        assert!(slots.last().unwrap().x + slots.last().unwrap().width <= width + 0.01);
    }

    #[test]
    fn decrypt_animation_locks_characters_progressively() {
        let seed = line_seed(1_000, "Hello World");
        let early = scramble_glyph(seed, 0, 0.05);
        assert!(SCRAMBLE_GLYPHS.contains(&early));
        let _late = scramble_glyph(seed, 0, 0.9);
        // 同一进度下结果可重复（无随机状态依赖），不同进度会刷新乱码。
        assert_eq!(scramble_glyph(seed, 3, 0.2), scramble_glyph(seed, 3, 0.2));
        assert_ne!(scramble_glyph(seed, 3, 0.2), scramble_glyph(seed, 3, 0.8));
    }

    #[test]
    fn karaoke_sweep_follows_word_timing_and_line_fallback() {
        let gfx = Gfx::new_layered(640, 120, 96.0).unwrap();
        let (slots, total) = layout_slots(&gfx, "abc", Font::TitleLarge);
        let words = [
            LyricWord {
                start_ms: 1_000,
                end_ms: 2_000,
                char_start: 0,
                char_end: 2,
            },
            LyricWord {
                start_ms: 3_000,
                end_ms: 4_000,
                char_start: 2,
                char_end: 3,
            },
        ];
        let at = |position_ms: u64| {
            karaoke_sweep_x(
                &slots,
                KaraokeState {
                    position_ms,
                    line_start_ms: 1_000,
                    line_end_ms: 4_500,
                    words: &words,
                },
            )
        };
        assert_eq!(at(500), 0.0);
        // 词 0 覆盖 char 0..2（每字 500ms）：1250ms 扫过首字一半，1500ms 到达次字起点。
        let first = slots[0].x + slots[0].width * 0.5;
        assert!((at(1_250) - first).abs() < 0.05);
        assert!((at(1_500) - slots[1].x).abs() < 0.05);
        // 2000ms 时词 0 完成，应到达 char 2 起始位置。
        assert!((at(2_000) - slots[2].x).abs() < 0.05);
        // 词间空档（2000..3000）停在下一词起点；3500ms 扫过最后一词一半。
        let expected_last = slots[2].x + slots[2].width * 0.5;
        assert!((at(3_500) - expected_last).abs() < 0.05);
        assert!((at(4_500) - total).abs() < 0.05);

        // LRC 无逐词数据：按行时间在整行字符上均匀扫描。
        let fallback: [LyricWord; 0] = [];
        let lrc_at = |position_ms: u64| {
            karaoke_sweep_x(
                &slots,
                KaraokeState {
                    position_ms,
                    line_start_ms: 1_000,
                    line_end_ms: 4_000,
                    words: &fallback,
                },
            )
        };
        assert_eq!(lrc_at(500), 0.0);
        assert!((lrc_at(1_000) - 0.0).abs() < 0.05);
        let expected_mid = slots[1].x + slots[1].width * 0.5;
        assert!((lrc_at(2_500) - expected_mid).abs() < 0.05);
        assert!((lrc_at(4_000) - total).abs() < 0.05);
    }

    #[test]
    fn decrypt_animation_renders_karaoke_highlight_concurrently() {
        let gfx = Gfx::new_layered(320, 60, 96.0).unwrap();
        let text = "街灯一盏慢慢亮";
        let (slots, _) = layout_slots(&gfx, text, Font::TitleLarge);
        let words = [LyricWord {
            start_ms: 1_000,
            end_ms: 3_000,
            char_start: 0,
            char_end: 7,
        }];
        gfx.begin_draw();
        gfx.clear(Color::new(0.0, 0.0, 0.0, 0.0));
        // 解密中段（progress < 1）同时传入卡拉 OK 状态：已解锁前缀应可立即染色。
        draw_decrypt_glyphs(
            &gfx,
            text,
            &slots,
            Font::TitleLarge,
            10.0,
            18.0,
            24.0,
            Color::rgb(0xFFFFFF),
            Color::rgb(0xFF8800),
            1.0,
            0.42,
            line_seed(1_000, text),
            Some(KaraokeState {
                position_ms: 1_500,
                line_start_ms: 1_000,
                line_end_ms: 3_000,
                words: &words,
            }),
        );
        assert!(gfx.end_draw().is_ok());
        assert!(gfx.sample_alpha(40, 30).unwrap() > 0);
    }
}
