//! 从专辑封面像素提取主色与辅助色：用于媒体柔光、进度填充、播放键渐变与歌词高亮。
//!
//! 输入为预乘 BGRA（`ImageData` 的像素格式）。若直接对全图求平均，多色封面会把互补色
//! 混成灰浊的蓝灰色，看起来所有歌都像同一个颜色。这里改为：
//! 1. 固定网格采样，过滤透明边角与过暗/过亮/低饱和像素；
//! 2. 在 24 个色相桶里按 `饱和度^1.5 × 明度权重` 累积权重并做邻域平滑，选出**主导色相簇**作为主色；
//! 3. 选一个相距至少 4 个色相桶的次强峰作为辅助色；没有明显第二色相时按主色相偏移派生，
//!    保证渐变有两个协调但可区分的颜色；
//! 4. 把主/辅色约束到高饱和、中高亮度的强调色范围（避免浅色主题发灰、深色主题发暗），
//!    确保白/浅色图标与进度条在亮暗主题上都清晰醒目。灰度/无封面图像返回 `None`，界面回退默认品牌色。

use winx_ui::gfx::ImageData;

const HUE_BINS: usize = 24;

/// 从封面提取出的主题强调色：主色 + 辅助色（均为 `[r, g, b]` 字节）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoverAccent {
    /// 主导色相簇颜色，用于柔光、歌词高亮与渐变起点。
    pub primary: [u8; 3],
    /// 次强色相簇颜色（或按主色相派生），用于渐变终点。
    pub secondary: [u8; 3],
}

#[derive(Clone, Copy, Debug, Default)]
struct Hsv {
    h: f32,
    s: f32,
    v: f32,
}

fn rgb_to_hsv(r: f32, g: f32, b: f32) -> Hsv {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let h = if delta <= 1e-6 {
        0.0
    } else if max == r {
        ((g - b) / delta).rem_euclid(6.0) / 6.0
    } else if max == g {
        ((b - r) / delta + 2.0) / 6.0
    } else {
        ((r - g) / delta + 4.0) / 6.0
    };
    Hsv {
        h,
        s: if max <= 1e-6 { 0.0 } else { delta / max },
        v: max,
    }
}

fn hsv_to_rgb(hsv: Hsv) -> [u8; 3] {
    let h = hsv.h.rem_euclid(1.0) * 6.0;
    let sector = h.floor() as i32;
    let f = h - sector as f32;
    let p = hsv.v * (1.0 - hsv.s);
    let q = hsv.v * (1.0 - hsv.s * f);
    let t = hsv.v * (1.0 - hsv.s * (1.0 - f));
    let (r, g, b) = match sector.rem_euclid(6) {
        0 => (hsv.v, t, p),
        1 => (q, hsv.v, p),
        2 => (p, hsv.v, t),
        3 => (p, q, hsv.v),
        4 => (t, p, hsv.v),
        _ => (hsv.v, p, q),
    };
    [
        (r.clamp(0.0, 1.0) * 255.0).round() as u8,
        (g.clamp(0.0, 1.0) * 255.0).round() as u8,
        (b.clamp(0.0, 1.0) * 255.0).round() as u8,
    ]
}

#[derive(Clone, Copy, Default)]
struct HueBin {
    weight: f64,
    sum_r: f64,
    sum_g: f64,
    sum_b: f64,
}

impl HueBin {
    fn add(&mut self, r: f32, g: f32, b: f32, weight: f64) {
        self.weight += weight;
        self.sum_r += r as f64 * weight;
        self.sum_g += g as f64 * weight;
        self.sum_b += b as f64 * weight;
    }

    fn color(&self) -> Option<(f32, f32, f32)> {
        if self.weight <= 1e-9 {
            return None;
        }
        Some((
            (self.sum_r / self.weight) as f32,
            (self.sum_g / self.weight) as f32,
            (self.sum_b / self.weight) as f32,
        ))
    }
}

/// 把颜色约束到适合深/浅色玻璃 UI 的鲜艳强调色范围。
fn normalize_accent(r: f32, g: f32, b: f32) -> [u8; 3] {
    let mut hsv = rgb_to_hsv(r, g, b);
    hsv.s = hsv.s.clamp(0.68, 0.92);
    hsv.v = hsv.v.clamp(0.72, 0.86);
    hsv_to_rgb(hsv)
}

