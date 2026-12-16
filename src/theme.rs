//! 主题状态与 WinX 调色板。
//!
//! 外部调用方可通过 `set_theme_mode` 写入解析后的主题（light / dark / system）；
//! WinX 灵动岛、设置面板与原生 Toast 在各自 UI 线程检查主题版本并重绘。
//! 默认按 Windows `AppsUseLightTheme` 系统主题工作，并可由 `run_standalone_gui` 周期性刷新。

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::OnceLock;

#[cfg(target_os = "windows")]
use crate::toast_api::WinxToastKind;
#[cfg(target_os = "windows")]
use winx_ui::gfx::{Color, SurfaceTone};

const MODE_SYSTEM: u8 = 0;
const MODE_LIGHT: u8 = 1;
const MODE_DARK: u8 = 2;

static INIT: OnceLock<()> = OnceLock::new();
static MODE: AtomicU8 = AtomicU8::new(MODE_SYSTEM);
static LIGHT: AtomicBool = AtomicBool::new(false);
static VERSION: AtomicU64 = AtomicU64::new(1);

fn ensure_init() {
    INIT.get_or_init(|| {
        LIGHT.store(system_is_light(), Ordering::Relaxed);
    });
}

fn set_light(light: bool) {
    let previous = LIGHT.swap(light, Ordering::Relaxed);
    if previous != light {
        VERSION.fetch_add(1, Ordering::Relaxed);
    }
}

/// 更新主题模式（`light` / `dark` / `system`）；返回是否识别该模式。
pub fn set_theme_mode(mode: &str) -> bool {
    ensure_init();
    let normalized = mode.trim().to_ascii_lowercase();
    let (light, stored) = match normalized.as_str() {
        "light" => (true, MODE_LIGHT),
        "dark" => (false, MODE_DARK),
        "system" => (system_is_light(), MODE_SYSTEM),
        _ => return false,
    };
    MODE.store(stored, Ordering::Relaxed);
    set_light(light);
    true
}

/// 处于 `system` 模式时重新读取 Windows 应用主题。
pub fn refresh_system_theme() {
    ensure_init();
    if MODE.load(Ordering::Relaxed) == MODE_SYSTEM {
        set_light(system_is_light());
    }
}

/// 当前主题模式名称：`light` / `dark` / `system`。
pub fn theme_mode() -> &'static str {
    match MODE.load(Ordering::Relaxed) {
        MODE_LIGHT => "light",
        MODE_DARK => "dark",
        _ => "system",
    }
}

/// 当前是否为亮色主题。
pub fn is_light() -> bool {
    ensure_init();
    LIGHT.load(Ordering::Relaxed)
}

/// 主题变化代次：UI 线程比较它来决定重绘。
pub fn theme_version() -> u64 {
    ensure_init();
    VERSION.load(Ordering::Relaxed)
}

#[cfg(target_os = "windows")]
fn system_is_light() -> bool {
    use windows::core::w;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};

    let mut value: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut value as *mut u32 as *mut core::ffi::c_void),
            Some(&mut size),
        )
    };
    status.0 == 0 && value != 0
}

#[cfg(not(target_os = "windows"))]
fn system_is_light() -> bool {
    false
}

/// 暗/亮主题的语义调色板；WinX 场景只通过它取颜色，避免散落硬编码。
#[cfg(target_os = "windows")]
#[derive(Clone, Copy, Debug)]
pub(crate) struct Palette {
    pub light: bool,
    pub text_primary: Color,
    pub text_secondary: Color,
    pub icon: Color,
    pub overlay_hex: u32,
    pub shadow_scale: f32,
    pub glow_scale: f32,
    pub art_tile_bg: Color,
    pub progress_thumb: Color,
    pub queue_dot: Color,
    pub lyric: Color,
}

#[cfg(target_os = "windows")]
impl Palette {
    /// 半透明叠层色：暗色主题用白色提亮，亮色主题用黑色加深。
    pub fn overlay(&self, alpha: f32) -> Color {
        Color::rgba(self.overlay_hex, alpha)
    }

    pub fn hover_text(&self, color: Color, hover: f32) -> Color {
        let hover = hover.clamp(0.0, 1.0);
        if self.light {
            color.mix(Color::rgb(0x000000), 0.12 * hover)
        } else {
            color.mix(Color::rgb(0xFFFFFF), 0.25 * hover)
        }
    }

