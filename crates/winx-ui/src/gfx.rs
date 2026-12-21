//! Direct2D / DirectWrite 渲染基础层。
//!
//! 两套目标共用同一套绘制代码：
//! - 运行时：`ID2D1DCRenderTarget` 绑定 32 位预乘 alpha 的 BGRA DIB 内存 DC，
//!   交给窗口运行时用 `UpdateLayeredWindow` 做逐像素透明合成；
//! - 离屏预览：[`render_to_png`] 创建 `ID2D1RenderTarget` 绑定 WIC 位图并输出 PNG。
//!
//! # 坐标与像素格式
//!
//! - 所有布局、绘制、字号与圆角尺寸都使用 **DIP（设备无关像素）**；创建 [`Gfx`] 时传入的
//!   DPI 决定 DIP 到物理像素的缩放（`scale = dpi / 96.0`）。
//! - 绘制目标始终是 32 位预乘 alpha 的 **BGRA**（`B8G8R8A8_UNORM / PREMULTIPLIED`），
//!   原点在左上角。传入 [`Gfx::draw_image`] 的 [`ImageData`] 像素也必须按同样的字节顺序与
//!   预乘 alpha 准备。
//! - 窗口运行时使用固定画布：动画期间不改变画布/窗口尺寸，只在画布内做变换与重绘。
//!
//! # 资源与性能约定
//!
//! - 文字格式（[`Font`]）、纯色画刷、表面/强调色渐变画刷、柔光径向画刷都在 [`Gfx`] 创建时
//!   一次性建立，绘制热路径不重建 Direct2D 资源。
//! - [`ImageData`] 以 `id` 为键做多条目位图缓存（LRU）：同一帧绘制多张封面/头像或连续帧
//!   重绘同一张图像都不会重复上传。
//! - [`Gfx::draw_soft_shadow`] 把圆角矩形 SDF 软阴影生成半分辨率 alpha 掩码并缓存为位图，
//!   避免多层叠加造成色带，同时把动画中随尺寸变化的生成成本控制在低水平。
//! - [`Gfx::text`] 每个调用会把字符串编码为临时 UTF-16 缓冲；[`Gfx::fill_polygon`] 每次调用
//!   会创建路径几何。两者适合普通 UI 用量，不要在主循环里对大量动态图形逐帧调用。
//! - 文本测量（[`Gfx::measure_text`]）应在布局/数据变化时调用并缓存结果，避免每帧测量。
//!
//! # 绘制流程与示例
//!
//! [`Gfx`] 的标准一帧是：`begin_draw` → 可选 `clear` → 若干 `fill_*` / `stroke_*` /
//! `text` / `draw_image` / `draw_soft_shadow` → `end_draw`。在窗口运行时中这一流程由
//! [`crate::window::LayeredWindow`] 自动驱动；离屏预览可直接使用 [`render_to_png`]：
//!
//! ```no_run
//! use std::path::Path;
//! use winx_ui::{Color, Font, Rect, TextAlign, VAlign};
//!
//! winx_ui::render_to_png(Path::new("preview.png"), 320, 120, 96.0, |gfx| {
//!     gfx.fill_round_rect(
//!         Rect::new(16.0, 16.0, 288.0, 88.0),
//!         24.0,
//!         Color::rgb(0x111827),
//!     );
//!     gfx.text(
//!         "WinX",
//!         Font::Title,
//!         Rect::new(36.0, 36.0, 200.0, 48.0),
//!         Color::rgb(0xFFFFFF),
//!         TextAlign::Left,
//!         VAlign::Center,
//!     );
//! })
//! .unwrap();
//! ```

use std::cell::RefCell;
use std::path::Path;
use std::sync::Arc;

use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, RGBQUAD,
};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows_numerics::{Matrix3x2, Vector2};

/// 浮点 RGBA 颜色（分量范围 `0.0..=1.0`，非预乘）。
///
/// 绘制 API 接收该类型；由 Direct2D 在绘制到预乘目标时完成 alpha 预乘。
/// 构造时可使用 [`Color::rgb`] / [`Color::rgba`] 从 `0xRRGGBB` 十六进制快速创建。
#[derive(Clone, Copy, Debug)]
pub struct Color {
    /// 红色分量（0.0..=1.0）。
    pub r: f32,
    /// 绿色分量（0.0..=1.0）。
    pub g: f32,
    /// 蓝色分量（0.0..=1.0）。
    pub b: f32,
    /// 不透明度（0.0 透明，1.0 不透明）。
    pub a: f32,
}

impl Color {
    /// 用浮点 RGBA 分量创建颜色；`a` 为不透明度。
    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    /// 用 `0xRRGGBB` 十六进制创建不透明颜色（忽略更高的位）。
    pub fn rgb(hex: u32) -> Self {
        Self::rgba(hex, 1.0)
    }

    /// 用 `0xRRGGBB` 十六进制与显式不透明度创建颜色（忽略最高的 8 位）。
    pub fn rgba(hex: u32, alpha: f32) -> Self {
        Self {
            r: ((hex >> 16) & 0xff) as f32 / 255.0,
            g: ((hex >> 8) & 0xff) as f32 / 255.0,
            b: (hex & 0xff) as f32 / 255.0,
            a: alpha,
        }
    }

    /// 返回 RGB 不变、alpha 乘以 `alpha` 的颜色（参数会被限制在 `0.0..=1.0`）。
    pub fn with_alpha(self, alpha: f32) -> Self {
        Self {
            a: self.a * alpha.clamp(0.0, 1.0),
            ..self
        }
    }

    /// 与另一个颜色做线性插值：`t = 0` 返回 `self`，`t = 1` 返回 `other`（`t` 限制在 `0.0..=1.0`）。
    pub fn mix(self, other: Color, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        Self {
            r: self.r + (other.r - self.r) * t,
            g: self.g + (other.g - self.g) * t,
            b: self.b + (other.b - self.b) * t,
            a: self.a + (other.a - self.a) * t,
        }
    }

    /// 转换为 Direct2D 的浮点颜色结构（Direct2D 互操作/高级封装用）。
    pub fn to_d2d(self) -> D2D1_COLOR_F {
        D2D1_COLOR_F {
            r: self.r,
            g: self.g,
            b: self.b,
            a: self.a,
        }
    }
}

/// 预乘 alpha、紧凑排列的 BGRA 位图数据（由 [`Gfx::draw_image`] 缓存为 Direct2D 位图）。
///
/// 字节布局为每像素 4 字节 `[B, G, R, A]`，行优先且无行间填充；RGB 已按 A 预乘。
/// `id` 用来标识同一张图：一个 [`Gfx`] 按 `id` 维护多条目的 LRU 位图缓存，同一帧可交替绘制
/// 多张不同图像；换图时必须提供不同的 `id` 才会触发重新上传。
#[derive(Clone, Debug)]
pub struct ImageData {
    /// 图像标识（位图缓存键）；同一图像重绘时保持不变，换图时改变。
    pub id: u64,
    /// 像素宽度。
    pub width: u32,
    /// 像素高度。
    pub height: u32,
    /// 预乘 alpha 的 BGRA 像素；长度应至少为 `width * height * 4`。
    pub pixels: Arc<[u8]>,
}

impl ImageData {
    /// 用图像标识、像素尺寸与预乘 BGRA 像素创建图像数据。
    pub fn new(id: u64, width: u32, height: u32, pixels: Arc<[u8]>) -> Self {
        Self {
            id,
            width,
            height,
            pixels,
        }
    }

