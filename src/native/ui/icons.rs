//! 极简矢量图标：只用 Direct2D 几何绘制，不依赖图标字体或位图。

use winx_ui::gfx::{Color, Gfx, Rect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Sparkle,
    Play,
    Pause,
    Previous,
    Next,
    Volume,
    VolumeMuted,
}

pub fn draw_icon(g: &Gfx, icon: Icon, rect: Rect, color: Color) {
    let k = rect.w.min(rect.h) / 24.0;
    let ox = rect.x + (rect.w - 24.0 * k) * 0.5;
    let oy = rect.y + (rect.h - 24.0 * k) * 0.5;
    let p = |x: f32, y: f32| (ox + x * k, oy + y * k);
    let poly = |points: &[(f32, f32)]| -> Vec<(f32, f32)> {
        points.iter().map(|&(x, y)| p(x, y)).collect()
    };
    let block = |x: f32, y: f32, w: f32, h: f32, r: f32| {
        g.fill_round_rect(
            Rect::new(ox + x * k, oy + y * k, w * k, h * k),
            r * k,
            color,
        );
    };

    match icon {
        Icon::Sparkle => {
            let star = star_points(12.0, 12.0, 9.2, 2.3, 8);
            g.fill_polygon(&poly(&star), color);
            let small = star_points(18.8, 5.2, 3.1, 0.95, 8);
            g.fill_polygon(&poly(&small), color.with_alpha(0.78));
        }
        Icon::Play => {
            g.fill_polygon(&poly(&[(8.5, 5.5), (18.5, 12.0), (8.5, 18.5)]), color);
        }
        Icon::Pause => {
            block(7.0, 6.0, 3.6, 12.0, 1.3);
            block(13.4, 6.0, 3.6, 12.0, 1.3);
        }
        Icon::Previous => {
            block(6.0, 6.0, 2.1, 12.0, 0.95);
            g.fill_polygon(&poly(&[(18.0, 6.0), (9.4, 12.0), (18.0, 18.0)]), color);
        }
        Icon::Next => {
            g.fill_polygon(&poly(&[(6.0, 6.0), (14.6, 12.0), (6.0, 18.0)]), color);
            block(15.9, 6.0, 2.1, 12.0, 0.95);
        }
        Icon::Volume => {
            let speaker = [
                (3.2, 9.4),
                (7.0, 9.4),
                (11.8, 5.3),
                (11.8, 18.7),
                (7.0, 14.6),
                (3.2, 14.6),
            ];
            g.fill_polygon(&poly(&speaker), color);
            g.fill_polygon(
                &poly(&arc_band(11.9, 12.0, 4.0, 1.65, -52.0, 52.0, 12)),
                color,
            );
            g.fill_polygon(
                &poly(&arc_band(11.9, 12.0, 7.2, 1.65, -48.0, 48.0, 14)),
                color,
            );
        }
        Icon::VolumeMuted => {
            let speaker = [
                (3.2, 9.4),
                (7.0, 9.4),
                (11.8, 5.3),
                (11.8, 18.7),
                (7.0, 14.6),
                (3.2, 14.6),
            ];
            g.fill_polygon(&poly(&speaker), color);
            g.fill_polygon(&poly(&rotated_bar(17.0, 12.0, 6.4, 1.8, 45.0)), color);
            g.fill_polygon(&poly(&rotated_bar(17.0, 12.0, 6.4, 1.8, -45.0)), color);
        }
    }
}

/// 以 `(cx, cy)` 为圆心、中线半径为 `radius`、线宽为 `thickness` 的圆弧带多边形。
fn arc_band(
    cx: f32,
    cy: f32,
    radius: f32,
    thickness: f32,
    start_deg: f32,
    end_deg: f32,
    segments: usize,
) -> Vec<(f32, f32)> {
    let mut points = Vec::with_capacity((segments + 1) * 2);
    let outer_radius = radius + thickness * 0.5;
    let inner_radius = radius - thickness * 0.5;
    for index in 0..=segments {
        let t = index as f32 / segments as f32;
        let angle = (start_deg + (end_deg - start_deg) * t).to_radians();
        points.push((
            cx + outer_radius * angle.cos(),
            cy + outer_radius * angle.sin(),
        ));
    }
    for index in (0..=segments).rev() {
        let t = index as f32 / segments as f32;
        let angle = (start_deg + (end_deg - start_deg) * t).to_radians();
        points.push((
            cx + inner_radius * angle.cos(),
            cy + inner_radius * angle.sin(),
        ));
    }
    points
}

fn rotated_bar(cx: f32, cy: f32, length: f32, thickness: f32, angle_deg: f32) -> Vec<(f32, f32)> {
    let angle = angle_deg.to_radians();
    let (cos, sin) = (angle.cos(), angle.sin());
    let half_l = length * 0.5;
    let half_t = thickness * 0.5;
    let corners = [
        (-half_l, -half_t),
        (half_l, -half_t),
        (half_l, half_t),
        (-half_l, half_t),
    ];
    corners
        .iter()
        .map(|&(x, y)| (cx + x * cos - y * sin, cy + x * sin + y * cos))
        .collect()
}

fn star_points(cx: f32, cy: f32, outer: f32, inner: f32, tips: usize) -> Vec<(f32, f32)> {
    let mut points = Vec::with_capacity(tips * 2);
    for index in 0..tips * 2 {
        let radius = if index % 2 == 0 { outer } else { inner };
        let angle =
            -std::f32::consts::FRAC_PI_2 + index as f32 * std::f32::consts::PI / tips as f32;
        points.push((cx + radius * angle.cos(), cy + radius * angle.sin()));
    }
    points
}