    pub fn surface(&self) -> SurfaceTone {
        if self.light {
            SurfaceTone::Light
        } else {
            SurfaceTone::Dark
        }
    }

    pub fn kind_color(&self, kind: WinxToastKind) -> Color {
        if self.light {
            match kind {
                WinxToastKind::Info => Color::rgb(0x2563EB),
                WinxToastKind::Success => Color::rgb(0x15803D),
                WinxToastKind::Warning => Color::rgb(0xB45309),
                WinxToastKind::Error => Color::rgb(0xDC2626),
                WinxToastKind::Loading => Color::rgb(0xC2410C),
            }
        } else {
            match kind {
                WinxToastKind::Info => Color::rgb(0x5B9DFF),
                WinxToastKind::Success => Color::rgb(0x4ADE80),
                WinxToastKind::Warning => Color::rgb(0xFBBF24),
                WinxToastKind::Error => Color::rgb(0xF87171),
                WinxToastKind::Loading => Color::rgb(0xFB923C),
            }
        }
    }
}

/// 无封面/无来源图标时的默认品牌渐变（暖金 → 赤陶），避免蓝紫色调。
#[cfg(target_os = "windows")]
pub(crate) fn brand_accent() -> [[f32; 3]; 2] {
    [
        [
            0xC8 as f32 / 255.0,
            0x81 as f32 / 255.0,
            0x2D as f32 / 255.0,
        ],
        [
            0xAC as f32 / 255.0,
            0x4F as f32 / 255.0,
            0x35 as f32 / 255.0,
        ],
    ]
}

#[cfg(target_os = "windows")]
pub(crate) fn palette(light: bool) -> Palette {
    if light {
        Palette {
            light: true,
            text_primary: Color::rgb(0x1A1613),
            text_secondary: Color::rgb(0x6D635B),
            icon: Color::rgb(0x241D17),
            overlay_hex: 0x000000,
            shadow_scale: 1.25,
            glow_scale: 0.35,
            art_tile_bg: Color::rgba(0xF2EEE8, 0.96),
            progress_thumb: Color::rgb(0xB4611F),
            queue_dot: Color::rgb(0xB4611F),
            lyric: Color::rgb(0x9E4C1B),
        }
    } else {
        Palette {
            light: false,
            text_primary: Color::rgb(0xF7F3EC),
            text_secondary: Color::rgb(0xB8AFA3),
            icon: Color::rgb(0xFFFFFF),
            overlay_hex: 0xFFFFFF,
            shadow_scale: 1.0,
            glow_scale: 1.0,
            art_tile_bg: Color::rgba(0x0F0D0A, 0.94),
            progress_thumb: Color::rgb(0xFFFFFF),
            queue_dot: Color::rgb(0xE6B36C),
            lyric: Color::rgb(0xF0C68C),
        }
    }
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;

    #[test]
    fn light_and_dark_palettes_have_opposite_ink_and_surfaces() {
        let dark = palette(false);
        let light = palette(true);
        assert!(!dark.light && light.light);
        assert_ne!(dark.text_primary.to_d2d().r, light.text_primary.to_d2d().r);
        assert_eq!(dark.overlay_hex, 0xFFFFFF);
        assert_eq!(light.overlay_hex, 0x000000);
        assert_eq!(dark.surface(), SurfaceTone::Dark);
        assert_eq!(light.surface(), SurfaceTone::Light);
        assert_ne!(
            dark.kind_color(WinxToastKind::Success).r,
            light.kind_color(WinxToastKind::Success).r
        );
    }

    #[test]
    fn brand_accent_is_warm_gold_and_terracotta_not_blue_purple() {
        for color in brand_accent() {
            assert!(color[0] > color[2], "品牌主题色应为暖色系而非蓝紫色");
            assert!(color[0] > color[1] && color[1] > color[2]);
        }
        let light = palette(true);
        let dark = palette(false);
        assert!(light.lyric.r > light.lyric.b);
        assert!(dark.lyric.r > dark.lyric.b);
        assert!(light.queue_dot.r > light.queue_dot.b);
        assert!(dark.queue_dot.r > dark.queue_dot.b);
    }
}