/// 合并主色相桶及左右各一个邻桶（避免同一色相被切到两个桶导致取样偏色）。
fn cluster_color(bins: &[HueBin; HUE_BINS], peak: usize) -> Option<(f32, f32, f32)> {
    let mut total = HueBin::default();
    for (offset, factor) in [(-1isize, 0.55f64), (0, 1.0), (1, 0.55)] {
        let index = (peak as isize + offset).rem_euclid(HUE_BINS as isize) as usize;
        let bin = bins[index];
        let weight = bin.weight * factor;
        if weight <= 0.0 {
            continue;
        }
        total.weight += weight;
        total.sum_r += bin.sum_r * factor;
        total.sum_g += bin.sum_g * factor;
        total.sum_b += bin.sum_b * factor;
    }
    total.color()
}

/// 从预乘 BGRA 像素中提取封面主题色（主色 + 辅助色）。
///
/// 无彩色/透明/尺寸非法时返回 `None`。
pub fn extract_accent_bgra(pixels: &[u8], width: u32, height: u32) -> Option<CoverAccent> {
    if width == 0 || height == 0 {
        return None;
    }
    let expected = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    if pixels.len() < expected {
        return None;
    }
    let pixel_count = (width as usize) * (height as usize);
    let stride = (((pixel_count / 6000).max(1)) as f64)
        .sqrt()
        .round()
        .max(1.0) as usize;
    let mut bins = [HueBin::default(); HUE_BINS];
    let mut y = 0usize;
    while y < height as usize {
        let mut x = 0usize;
        while x < width as usize {
            let index = (y * width as usize + x) * 4;
            let alpha = pixels[index + 3];
            if alpha >= 128 {
                let inv = 255.0 / alpha.max(1) as f32;
                let b = (pixels[index] as f32 * inv).clamp(0.0, 255.0) / 255.0;
                let g = (pixels[index + 1] as f32 * inv).clamp(0.0, 255.0) / 255.0;
                let r = (pixels[index + 2] as f32 * inv).clamp(0.0, 255.0) / 255.0;
                let hsv = rgb_to_hsv(r, g, b);
                if hsv.s >= 0.18 && hsv.v >= 0.12 && hsv.v <= 0.97 {
                    let brightness_weight = (1.0 - (hsv.v - 0.55).abs() * 1.1).max(0.2) as f64;
                    let weight = (hsv.s as f64).powf(1.5) * brightness_weight;
                    let bin =
                        ((hsv.h.rem_euclid(1.0) * HUE_BINS as f32) as usize).min(HUE_BINS - 1);
                    bins[bin].add(r, g, b, weight);
                }
            }
            x += stride;
        }
        y += stride;
    }

    // 邻域平滑后寻找局部峰，按权重从高到低排序。
    let mut smoothed = [0.0f64; HUE_BINS];
    for index in 0..HUE_BINS {
        let prev = bins[(index + HUE_BINS - 1) % HUE_BINS].weight;
        let next = bins[(index + 1) % HUE_BINS].weight;
        smoothed[index] = bins[index].weight + (prev + next) * 0.55;
    }
    let mut peaks: Vec<usize> = (0..HUE_BINS)
        .filter(|&index| {
            let value = smoothed[index];
            if value <= 0.0 {
                return false;
            }
            let prev = smoothed[(index + HUE_BINS - 1) % HUE_BINS];
            let next = smoothed[(index + 1) % HUE_BINS];
            value >= prev && value >= next
        })
        .collect();
    if peaks.is_empty() {
        let max_index = (0..HUE_BINS).max_by(|&a, &b| {
            bins[a]
                .weight
                .partial_cmp(&bins[b].weight)
                .unwrap_or(std::cmp::Ordering::Equal)
        })?;
        if bins[max_index].weight <= 0.5 {
            return None;
        }
        peaks.push(max_index);
    }
    let total_weight: f64 = bins.iter().map(|bin| bin.weight).sum();
    if total_weight <= 0.5 {
        return None;
    }
    peaks.sort_by(|&a, &b| {
        smoothed[b]
            .partial_cmp(&smoothed[a])
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let primary_peak = peaks[0];
    let (pr, pg, pb) = cluster_color(&bins, primary_peak)?;
    let primary = normalize_accent(pr, pg, pb);

    let secondary_peak = peaks.iter().copied().find(|&peak| {
        let raw_distance = (peak as isize - primary_peak as isize).unsigned_abs() as usize;
        let distance = raw_distance.min(HUE_BINS - raw_distance);
        distance >= 4 && bins[peak].weight >= total_weight * 0.06
    });
    let secondary = match secondary_peak.and_then(|peak| cluster_color(&bins, peak)) {
        Some((sr, sg, sb)) => normalize_accent(sr, sg, sb),
        None => {
            // 没有明显第二色相：在主色相上偏移约 30° 并略微提亮，形成协调的双色渐变。
            let primary_hsv = rgb_to_hsv(
                primary[0] as f32 / 255.0,
                primary[1] as f32 / 255.0,
                primary[2] as f32 / 255.0,
            );
            let shifted = Hsv {
                h: (primary_hsv.h + 0.085).rem_euclid(1.0),
                s: (primary_hsv.s + 0.04).min(0.92),
                v: (primary_hsv.v + 0.05).min(0.88),
            };
            hsv_to_rgb(shifted)
        }
    };

    Some(CoverAccent { primary, secondary })
}

/// 从 `ImageData` 提取封面主题色。
pub fn extract_image_accent(image: &ImageData) -> Option<CoverAccent> {
    extract_accent_bgra(&image.pixels, image.width, image.height)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_bgra(width: u32, height: u32, r: u8, g: u8, b: u8) -> Vec<u8> {
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        for chunk in pixels.chunks_exact_mut(4) {
            chunk[0] = b;
            chunk[1] = g;
            chunk[2] = r;
            chunk[3] = 255;
        }
        pixels
    }

    #[test]
    fn extracts_saturated_cover_color_and_rejects_gray() {
        let blue = extract_accent_bgra(&solid_bgra(16, 16, 24, 80, 220), 16, 16).unwrap();
        assert!(blue.primary[2] > blue.primary[0] && blue.primary[2] > blue.primary[1]);
        assert!(blue.primary[2] >= 160);
        assert_ne!(blue.primary, blue.secondary);
        assert!(extract_accent_bgra(&solid_bgra(16, 16, 128, 128, 128), 16, 16).is_none());
        assert!(extract_accent_bgra(&solid_bgra(16, 16, 250, 250, 250), 16, 16).is_none());
        assert!(extract_accent_bgra(&[], 16, 16).is_none());
        assert!(extract_accent_bgra(&[0u8; 8], 0, 16).is_none());
    }

    #[test]
    fn picks_dominant_hue_and_secondary_instead_of_muddy_average() {
        // 70% 青色背景 + 30% 红色衣服：按全图平均会得到灰蓝色；
        // 色相簇算法应保留青色为主色、红色为辅助色。
        let (width, height) = (20u32, 20u32);
        let mut pixels = solid_bgra(width, height, 20, 200, 215);
        for y in 12..height as usize {
            for x in 4..16usize {
                let index = (y * width as usize + x) * 4;
                pixels[index] = 40;
                pixels[index + 1] = 50;
                pixels[index + 2] = 220;
            }
        }
        let accent = extract_accent_bgra(&pixels, width, height).unwrap();
        assert!(accent.primary[1] > 120 && accent.primary[2] > 120);
        assert!(accent.primary[0] < accent.primary[1]);
        assert!(accent.secondary[0] > accent.secondary[2]);
    }

    #[test]
    fn different_covers_produce_visibly_different_palettes() {
        let blue = extract_accent_bgra(&solid_bgra(16, 16, 24, 80, 220), 16, 16).unwrap();
        let warm = extract_accent_bgra(&solid_bgra(16, 16, 220, 90, 40), 16, 16).unwrap();
        assert!(blue.primary[2] > blue.primary[0] + 60);
        assert!(warm.primary[0] > warm.primary[2] + 60);
        let max_channel = blue.primary.iter().copied().max().unwrap();
        let min_channel = blue.primary.iter().copied().min().unwrap();
        assert!(max_channel >= 170);
        assert!(max_channel - min_channel >= 100);
    }

    #[test]
    fn ignores_transparent_corners() {
        let mut pixels = solid_bgra(16, 16, 230, 60, 40);
        for chunk in pixels.chunks_exact_mut(4).take(30) {
            chunk[3] = 0;
            chunk[0] = 0;
            chunk[1] = 0;
            chunk[2] = 0;
        }
        let red = extract_accent_bgra(&pixels, 16, 16).unwrap();
        assert!(red.primary[0] > red.primary[1] && red.primary[0] > red.primary[2]);
    }
}