    /// 在像素数据上直接应用抗锯齿圆角 alpha 遮罩（乘所有通道，保持预乘关系）。
    ///
    /// `radius_ratio` 为圆角半径相对短边的比例（`0.0..=0.5`）：`0.5` 为胶囊/圆形，常用小圆角
    /// 如 `0.25`。处理后四角像素的 alpha 与颜色同步衰减，透明区域由目标底层背景透出；适合
    /// 一次性准备头像/封面等小图，绘制热路径无需额外蒙版或图层。像素长度不足时不做修改。
    pub fn round_corners(&mut self, radius_ratio: f32) {
        let expected = (self.width as usize)
            .checked_mul(self.height as usize)
            .and_then(|pixels| pixels.checked_mul(4));
        if self.width == 0
            || self.height == 0
            || expected.is_none_or(|expected| self.pixels.len() < expected)
        {
            return;
        }
        let pixels = Arc::make_mut(&mut self.pixels);
        let width = self.width as f32;
        let height = self.height as f32;
        let side = width.min(height);
        let radius = (side * radius_ratio.clamp(0.0, 0.5)).max(0.0);
        let half_w = width * 0.5;
        let half_h = height * 0.5;
        let inset_x = (half_w - radius).max(0.0);
        let inset_y = (half_h - radius).max(0.0);
        for y in 0..self.height {
            let qy = ((y as f32 + 0.5) - half_h).abs() - inset_y;
            for x in 0..self.width {
                let qx = ((x as f32 + 0.5) - half_w).abs() - inset_x;
                let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt()
                    + qx.max(qy).min(0.0)
                    - radius;
                let coverage = (0.5 - outside).clamp(0.0, 1.0);
                if coverage < 1.0 {
                    let index = ((y as usize) * (self.width as usize) + x as usize) * 4;
                    for channel in 0..4 {
                        pixels[index + channel] =
                            (pixels[index + channel] as f32 * coverage).round() as u8;
                    }
                }
            }
        }
    }
}

impl PartialEq for ImageData {
    /// 只比较 `id`：同一 id 视为同一张图，不逐字节比较像素。
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for ImageData {}

/// 轴对齐矩形（逻辑坐标，单位 DIP）。
#[derive(Clone, Copy, Debug)]
pub struct Rect {
    /// 左上角 X 坐标。
    pub x: f32,
    /// 左上角 Y 坐标。
    pub y: f32,
    /// 宽度。
    pub w: f32,
    /// 高度。
    pub h: f32,
}

impl Rect {
    /// 用左上角坐标与宽高创建矩形。
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    /// 右边界坐标（`x + w`）。
    pub fn right(self) -> f32 {
        self.x + self.w
    }

    /// 下边界坐标（`y + h`）。
    pub fn bottom(self) -> f32 {
        self.y + self.h
    }

    /// 四边向内收缩 `dx`/`dy`；宽高不会小于 0。
    pub fn inset(self, dx: f32, dy: f32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            w: (self.w - dx * 2.0).max(0.0),
            h: (self.h - dy * 2.0).max(0.0),
        }
    }

    /// 判断点 `(x, y)` 是否在矩形内（边界包含在内）。
    pub fn contains(self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x <= self.right() && y <= self.bottom()
    }

    /// 返回平移 `(dx, dy)` 后的新矩形。
    pub fn offset(self, dx: f32, dy: f32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            ..self
        }
    }

    /// 转换为 Direct2D 矩形结构（Direct2D 互操作/高级封装用）。
    pub fn to_d2d(self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.x,
            top: self.y,
            right: self.right(),
            bottom: self.bottom(),
        }
    }
}

/// 预置的通用排版样式（字号为 DIP，字体族为 Microsoft YaHei UI）。
///
/// 枚举静态映射到预创建好的 DirectWrite 格式，绘制热路径不查表、不重新创建资源。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Font {
    /// 10.5 Normal，不换行
    Caption,
    /// 12 Normal，自动换行
    Body,
    /// 11.5 Normal，不换行
    BodyCompact,
    /// 11.5 SemiBold，不换行
    Label,
    /// 12 SemiBold，不换行
    Emphasis,
    /// 13 SemiBold，不换行
    Subtitle,
    /// 13.5 Medium，不换行
    SubtitleMedium,
    /// 13.5 SemiBold，自动换行
    Title,
    /// 14.5 SemiBold，不换行
    TitleLarge,
    /// 44 SemiBold，不换行
    Display,
}

/// 文本在布局矩形内的水平对齐方式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextAlign {
    /// 左对齐（DirectWrite leading）。
    Left,
    /// 水平居中。
    Center,
}

/// 文本在布局矩形内的垂直对齐方式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VAlign {
    /// 顶部对齐（DirectWrite near）。
    Top,
    /// 垂直居中。
    Center,
}

/// 文本排版测量结果（DIP）。
#[derive(Clone, Copy, Debug, Default)]
pub struct TextMetrics {
    /// 文本宽度（DirectWrite 度量中的 `widthIncludingTrailingWhitespace`）。
    pub width: f32,
    /// 文本高度。
    pub height: f32,
}

/// 预置径向柔光配色（用于在主体内部叠加玻璃高光）。
#[derive(Clone, Copy, Debug)]
pub enum GlowKind {
    /// 暖金柔光（品牌主色）。
    Warm,
    /// 赤陶暖光（辅助色）。
    Ember,
}

/// 界面表面材质色调：近黑玻璃（暗色主题）或浅色玻璃（亮色主题）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceTone {
    /// 近黑玻璃渐变，用于暗色主题。
    Dark,
    /// 浅色玻璃渐变，用于亮色主题。
    Light,
}

struct TextFormats {
    caption: IDWriteTextFormat,
    body: IDWriteTextFormat,
    body_compact: IDWriteTextFormat,
    label: IDWriteTextFormat,
    emphasis: IDWriteTextFormat,
    subtitle: IDWriteTextFormat,
    subtitle_medium: IDWriteTextFormat,
    title: IDWriteTextFormat,
    title_large: IDWriteTextFormat,
    display: IDWriteTextFormat,
}

impl TextFormats {
    fn get(&self, font: Font) -> &IDWriteTextFormat {
        match font {
            Font::Caption => &self.caption,
            Font::Body => &self.body,
            Font::BodyCompact => &self.body_compact,
            Font::Label => &self.label,
            Font::Emphasis => &self.emphasis,
            Font::Subtitle => &self.subtitle,
            Font::SubtitleMedium => &self.subtitle_medium,
            Font::Title => &self.title,
            Font::TitleLarge => &self.title_large,
            Font::Display => &self.display,
        }
    }
}

struct LayerSurface {
    mem_dc: HDC,
    bitmap: HBITMAP,
    old_bitmap: HGDIOBJ,
    dc_target: Option<ID2D1DCRenderTarget>,
    #[cfg_attr(not(test), allow(dead_code))]
    bits: *mut core::ffi::c_void,
    pixel_width: u32,
    pixel_height: u32,
}

impl Drop for LayerSurface {
    fn drop(&mut self) {
        self.dc_target = None;
        unsafe {
            let _ = SelectObject(self.mem_dc, self.old_bitmap);
            let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
            let _ = DeleteDC(self.mem_dc);
        }
    }
}

struct CachedImage {
    id: u64,
    bitmap: ID2D1Bitmap,
}

/// 每个 [`Gfx`] 最多缓存的图像位图数量；超出后按最久未使用顺序淘汰。
const MAX_CACHED_IMAGES: usize = 16;

struct CachedShadow {
    key: u64,
    bitmap: ID2D1Bitmap,
}

