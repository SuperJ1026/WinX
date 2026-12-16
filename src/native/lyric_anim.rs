//! 歌词逐字解密动画的共享排版/绘制工具。
//!
//! 独立顶层歌词窗口与灵动岛内歌词模式共用同一套扫描前端、逐字乱码与交叉淡入逻辑，
//! 保证两种显示位置的动画手感一致。

use winx_ui::gfx::{Color, Font, Gfx, Rect, TextAlign, VAlign};

/// 解密动画总时长（秒）。
pub(super) const DECRYPT_SECS: f64 = 0.65;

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

/// 绘制一行带解密进度的歌词字形。
///
/// `text_x`/`text_y` 为行首与行矩形顶部（DIP），`line_height` 为行高；
/// `text_color`/`scramble_color` 传入不透明基色，透明度统一由 `alpha` 控制。
/// 完全解锁的前缀整段一次绘制以保持字距稳定；扫描前端跨字交叉淡入。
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
    scramble_color: Color,
    alpha: f32,
    progress: f32,
    seed: u64,
) {
    if line_text.is_empty() || slots.is_empty() || alpha <= 0.001 {
        return;
    }
    let progress = progress.clamp(0.0, 1.0);
    if progress >= 1.0 {
        let total_width = slots.last().map(|slot| slot.x + slot.width).unwrap_or(0.0);
        gfx.text(
            line_text,
            font,
            Rect::new(text_x, text_y, total_width + 4.0, line_height),
            text_color.with_alpha(alpha),
            TextAlign::Left,
            VAlign::Center,
        );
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
        gfx.text(
            prefix,
            font,
            Rect::new(text_x, text_y, prefix_width + 4.0, line_height),
            text_color.with_alpha(alpha),
            TextAlign::Left,
            VAlign::Center,
        );
    }

    for (index, slot) in slots.iter().enumerate().skip(prefix_count) {
        if slot.ch == ' ' {
            continue;
        }
        let local = ((front - index as f32) / fade_chars).clamp(0.0, 1.0);
        if local <= 0.0 {
            gfx.text(
                scramble_glyph(seed, index, progress),
                font,
                Rect::new(text_x + slot.x, text_y, slot.width + 1.5, line_height),
                scramble_color.with_alpha(0.78 * alpha),
                TextAlign::Center,
                VAlign::Center,
            );
        } else {
            let eased_local = local * local * (3.0 - 2.0 * local);
            if eased_local < 0.97 {
                gfx.text(
                    scramble_glyph(seed, index, progress),
                    font,
                    Rect::new(text_x + slot.x, text_y, slot.width + 1.5, line_height),
                    scramble_color.with_alpha(0.78 * alpha * (1.0 - eased_local)),
                    TextAlign::Center,
                    VAlign::Center,
                );
            }
            if eased_local > 0.03 {
                let mut buffer = [0u8; 4];
                let glyph = slot.ch.encode_utf8(&mut buffer);
                gfx.text(
                    glyph,
                    font,
                    Rect::new(text_x + slot.x, text_y, slot.width + 1.5, line_height),
                    text_color.with_alpha(alpha * eased_local),
                    TextAlign::Left,
                    VAlign::Center,
                );
            }
        }
    }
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
}
