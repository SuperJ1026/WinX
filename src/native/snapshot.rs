//! 离屏渲染预览：不创建窗口，把灵动岛/Toast 场景交给 winx-ui 画到 WIC 位图并保存 PNG。

use std::path::Path;

use winx_ui::gfx::Color;
use winx_ui::render_to_png;

use super::toast_ui::{self, ToastUi, CANVAS_H as TOAST_CANVAS_H, CANVAS_W as TOAST_CANVAS_W};
use super::ui::{UiState, CANVAS_H, CANVAS_W};

pub fn render_preview_png(path: &Path, mode: &str, scale: f32) -> Result<(), String> {
    if matches!(
        mode,
        "lyrics" | "lyrics-light" | "lyrics-decrypt" | "lyrics-hover"
    ) {
        return super::lyrics_overlay::render_preview_png(path, scale, mode);
    }
    let scale = scale.clamp(0.75, 3.0);
    let pixel_width = (CANVAS_W * scale).round().max(1.0) as u32;
    let pixel_height = (CANVAS_H * scale).round().max(1.0) as u32;
    render_to_png(path, pixel_width, pixel_height, 96.0 * scale, |gfx| {
        let mut ui = UiState::preview(mode);
        // 预览用桌面底色，便于观察胶囊投影与半透明质感。
        let background = if mode.starts_with("light-") {
            Color::rgb(0xEDE6DB)
        } else {
            Color::rgb(0x1D1813)
        };
        gfx.clear(background);
        ui.prepare_preview(gfx);
        ui.draw(gfx);
    })
}

/// 离屏渲染原生 Toast 卡片预览（含排队胶囊），不会弹出窗口。
pub fn render_toast_preview_png(path: &Path, scale: f32, light: bool) -> Result<(), String> {
    let scale = scale.clamp(0.75, 3.0);
    let pixel_width = (TOAST_CANVAS_W * scale).round().max(1.0) as u32;
    let pixel_height = (TOAST_CANVAS_H * scale).round().max(1.0) as u32;
    render_to_png(path, pixel_width, pixel_height, 96.0 * scale, |gfx| {
        let (items, anchor) = toast_ui::preview_items();
        let mut toast = ToastUi::new();
        toast.set_theme(light);
        toast.sync_items(items, anchor, TOAST_CANVAS_H, gfx);
        for _ in 0..40 {
            if !toast.step(0.016) {
                break;
            }
        }
        gfx.clear(if light {
            Color::rgb(0xEDE6DB)
        } else {
            Color::rgb(0x1D1813)
        });
        toast.draw(gfx);
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use winx_ui::Gfx;

    #[test]
    fn layered_surface_keeps_transparent_corners_and_opaque_island() {
        let width = CANVAS_W as u32;
        let height = CANVAS_H as u32;
        let gfx = Gfx::new_layered(width, height, 96.0).unwrap();

        let expanded = UiState::preview("expanded");
        gfx.begin_draw();
        gfx.clear(Color::new(0.0, 0.0, 0.0, 0.0));
        expanded.draw(&gfx);
        assert!(gfx.end_draw().is_ok());
        // 画布角落完全透明，面板中心不透明。
        assert!(gfx.sample_alpha(0, 0).unwrap() < 4);
        assert!(gfx.sample_alpha(width - 1, height - 1).unwrap() < 4);
        assert!(gfx.sample_alpha(width / 2, height / 2 - 20).unwrap() > 120);

        let collapsed = UiState::preview("collapsed");
        gfx.begin_draw();
        gfx.clear(Color::new(0.0, 0.0, 0.0, 0.0));
        collapsed.draw(&gfx);
        assert!(gfx.end_draw().is_ok());
        // 收起态只保留贴顶的紧凑胶囊，下方画布透明。
        assert!(gfx.sample_alpha(width / 2, 80).unwrap() < 4);
        assert!(gfx.sample_alpha(width / 2, 16).unwrap() > 120);

        // 灵动岛内歌词收起态：胶囊向两侧加宽，仍贴顶且下方透明。
        let mut lyric = UiState::preview("media-collapsed-lyrics");
        gfx.begin_draw();
        gfx.clear(Color::new(0.0, 0.0, 0.0, 0.0));
        lyric.prepare_preview(&gfx);
        lyric.draw(&gfx);
        assert!(gfx.end_draw().is_ok());
        assert!(gfx.sample_alpha(width / 2, 80).unwrap() < 4);
        assert!(gfx.sample_alpha(width / 2 - 100, 16).unwrap() > 80);
    }
}