/// Direct2D / DirectWrite 绘制上下文。
///
/// 由 [`Gfx::new_layered`]（窗口运行时）或 [`render_to_png`]（离屏预览）创建；一个实例只服务
/// 于一个固定大小的渲染目标，并且只能在创建它的 UI 线程上使用（内部含单线程 Direct2D 工厂、
/// 文字格式、画刷与 `RefCell` 位图缓存）。
///
/// 一帧的典型顺序为： [`Gfx::begin_draw`] → （可选）[`Gfx::clear`] → 若干绘制调用 →
/// [`Gfx::end_draw`]。窗口运行时已经代为管理这一循环，应用只需在 [`crate::LayeredApp::draw`]
/// 中调用绘制方法。
///
/// 所有尺寸/坐标都是 DIP；内部资源在创建时一次性建立，绘制热路径不重建文字格式、画刷或渐变。
pub struct Gfx {
    factory: ID2D1Factory,
    dwrite: IDWriteFactory,
    target: Option<ID2D1RenderTarget>,
    layer: Option<LayerSurface>,
    formats: TextFormats,
    solid: ID2D1SolidColorBrush,
    surface_grad: ID2D1LinearGradientBrush,
    surface_light_grad: ID2D1LinearGradientBrush,
    accent_grad: ID2D1LinearGradientBrush,
    glow_warm: ID2D1RadialGradientBrush,
    glow_ember: ID2D1RadialGradientBrush,
    custom_accent_grad: RefCell<Option<(u64, ID2D1LinearGradientBrush)>>,
    custom_glow: RefCell<Option<(u64, ID2D1RadialGradientBrush)>>,
    image_cache: RefCell<Vec<CachedImage>>,
    shadow_cache: RefCell<Vec<CachedShadow>>,
    scale: f32,
}

impl Drop for Gfx {
    fn drop(&mut self) {
        // 先释放依赖目标的位图缓存/画刷缓存，再释放目标与 DIB/DC。
        self.custom_accent_grad.borrow_mut().take();
        self.custom_glow.borrow_mut().take();
        self.image_cache.borrow_mut().clear();
        self.shadow_cache.borrow_mut().clear();
        self.target = None;
        let layer = self.layer.take();
        drop(layer);
    }
}

fn color_rgba_key(color: Color) -> u32 {
    let channel = |value: f32| ((value.clamp(0.0, 1.0) * 255.0).round() as u32) & 0xff;
    (channel(color.r) << 24) | (channel(color.g) << 16) | (channel(color.b) << 8) | channel(color.a)
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn text_format(
    dwrite: &IDWriteFactory,
    size: f32,
    weight: DWRITE_FONT_WEIGHT,
    wrap: bool,
) -> Result<IDWriteTextFormat, String> {
    let family = wide("Microsoft YaHei UI");
    let locale = wide("zh-CN");
    let format = unsafe {
        dwrite
            .CreateTextFormat(
                PCWSTR(family.as_ptr()),
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                PCWSTR(locale.as_ptr()),
            )
            .map_err(|error| format!("创建文字格式失败：{error}"))?
    };
    unsafe {
        let _ = format.SetWordWrapping(if wrap {
            DWRITE_WORD_WRAPPING_WRAP
        } else {
            DWRITE_WORD_WRAPPING_NO_WRAP
        });
    }
    Ok(format)
}

fn linear_brush(
    target: &ID2D1RenderTarget,
    stops: &[(f32, Color)],
) -> Result<ID2D1LinearGradientBrush, String> {
    let gradient_stops: Vec<D2D1_GRADIENT_STOP> = stops
        .iter()
        .map(|(position, color)| D2D1_GRADIENT_STOP {
            position: *position,
            color: color.to_d2d(),
        })
        .collect();
    unsafe {
        let collection = target
            .CreateGradientStopCollection(&gradient_stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
            .map_err(|error| format!("创建渐变色标失败：{error}"))?;
        let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
            startPoint: Vector2::new(0.0, 0.0),
            endPoint: Vector2::new(1.0, 1.0),
        };
        target
            .CreateLinearGradientBrush(&props, None, &collection)
            .map_err(|error| format!("创建渐变画刷失败：{error}"))
    }
}

fn radial_brush(
    target: &ID2D1RenderTarget,
    inner: Color,
    outer: Color,
) -> Result<ID2D1RadialGradientBrush, String> {
    let gradient_stops = [
        D2D1_GRADIENT_STOP {
            position: 0.0,
            color: inner.to_d2d(),
        },
        D2D1_GRADIENT_STOP {
            position: 0.55,
            color: inner.mix(outer, 0.6).to_d2d(),
        },
        D2D1_GRADIENT_STOP {
            position: 1.0,
            color: outer.to_d2d(),
        },
    ];
    unsafe {
        let collection = target
            .CreateGradientStopCollection(&gradient_stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
            .map_err(|error| format!("创建径向渐变失败：{error}"))?;
        let props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
            center: Vector2::new(0.0, 0.0),
            gradientOriginOffset: Vector2::new(0.0, 0.0),
            radiusX: 1.0,
            radiusY: 1.0,
        };
        target
            .CreateRadialGradientBrush(&props, None, &collection)
            .map_err(|error| format!("创建径向画刷失败：{error}"))
    }
}

impl Gfx {
    /// 运行时分层窗口目标：绘制到 32 位预乘 alpha 的 DIB 内存 DC。
    ///
    /// - `pixel_width` / `pixel_height`：物理像素尺寸（最小为 1）；
    /// - `dpi`：渲染目标 DPI，决定 DIP 坐标到物理像素的缩放。
    ///
    /// 内部创建单线程 Direct2D 工厂与共享 DirectWrite 工厂；窗口运行时在 DPI/画布尺寸变化时
    /// 会复用已有工厂重建目标，避免重复创建工厂。绘制结果直接写入内存 DIB，由运行时通过
    /// `UpdateLayeredWindow` 上屏。
    pub fn new_layered(pixel_width: u32, pixel_height: u32, dpi: f32) -> Result<Self, String> {
        let (factory, dwrite) = create_factories()?;
        Self::new_layered_with_factories(factory, dwrite, pixel_width, pixel_height, dpi)
    }

    /// 使用已有工厂创建运行时分层窗口目标（窗口运行时内部使用）。
    pub(crate) fn new_layered_with_factories(
        factory: ID2D1Factory,
        dwrite: IDWriteFactory,
        pixel_width: u32,
        pixel_height: u32,
        dpi: f32,
    ) -> Result<Self, String> {
        let pixel_width = pixel_width.max(1);
        let pixel_height = pixel_height.max(1);
        let mem_dc = unsafe { CreateCompatibleDC(None) };
        if mem_dc.0.is_null() {
            return Err("创建内存设备上下文失败".to_string());
        }

        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: pixel_width as i32,
            biHeight: -(pixel_height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };
        bmi.bmiColors = [RGBQUAD::default()];

        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let bitmap = match unsafe {
            CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
        } {
            Ok(bitmap) => bitmap,
            Err(error) => {
                unsafe {
                    let _ = DeleteDC(mem_dc);
                }
                return Err(format!("创建分层窗口位图失败：{error}"));
            }
        };
        if bitmap.0.is_null() || bits.is_null() {
            unsafe {
                let _ = DeleteDC(mem_dc);
            }
            return Err("创建分层窗口位图返回空指针".to_string());
        }
        let old_bitmap = unsafe { SelectObject(mem_dc, HGDIOBJ(bitmap.0)) };

        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: dpi,
            dpiY: dpi,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        let dc_target = match unsafe { factory.CreateDCRenderTarget(&props) } {
            Ok(target) => target,
            Err(error) => {
                unsafe {
                    let _ = SelectObject(mem_dc, old_bitmap);
                    let _ = DeleteObject(HGDIOBJ(bitmap.0));
                    let _ = DeleteDC(mem_dc);
                }
                return Err(format!("创建 Direct2D DC 渲染目标失败：{error}"));
            }
        };
        let rect = RECT {
            left: 0,
            top: 0,
            right: pixel_width as i32,
            bottom: pixel_height as i32,
        };
        if let Err(error) = unsafe { dc_target.BindDC(mem_dc, &rect) } {
            drop(dc_target);
            unsafe {
                let _ = SelectObject(mem_dc, old_bitmap);
                let _ = DeleteObject(HGDIOBJ(bitmap.0));
                let _ = DeleteDC(mem_dc);
            }
            return Err(format!("绑定 Direct2D 渲染目标失败：{error}"));
        }
        let target: ID2D1RenderTarget = match dc_target.cast() {
            Ok(target) => target,
            Err(error) => {
                drop(dc_target);
                unsafe {
                    let _ = SelectObject(mem_dc, old_bitmap);
                    let _ = DeleteObject(HGDIOBJ(bitmap.0));
                    let _ = DeleteDC(mem_dc);
                }
                return Err(format!("转换 Direct2D DC 渲染目标失败：{error}"));
            }
        };
        let layer = LayerSurface {
            mem_dc,
            bitmap,
            old_bitmap,
            dc_target: Some(dc_target),
            bits,
            pixel_width,
            pixel_height,
        };
        Self::from_target(
            factory,
            dwrite,
            target,
            pixel_width,
            pixel_height,
            dpi,
            Some(layer),
        )
    }

    fn new_wic(
        factory: ID2D1Factory,
        dwrite: IDWriteFactory,
        wic: &IWICImagingFactory,
        pixel_width: u32,
        pixel_height: u32,
        dpi: f32,
    ) -> Result<(Self, IWICBitmap), String> {
        let pixel_width = pixel_width.max(1);
        let pixel_height = pixel_height.max(1);
        let bitmap = unsafe {
            wic.CreateBitmap(
                pixel_width,
                pixel_height,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapCacheOnLoad,
            )
            .map_err(|error| format!("创建 WIC 位图失败：{error}"))?
        };
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: dpi,
            dpiY: dpi,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        let target = unsafe {
            factory
                .CreateWicBitmapRenderTarget(&bitmap, &props)
                .map_err(|error| format!("创建 WIC 渲染目标失败：{error}"))?
        };
        let gfx = Self::from_target(
            factory,
            dwrite,
            target,
            pixel_width,
            pixel_height,
            dpi,
            None,
        )?;
        Ok((gfx, bitmap))
    }

    fn from_target(
        factory: ID2D1Factory,
        dwrite: IDWriteFactory,
        target: ID2D1RenderTarget,
        pixel_width: u32,
        pixel_height: u32,
        dpi: f32,
        layer: Option<LayerSurface>,
    ) -> Result<Self, String> {
        let formats = TextFormats {
            caption: text_format(&dwrite, 10.5, DWRITE_FONT_WEIGHT_NORMAL, false)?,
            body: text_format(&dwrite, 12.0, DWRITE_FONT_WEIGHT_NORMAL, true)?,
            body_compact: text_format(&dwrite, 11.5, DWRITE_FONT_WEIGHT_NORMAL, false)?,
            label: text_format(&dwrite, 11.5, DWRITE_FONT_WEIGHT_SEMI_BOLD, false)?,
            emphasis: text_format(&dwrite, 12.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, false)?,
            subtitle: text_format(&dwrite, 13.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, false)?,
            subtitle_medium: text_format(&dwrite, 13.5, DWRITE_FONT_WEIGHT_MEDIUM, false)?,
            title: text_format(&dwrite, 13.5, DWRITE_FONT_WEIGHT_SEMI_BOLD, true)?,
            title_large: text_format(&dwrite, 14.5, DWRITE_FONT_WEIGHT_SEMI_BOLD, false)?,
            display: text_format(&dwrite, 44.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, false)?,
        };

        let white = Color::new(1.0, 1.0, 1.0, 1.0);
        let solid = unsafe {
            target
                .CreateSolidColorBrush(&white.to_d2d(), None)
                .map_err(|error| format!("创建纯色画刷失败：{error}"))?
        };
        let surface_grad = linear_brush(
            &target,
            &[
                (0.0, Color::rgba(0x12110F, 0.985)),
                (0.5, Color::rgba(0x080706, 0.98)),
                (1.0, Color::rgba(0x020202, 0.975)),
            ],
        )?;
        let surface_light_grad = linear_brush(
            &target,
            &[
                (0.0, Color::rgba(0xFFFDF9, 0.985)),
                (0.5, Color::rgba(0xF6F2EC, 0.985)),
                (1.0, Color::rgba(0xEAE4DA, 0.98)),
            ],
        )?;
        let accent_grad = linear_brush(
            &target,
            &[
                (0.0, Color::rgb(0xC8812D)),
                (0.55, Color::rgb(0xBE6A33)),
                (1.0, Color::rgb(0xAC4F35)),
            ],
        )?;
        let glow_warm = radial_brush(
            &target,
            Color::rgba(0xD08A2C, 0.30),
            Color::rgba(0xD08A2C, 0.0),
        )?;
        let glow_ember = radial_brush(
            &target,
            Color::rgba(0xB8583A, 0.18),
            Color::rgba(0xB8583A, 0.0),
        )?;

        let _ = (pixel_width, pixel_height);
        let scale = (dpi / 96.0).max(0.25);
        Ok(Self {
            factory,
            dwrite,
            target: Some(target),
            layer,
            formats,
            solid,
            surface_grad,
            surface_light_grad,
            accent_grad,
            glow_warm,
            glow_ember,
            custom_accent_grad: RefCell::new(None),
            custom_glow: RefCell::new(None),
            image_cache: RefCell::new(Vec::new()),
            shadow_cache: RefCell::new(Vec::new()),
            scale,
        })
    }

    fn rt(&self) -> &ID2D1RenderTarget {
        self.target.as_ref().expect("render target alive")
    }

    /// 返回分层表面底层的 GDI 内存 DC（仅分层目标可用，WIC 离屏目标返回 `None`）。
    ///
    /// 窗口运行时把它交给 `UpdateLayeredWindow` 上屏；应用绘制代码不应直接使用。
    pub fn mem_dc(&self) -> Option<HDC> {
        self.layer.as_ref().map(|layer| layer.mem_dc)
    }

    /// 开始一帧绘制：重新绑定 DIB 并调用 `BeginDraw`，同时把变换重置为单位矩阵。
    ///
    /// 每帧必须与 [`Gfx::end_draw`] 成对调用；窗口运行时会在 `draw` 回调前后自动调用。
    pub fn begin_draw(&self) {
        if let Some(layer) = &self.layer {
            if let Some(dc) = &layer.dc_target {
                let rect = RECT {
                    left: 0,
                    top: 0,
                    right: layer.pixel_width as i32,
                    bottom: layer.pixel_height as i32,
                };
                unsafe {
                    let _ = dc.BindDC(layer.mem_dc, &rect);
                }
            }
        }
        let rt = self.rt();
        unsafe {
            rt.BeginDraw();
            let _ = rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            let _ = rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        }
        self.reset_transform();
    }

    /// 结束一帧并提交绘制。
    ///
    /// 返回 `EndDraw` 的错误结果；调用方通常可以忽略，窗口运行时若收到错误会重建表面并重试。
    pub fn end_draw(&self) -> windows::core::Result<()> {
        unsafe { self.rt().EndDraw(None, None) }
    }

    /// 把当前变换恢复为单位矩阵（之后绘制使用画布 DIP 坐标）。
    pub fn reset_transform(&self) {
        let identity = Matrix3x2 {
            M11: 1.0,
            M12: 0.0,
            M21: 0.0,
            M22: 1.0,
            M31: 0.0,
            M32: 0.0,
        };
        unsafe {
            self.rt().SetTransform(&identity);
        }
    }

    /// 设置 2D 仿射变换：先按 `(sx, sy)` 缩放，再平移 `(dx, dy)`。
    ///
    /// 之后的形状、文字、图像与阴影绘制都应用该变换，适用于按压/缩放/位移动画。
    /// 它只影响绘制结果，不影响应用的命中测试；轴对齐裁剪（[`Gfx::push_clip`]）仍在目标空间生效。
    pub fn set_transform(&self, sx: f32, sy: f32, dx: f32, dy: f32) {
        let transform = Matrix3x2 {
            M11: sx,
            M12: 0.0,
            M21: 0.0,
            M22: sy,
            M31: dx,
            M32: dy,
        };
        unsafe {
            self.rt().SetTransform(&transform);
        }
    }

    /// 用指定颜色清空整个渲染目标；分层窗口通常传入全透明颜色。
    pub fn clear(&self, color: Color) {
        let color = color.to_d2d();
        unsafe {
            let _ = self.rt().Clear(Some(&color));
        }
    }

    fn set_solid(&self, color: Color) {
        unsafe {
            self.solid.SetColor(&color.to_d2d());
        }
    }

    /// 用纯色填充轴对齐矩形。
    pub fn fill_rect(&self, rect: Rect, color: Color) {
        self.set_solid(color);
        let rect = rect.to_d2d();
        unsafe {
            self.rt().FillRectangle(&rect, &self.solid);
        }
    }

    /// 用纯色填充圆角矩形；`radius` 为圆角半径（DIP）。
    pub fn fill_round_rect(&self, rect: Rect, radius: f32, color: Color) {
        self.set_solid(color);
        let rounded = rounded_rect(rect, radius);
        unsafe {
            self.rt().FillRoundedRectangle(&rounded, &self.solid);
        }
    }

    /// 用指定线宽描边圆角矩形；线条以矩形边界为中心向两侧展开。
    pub fn stroke_round_rect(&self, rect: Rect, radius: f32, color: Color, width: f32) {
        self.set_solid(color);
        let rounded = rounded_rect(rect, radius);
        unsafe {
            self.rt()
                .DrawRoundedRectangle(&rounded, &self.solid, width, None::<&ID2D1StrokeStyle>);
        }
    }

    /// 绘制一条直线段（坐标为 DIP，`width` 为线宽）。
    pub fn line(&self, x1: f32, y1: f32, x2: f32, y2: f32, color: Color, width: f32) {
        self.set_solid(color);
        unsafe {
            self.rt().DrawLine(
                Vector2::new(x1, y1),
                Vector2::new(x2, y2),
                &self.solid,
                width,
                None::<&ID2D1StrokeStyle>,
            );
        }
    }

    /// 用纯色填充闭合多边形（`points` 至少 3 个顶点）。
    ///
    /// 每次调用会临时创建 Direct2D 路径几何与 sink，适合图标等静态/低频绘制；
    /// 不要在每个动画帧中对大量多边形重复调用。
    pub fn fill_polygon(&self, points: &[(f32, f32)], color: Color) {
        if points.len() < 3 {
            return;
        }
        self.set_solid(color);
        let Ok(geometry) = (unsafe { self.factory.CreatePathGeometry() }) else {
            return;
        };
        let Ok(sink) = (unsafe { geometry.Open() }) else {
            return;
        };
        unsafe {
            sink.SetFillMode(D2D1_FILL_MODE_WINDING);
            sink.BeginFigure(
                Vector2::new(points[0].0, points[0].1),
                D2D1_FIGURE_BEGIN_FILLED,
            );
            for &(x, y) in &points[1..] {
                sink.AddLine(Vector2::new(x, y));
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            let _ = sink.Close();
            let _ = self
                .rt()
                .FillGeometry(&geometry, &self.solid, None::<&ID2D1Brush>);
        }
    }

    /// 深色玻璃质感主体渐变（保留旧 API，等价于 `fill_surface_round_rect_tone(..., SurfaceTone::Dark)`）。
    pub fn fill_surface_round_rect(&self, rect: Rect, radius: f32, opacity: f32) {
        self.fill_surface_round_rect_tone(rect, radius, opacity, SurfaceTone::Dark);
    }

    /// 按主题材质填充圆角表面（[`SurfaceTone::Dark`] 近黑玻璃 / [`SurfaceTone::Light`] 浅色玻璃）。
    ///
    /// 渐变为左上到右下的对角线性渐变，`opacity` 同时缩放整个表面的不透明度。
    pub fn fill_surface_round_rect_tone(
        &self,
        rect: Rect,
        radius: f32,
        opacity: f32,
        tone: SurfaceTone,
    ) {
        let brush = match tone {
            SurfaceTone::Dark => &self.surface_grad,
            SurfaceTone::Light => &self.surface_light_grad,
        };
        unsafe {
            brush.SetStartPoint(Vector2::new(rect.x, rect.y));
            brush.SetEndPoint(Vector2::new(rect.right(), rect.bottom()));
            brush.SetOpacity(opacity.clamp(0.0, 1.0));
            let rounded = rounded_rect(rect, radius);
            self.rt().FillRoundedRectangle(&rounded, brush);
            brush.SetOpacity(1.0);
        }
    }

    /// 用品牌强调色渐变（紫 → 蓝 → 青）填充圆角矩形；用于主按钮、品牌图标与进度填充。
    pub fn fill_accent_round_rect(&self, rect: Rect, radius: f32, opacity: f32) {
        unsafe {
            self.accent_grad.SetStartPoint(Vector2::new(rect.x, rect.y));
            self.accent_grad
                .SetEndPoint(Vector2::new(rect.right(), rect.bottom()));
            self.accent_grad.SetOpacity(opacity.clamp(0.0, 1.0));
            let rounded = rounded_rect(rect, radius);
            self.rt().FillRoundedRectangle(&rounded, &self.accent_grad);
            self.accent_grad.SetOpacity(1.0);
        }
    }

    /// 用自定义双色线性渐变填充圆角矩形。
    ///
    /// 用于让媒体主按钮/进度填充跟随专辑封面的主色；渐变画刷按颜色缓存，
    /// 同一组颜色只创建一次，换歌/换色时才重建（不在静态帧热路径重建）。
    pub fn fill_gradient_round_rect(
        &self,
        rect: Rect,
        radius: f32,
        opacity: f32,
        start: Color,
        end: Color,
    ) {
        let key = ((color_rgba_key(start) as u64) << 32) | color_rgba_key(end) as u64;
        let needs_build = match self.custom_accent_grad.borrow().as_ref() {
            Some((cached_key, _)) => *cached_key != key,
            None => true,
        };
        if needs_build {
            let Ok(brush) = linear_brush(self.rt(), &[(0.0, start), (1.0, end)]) else {
                return;
            };
            *self.custom_accent_grad.borrow_mut() = Some((key, brush));
        }
        let cache = self.custom_accent_grad.borrow();
        let Some((_, brush)) = cache.as_ref() else {
            return;
        };
        unsafe {
            brush.SetStartPoint(Vector2::new(rect.x, rect.y));
            brush.SetEndPoint(Vector2::new(rect.right(), rect.bottom()));
            brush.SetOpacity(opacity.clamp(0.0, 1.0));
            let rounded = rounded_rect(rect, radius);
            self.rt().FillRoundedRectangle(&rounded, brush);
            brush.SetOpacity(1.0);
        }
    }

    /// 叠加指定色相的椭圆径向柔光（由颜色派生内圈 0.34 透明度到外圈 0 的径向渐变）。
    ///
    /// 与 [`Gfx::glow`] 一样只负责叠加，不裁剪边界；径向画刷按 RGB 缓存，供媒体封面主色
    /// 自适应柔光使用，避免每帧重复创建渐变资源。
    pub fn glow_tinted(&self, cx: f32, cy: f32, rx: f32, ry: f32, color: Color, opacity: f32) {
        let key = color_rgba_key(Color::new(color.r, color.g, color.b, 1.0)) as u64;
        let needs_build = match self.custom_glow.borrow().as_ref() {
            Some((cached_key, _)) => *cached_key != key,
            None => true,
        };
        if needs_build {
            let inner = Color::new(color.r, color.g, color.b, 0.34);
            let outer = Color::new(color.r, color.g, color.b, 0.0);
            let Ok(brush) = radial_brush(self.rt(), inner, outer) else {
                return;
            };
            *self.custom_glow.borrow_mut() = Some((key, brush));
        }
        let cache = self.custom_glow.borrow();
        let Some((_, brush)) = cache.as_ref() else {
            return;
        };
        unsafe {
            brush.SetCenter(Vector2::new(cx, cy));
            brush.SetGradientOriginOffset(Vector2::new(0.0, 0.0));
            brush.SetRadiusX(rx);
            brush.SetRadiusY(ry);
            brush.SetOpacity(opacity.clamp(0.0, 1.0));
            self.rt().FillEllipse(
                &D2D1_ELLIPSE {
                    point: Vector2::new(cx, cy),
                    radiusX: rx,
                    radiusY: ry,
                },
                brush,
            );
            brush.SetOpacity(1.0);
        }
    }

    /// 叠加椭圆径向柔光（`cx/cy` 中心、`rx/ry` 半径，单位 DIP）。
    ///
    /// 柔光会作为当前绘制层直接叠加到目标上；调用方应保证它位于不透明主体/圆角裁剪内部，
    /// 避免亮色或 alpha 区域溢出胶囊轮廓。`opacity` 为整体强度。
    pub fn glow(&self, cx: f32, cy: f32, rx: f32, ry: f32, kind: GlowKind, opacity: f32) {
        let brush = match kind {
            GlowKind::Warm => &self.glow_warm,
            GlowKind::Ember => &self.glow_ember,
        };
        unsafe {
            brush.SetCenter(Vector2::new(cx, cy));
            brush.SetGradientOriginOffset(Vector2::new(0.0, 0.0));
            brush.SetRadiusX(rx);
            brush.SetRadiusY(ry);
            brush.SetOpacity(opacity.clamp(0.0, 1.0));
            self.rt().FillEllipse(
                &D2D1_ELLIPSE {
                    point: Vector2::new(cx, cy),
                    radiusX: rx,
                    radiusY: ry,
                },
                brush,
            );
            brush.SetOpacity(1.0);
        }
    }

    /// 压入轴对齐裁剪矩形（DIP），与 [`Gfx::pop_clip`] 成对使用。
    ///
    /// 裁剪区域按目标空间生效（不受当前变换影响），可嵌套但受 Direct2D 层数限制。
    pub fn push_clip(&self, rect: Rect) {
        let rect = rect.to_d2d();
        unsafe {
            let _ = self
                .rt()
                .PushAxisAlignedClip(&rect, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }
    }

    /// 弹出最近一次 [`Gfx::push_clip`] 压入的裁剪区域。
    pub fn pop_clip(&self) {
        unsafe {
            self.rt().PopAxisAlignedClip();
        }
    }

    /// 使用预置排版样式在矩形内绘制单行或自动换行文本。
    ///
    /// 使用灰度文字抗锯齿，超出矩形的部分按裁剪处理；`align` 与 `valign` 决定在 `rect`
    /// 内的对齐方式。每个调用会产生一次 UTF-16 编码的临时缓冲；静态布局请在外部缓存测量结果。
    pub fn text(
        &self,
        text: &str,
        font: Font,
        rect: Rect,
        color: Color,
        align: TextAlign,
        valign: VAlign,
    ) {
        let format = self.formats.get(font);
        let d2d_align = match align {
            TextAlign::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
            TextAlign::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
        };
        let d2d_valign = match valign {
            VAlign::Top => DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
            VAlign::Center => DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        };
        let units: Vec<u16> = text.encode_utf16().collect();
        if units.is_empty() {
            return;
        }
        let layout = rect.to_d2d();
        unsafe {
            let _ = format.SetTextAlignment(d2d_align);
            let _ = format.SetParagraphAlignment(d2d_valign);
            self.solid.SetColor(&color.to_d2d());
            self.rt().DrawText(
                &units,
                format,
                &layout,
                &self.solid,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    /// 用 DirectWrite 测量文本在最大宽度 `max_width` 下的排版尺寸（DIP）。
    ///
    /// 仅在布局/数据变化时调用并缓存结果；通知卡片动态高度、按钮宽度等静态文本不应在每帧重测。
    pub fn measure_text(&self, text: &str, font: Font, max_width: f32) -> TextMetrics {
        let units: Vec<u16> = text.encode_utf16().collect();
        if units.is_empty() {
            return TextMetrics::default();
        }
        let format = self.formats.get(font);
        unsafe {
            let Ok(layout) =
                self.dwrite
                    .CreateTextLayout(&units, format, max_width.max(1.0), 100_000.0)
            else {
                return TextMetrics::default();
            };
            let mut metrics = DWRITE_TEXT_METRICS::default();
            if layout.GetMetrics(&mut metrics).is_err() {
                return TextMetrics::default();
            }
            TextMetrics {
                width: metrics.widthIncludingTrailingWhitespace,
                height: metrics.height,
            }
        }
    }

    /// 测量单行文本宽度（不限制宽度，单位 DIP）；`text_width` 等价于以 `100_000.0` 宽度调用测量。
    pub fn text_width(&self, text: &str, font: Font) -> f32 {
        self.measure_text(text, font, 100_000.0).width
    }

    /// 绘制预乘 alpha 的 BGRA 图像，`opacity` 缩放整体不透明度。
    ///
    /// 多条目位图缓存（按 [`ImageData::id`] 索引，最多 16 张，LRU 淘汰）：首次绘制某张图时把
    /// `image.pixels` 上传为 Direct2D 位图，之后同一帧交替绘制多张图或连续帧重绘都会直接
    /// `DrawBitmap`（线性插值，把整张位图拉伸进 `rect`）。`width/height` 为 0 或像素长度不足时
    /// 忽略本次绘制。
    pub fn draw_image(&self, image: &ImageData, rect: Rect, opacity: f32) {
        let expected = (image.width as usize) * (image.height as usize) * 4;
        if image.width == 0 || image.height == 0 || image.pixels.len() < expected {
            return;
        }
        let mut cache = self.image_cache.borrow_mut();
        if let Some(index) = cache.iter().position(|cached| cached.id == image.id) {
            if index + 1 != cache.len() {
                let cached = cache.remove(index);
                cache.push(cached);
            }
        } else {
            let properties = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
            };
            let size = D2D_SIZE_U {
                width: image.width,
                height: image.height,
            };
            let result = unsafe {
                self.rt().CreateBitmap(
                    size,
                    Some(image.pixels.as_ptr() as *const core::ffi::c_void),
                    image.width * 4,
                    &properties,
                )
            };
            match result {
                Ok(bitmap) => {
                    if cache.len() >= MAX_CACHED_IMAGES {
                        cache.remove(0);
                    }
                    cache.push(CachedImage {
                        id: image.id,
                        bitmap,
                    });
                }
                Err(_) => return,
            }
        }
        let Some(cached) = cache.last() else {
            return;
        };
        let dest = rect.to_d2d();
        unsafe {
            let _ = self.rt().DrawBitmap(
                &cached.bitmap,
                Some(&dest),
                opacity.clamp(0.0, 1.0),
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        }
    }

    /// 读取分层表面指定**物理像素**的 alpha 值（0-255）；仅用于测试/调试。
    ///
    /// 离屏 WIC 目标或越界坐标返回 `None`。注意这里的坐标是物理像素，不是 DIP。
    pub fn sample_alpha(&self, x: u32, y: u32) -> Option<u8> {
        let layer = self.layer.as_ref()?;
        if x >= layer.pixel_width || y >= layer.pixel_height {
            return None;
        }
        let offset = ((y * layer.pixel_width + x) * 4 + 3) as usize;
        let alpha = unsafe { *(layer.bits as *const u8).add(offset) };
        Some(alpha)
    }

    /// 绘制圆角矩形的柔和投影（SDF 软边 alpha 掩码 + 位图缓存，无分层色带）。
    ///
    /// - `rect` / `radius`：被投影形状的逻辑矩形与圆角半径（DIP）。掩码覆盖整个圆角矩形
    ///   （形状内部 alpha 最高），应在绘制主体**之前**调用，让主体覆盖内部，只露出外部软边与
    ///   下方偏移；
    /// - `blur`：软边过渡总宽度（DIP），阴影向形状外延伸约 `blur / 2`；
    /// - `offset_y`：阴影向下偏移（DIP）；
    /// - `opacity`：阴影整体不透明度（`0.0..=1.0`）。
    ///
    /// 掩码由圆角矩形符号距离场（SDF）生成并缓存为 `ID2D1Bitmap`；缓存键包含形状宽高、圆角、
    /// 模糊、偏移与生成比例。静态卡片不会重复生成；动画中形状尺寸变化时会重建掩码。
    /// 为降低每帧生成成本，掩码按最终像素的一半（最低 0.5x、最高 1x）生成再线性放大；软边渐变
    /// 视觉上无差别。缓存最多保留 12 个不同形状。绘制时只按 `opacity` 缩放位图，所以淡入淡出
    /// 无需重新生成掩码。
    pub fn draw_soft_shadow(
        &self,
        rect: Rect,
        radius: f32,
        blur: f32,
        offset_y: f32,
        opacity: f32,
    ) {
        let opacity = opacity.clamp(0.0, 1.0);
        if rect.w <= 0.0 || rect.h <= 0.0 || opacity <= 0.002 {
            return;
        }
        let blur = blur.max(0.5);
        let pad = blur * 0.5 + 2.0;
        // 软边阴影是低频渐变，按最终像素一半（最低 0.5x、最高 1x）生成掩码再线性放大，
        // 视觉无差别但 CPU 生成成本降到 1/4；动画中每帧改变尺寸时也能保持低开销。
        let gen_scale = (self.scale * 0.5).clamp(0.5, 1.0);
        let blur_bits = blur.to_bits() as u64;
        let offset_bits = offset_y.to_bits() as u64;
        let radius_bits = radius.max(0.0).to_bits() as u64;
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        {
            use std::hash::Hash;
            rect.w.to_bits().hash(&mut hasher);
            rect.h.to_bits().hash(&mut hasher);
            radius_bits.hash(&mut hasher);
            blur_bits.hash(&mut hasher);
            offset_bits.hash(&mut hasher);
            gen_scale.to_bits().hash(&mut hasher);
        }
        let key = {
            use std::hash::Hasher;
            hasher.finish()
        };
        if !self
            .shadow_cache
            .borrow()
            .iter()
            .any(|item| item.key == key)
        {
            let logical_w = rect.w + pad * 2.0;
            let logical_h = rect.h + pad * 2.0;
            let pixel_w = (logical_w * gen_scale).ceil().max(1.0) as u32;
            let pixel_h = (logical_h * gen_scale).ceil().max(1.0) as u32;
            let mut pixels = vec![0u8; (pixel_w as usize) * (pixel_h as usize) * 4];
            let half_w = rect.w * 0.5;
            let half_h = rect.h * 0.5;
            let radius = radius.clamp(0.0, half_w.min(half_h));
            let inset_x = (half_w - radius).max(0.0);
            let inset_y = (half_h - radius).max(0.0);
            let center_x = pad + half_w;
            let center_y = pad + half_h;
            let blur = blur.max(0.001);
            let inv_scale = 1.0 / gen_scale;
            for py in 0..pixel_h {
                let local_y = (py as f32 + 0.5) * inv_scale;
                let qy = (local_y - center_y).abs() - inset_y;
                for px in 0..pixel_w {
                    let local_x = (px as f32 + 0.5) * inv_scale;
                    let qx = (local_x - center_x).abs() - inset_x;
                    let outside_x = qx.max(0.0);
                    let outside_y = qy.max(0.0);
                    let sd = (outside_x * outside_x + outside_y * outside_y).sqrt()
                        + qx.max(qy).min(0.0)
                        - radius;
                    let t = ((sd + blur * 0.5) / blur).clamp(0.0, 1.0);
                    let alpha = (1.0 - t * t * (3.0 - 2.0 * t)) * 255.0;
                    let index = ((py as usize) * (pixel_w as usize) + px as usize) * 4;
                    pixels[index + 3] = alpha.round() as u8;
                }
            }
            let properties = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0 * gen_scale,
                dpiY: 96.0 * gen_scale,
            };
            let size = D2D_SIZE_U {
                width: pixel_w,
                height: pixel_h,
            };
            let result = unsafe {
                self.rt().CreateBitmap(
                    size,
                    Some(pixels.as_ptr() as *const core::ffi::c_void),
                    pixel_w * 4,
                    &properties,
                )
            };
            if let Ok(bitmap) = result {
                let mut cache = self.shadow_cache.borrow_mut();
                if cache.len() >= 12 {
                    cache.remove(0);
                }
                cache.push(CachedShadow { key, bitmap });
            }
        }
        let cache = self.shadow_cache.borrow();
        let Some(entry) = cache.iter().find(|item| item.key == key) else {
            return;
        };
        let pixel_w = ((rect.w + pad * 2.0) * gen_scale).ceil().max(1.0);
        let pixel_h = ((rect.h + pad * 2.0) * gen_scale).ceil().max(1.0);
        let dest = Rect::new(
            rect.x - pad,
            rect.y - pad + offset_y,
            pixel_w / gen_scale,
            pixel_h / gen_scale,
        )
        .to_d2d();
        unsafe {
            let _ = self.rt().DrawBitmap(
                &entry.bitmap,
                Some(&dest),
                opacity,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        }
    }
}

pub(crate) fn create_factories() -> Result<(ID2D1Factory, IDWriteFactory), String> {
    let factory: ID2D1Factory = unsafe {
        D2D1CreateFactory(
            windows::Win32::Graphics::Direct2D::D2D1_FACTORY_TYPE_SINGLE_THREADED,
            None,
        )
    }
    .map_err(|error| format!("创建 Direct2D 工厂失败：{error}"))?;
    let dwrite: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }
        .map_err(|error| format!("创建 DirectWrite 工厂失败：{error}"))?;
    Ok((factory, dwrite))
}

/// 离屏渲染 PNG（WIC 位图目标）：不创建窗口，适合预览图、设计校验与测试。
///
/// 参数：
/// - `path`：输出 PNG 路径；父目录不存在时会自动创建；
/// - `pixel_width` / `pixel_height`：输出位图像素尺寸；
/// - `dpi`：渲染目标 DPI（DIP 缩放依据），并写入 PNG 分辨率元数据；
/// - `draw`：绘制回调，运行时已创建 [`Gfx`]、调用 `begin_draw` 并以全透明清空目标；回调内
///   直接调用绘制方法即可，不需要也不能再次 `begin_draw`/`end_draw`。
///
/// 函数会在当前线程初始化 COM（STA，若此前未初始化则在结束时反初始化），使用 WIC
/// `IWICImagingFactory` 编码 PNG。出错时返回可读的中文错误字符串。
pub fn render_to_png<F>(
    path: &Path,
    pixel_width: u32,
    pixel_height: u32,
    dpi: f32,
    draw: F,
) -> Result<(), String>
where
    F: FnOnce(&Gfx),
{
    let pixel_width = pixel_width.max(1);
    let pixel_height = pixel_height.max(1);

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("创建输出目录失败：{error}"))?;
        }
    }

    let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().is_ok() };
    let result = (|| -> Result<(), String> {
        let (factory, dwrite) = create_factories()?;
        let wic: IWICImagingFactory = unsafe {
            CoCreateInstance(
                &CLSID_WICImagingFactory,
                None::<&windows::core::IUnknown>,
                CLSCTX_INPROC_SERVER,
            )
        }
        .map_err(|error| format!("创建 WIC 工厂失败：{error}"))?;
        let (gfx, bitmap) = Gfx::new_wic(factory, dwrite, &wic, pixel_width, pixel_height, dpi)?;
        gfx.begin_draw();
        gfx.clear(Color::new(0.0, 0.0, 0.0, 0.0));
        draw(&gfx);
        if let Err(error) = gfx.end_draw() {
            return Err(format!("渲染结束失败：{error}"));
        }
        encode_png(&wic, &bitmap, pixel_width, pixel_height, dpi, path)
    })();
    if initialized {
        unsafe {
            CoUninitialize();
        }
    }
    result
}

fn encode_png(
    wic: &IWICImagingFactory,
    bitmap: &IWICBitmap,
    width: u32,
    height: u32,
    dpi: f32,
    path: &Path,
) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;

    let wide_path: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let stream = wic
            .CreateStream()
            .map_err(|error| format!("创建 PNG 流失败：{error}"))?;
        stream
            .InitializeFromFilename(PCWSTR(wide_path.as_ptr()), 0x4000_0000)
            .map_err(|error| format!("打开输出文件失败：{error}"))?;
        let encoder = wic
            .CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())
            .map_err(|error| format!("创建 PNG 编码器失败：{error}"))?;
        encoder
            .Initialize(&stream, WICBitmapEncoderNoCache)
            .map_err(|error| format!("初始化 PNG 编码器失败：{error}"))?;

        let mut frame: Option<IWICBitmapFrameEncode> = None;
        let mut options: Option<windows::Win32::System::Com::StructuredStorage::IPropertyBag2> =
            None;
        encoder
            .CreateNewFrame(&mut frame, &mut options)
            .map_err(|error| format!("创建 PNG 帧失败：{error}"))?;
        let frame = frame.ok_or_else(|| "PNG 编码器没有返回帧".to_string())?;
        frame
            .Initialize(options.as_ref())
            .map_err(|error| format!("初始化 PNG 帧失败：{error}"))?;
        frame
            .SetSize(width, height)
            .map_err(|error| format!("设置 PNG 尺寸失败：{error}"))?;
        frame
            .SetResolution(dpi as f64, dpi as f64)
            .map_err(|error| format!("设置 PNG DPI 失败：{error}"))?;
        let mut pixel_format = GUID_WICPixelFormat32bppPBGRA;
        frame
            .SetPixelFormat(&mut pixel_format)
            .map_err(|error| format!("设置 PNG 像素格式失败：{error}"))?;
        let source: IWICBitmapSource = bitmap
            .cast()
            .map_err(|error| format!("转换 WIC 位图源失败：{error}"))?;
        frame
            .WriteSource(&source, std::ptr::null())
            .map_err(|error| format!("写入 PNG 像素失败：{error}"))?;
        frame
            .Commit()
            .map_err(|error| format!("提交 PNG 帧失败：{error}"))?;
        encoder
            .Commit()
            .map_err(|error| format!("提交 PNG 文件失败：{error}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layered_dib_keeps_transparent_corners_and_drawn_pixels() {
        let gfx = Gfx::new_layered(64, 64, 96.0).unwrap();
        gfx.begin_draw();
        gfx.clear(Color::new(0.0, 0.0, 0.0, 0.0));
        gfx.fill_round_rect(Rect::new(16.0, 16.0, 32.0, 32.0), 8.0, Color::rgb(0xC8812D));
        assert!(gfx.end_draw().is_ok());
        assert!(gfx.sample_alpha(0, 0).unwrap() < 4);
        assert!(gfx.sample_alpha(32, 32).unwrap() > 180);
    }

    #[test]
    fn layered_draws_and_reuses_cached_image() {
        let gfx = Gfx::new_layered(64, 64, 96.0).unwrap();
        let pixels: Arc<[u8]> = Arc::from([0u8, 0, 255, 255].repeat(4));
        let image = ImageData::new(7, 2, 2, pixels);
        for _ in 0..2 {
            gfx.begin_draw();
            gfx.clear(Color::new(0.0, 0.0, 0.0, 0.0));
            gfx.draw_image(&image, Rect::new(16.0, 16.0, 32.0, 32.0), 1.0);
            assert!(gfx.end_draw().is_ok());
            assert!(gfx.sample_alpha(0, 0).unwrap() < 4);
            assert!(gfx.sample_alpha(32, 32).unwrap() > 180);
        }
    }

    #[test]
    fn caches_multiple_images_for_alternating_draws() {
        let gfx = Gfx::new_layered(96, 64, 96.0).unwrap();
        let red = ImageData::new(11, 2, 2, Arc::from([0u8, 0, 255, 255].repeat(4)));
        let green = ImageData::new(12, 2, 2, Arc::from([0u8, 255, 0, 255].repeat(4)));
        for _ in 0..3 {
            gfx.begin_draw();
            gfx.clear(Color::new(0.0, 0.0, 0.0, 0.0));
            gfx.draw_image(&red, Rect::new(8.0, 8.0, 24.0, 24.0), 1.0);
            gfx.draw_image(&green, Rect::new(48.0, 8.0, 24.0, 24.0), 1.0);
            assert!(gfx.end_draw().is_ok());
        }
        assert_eq!(gfx.image_cache.borrow().len(), 2, "同一帧两张图应同时缓存");
        assert!(gfx.sample_alpha(16, 16).unwrap() > 180);
        assert!(gfx.sample_alpha(56, 16).unwrap() > 180);
    }

    #[test]
    fn round_corners_masks_edges_and_keeps_center() {
        let mut image = ImageData::new(13, 16, 16, Arc::from([255u8; 16 * 16 * 4]));
        image.round_corners(16.0 / 58.0);
        assert_eq!(image.pixels[0], 0, "左上角应被透明遮罩");
        assert_eq!(image.pixels[3], 0);
        let center = ((8 * 16 + 8) * 4) as usize;
        assert_eq!(image.pixels[center], 255, "中心应保持不透明");
        assert_eq!(image.pixels[center + 3], 255);
    }

    #[test]
    fn soft_shadow_alpha_fades_smoothly_outward() {
        let gfx = Gfx::new_layered(192, 160, 96.0).unwrap();
        gfx.begin_draw();
        gfx.clear(Color::new(0.0, 0.0, 0.0, 0.0));
        gfx.draw_soft_shadow(Rect::new(48.0, 40.0, 96.0, 48.0), 16.0, 24.0, 4.0, 0.5);
        assert!(gfx.end_draw().is_ok());

        let center = gfx.sample_alpha(96, 64).unwrap();
        let near = gfx.sample_alpha(148, 64).unwrap();
        let further = gfx.sample_alpha(152, 64).unwrap();
        let outside = gfx.sample_alpha(160, 64).unwrap();
        assert!(center > 110, "center={center}");
        assert!(near > 15 && near < center, "near={near} center={center}");
        assert!(
            further > 0 && further < near,
            "further={further} near={near}"
        );
        assert!(outside < 4, "outside={outside}");
        assert!(gfx.sample_alpha(0, 0).unwrap() < 4);
    }
}

fn rounded_rect(rect: Rect, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect: rect.to_d2d(),
        radiusX: radius,
        radiusY: radius,
    }
}
