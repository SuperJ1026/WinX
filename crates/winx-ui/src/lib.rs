//! WinX UI：面向 Windows 的高性能原生界面框架。
//!
//! `winx-ui` 只封装可复用的 UI 基础设施，不包含任何业务状态或配置：
//! 使用 Direct2D + DirectWrite 在独立 UI 线程的透明分层窗口上逐像素绘制与合成，
//! 不使用 Tauri / WebView / HTML 渲染。
//!
//! # 模块
//!
//! - [`gfx`]：Direct2D + DirectWrite 绘制封装（[`Gfx`]、[`Color`]、[`Rect`]、[`Font`]、
//!   [`ImageData`]、[`SurfaceTone`]、[`Gfx::draw_soft_shadow`]、[`render_to_png`]）。
//! - [`window`]：分层窗口运行时（[`LayeredApp`] trait、[`WindowEnv`]、[`LayeredWindow`]、
//!   [`WindowSpec`]、[`WindowInit`]、[`WorkArea`]、[`cursor_monitor_info`]、[`WM_UI_QUIT`]）。
//!
//! # 架构与性能模型
//!
//! 1. **独立 UI 线程 + 分层窗口**：每个界面由 [`LayeredWindow::spawn`] 创建
//!    `WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE` 窗口，
//!    不占任务栏、不抢焦点、透明像素穿透鼠标。
//! 2. **固定透明画布**：[`LayeredApp::canvas_size`] 声明的逻辑画布（DIP）按当前显示器 DPI
//!    换算为 32 位预乘 alpha 的 BGRA DIB；[`LayeredApp::draw`] 把整帧画入固定画布，再由
//!    `UpdateLayeredWindow` 一次合成到屏幕。动画期间不改变窗口大小、位置或区域，不触发重新布局。
//! 3. **vsync 弹性动画循环**：静止时 UI 线程阻塞在 `GetMessageW`，零绘制/零轮询；输入、
//!    定时器或跨线程消息调用 [`WindowEnv::request_animation`] 后进入动画循环：
//!    处理积压消息 → [`LayeredApp::frame`] 步进状态 → 重绘 → `DwmFlush` 对齐刷新。
//!    [`LayeredApp::frame`] 返回 `false` 后渲染最后一帧并回到阻塞消息循环。
//! 4. **预建资源与缓存**：[`Gfx`] 在创建时一次性建立文字格式、纯色/渐变/柔光画刷；
//!    绘制热路径不重建 Direct2D 资源。[`ImageData`] 使用多条目位图缓存（按 `id` 命中、LRU 淘汰），
//!    [`Gfx::draw_soft_shadow`] 使用 SDF 半分辨率 alpha 掩码位图缓存，避免多层阴影色带。
//! 5. **静态分发**：运行时通过泛型 `LayeredApp` 静态调用回调，不装箱、不做 trait object
//!    动态分发；消息与帧循环数据结构固定，绑定层只做坐标换算。
//! 6. **DPI 与多屏**：Per-Monitor V2 DPI 感知；显示前与 `WM_DPICHANGED` / `WM_DISPLAYCHANGE`
//!    时读取光标所在显示器工作区并对齐，表面尺寸变化时重建 [`Gfx`] 并通知
//!    [`LayeredApp::on_surface_changed`]。
//! 7. **输入与定时器**：[`LayeredApp::hit_test`] 决定命中区域（其余像素透明穿透）；
//!    运行时统一管理鼠标捕获、离开追踪、右键回调与 64 个 Win32 定时器，隐藏窗口时自动注销定时器。
//!
//! # 实现一个新的分层界面
//!
//! 1. 定义应用状态结构体并实现 [`LayeredApp`]：至少提供 `canvas_size`、`window_origin`、
//!    `draw`、`frame`、`hit_test`；按需实现鼠标、定时器、`on_message` 等回调。
//! 2. 用 [`LayeredWindow::spawn`] 创建窗口（每个 `LayeredApp` 类型使用唯一的
//!    [`WindowSpec::class_name`]），闭包在 UI 线程 `WM_CREATE` 期间创建状态，可启动持有
//!    [`WindowInit::hwnd`] 的工作线程。
//! 3. 窗口创建后默认隐藏；从工作线程或句柄用 [`LayeredWindow::post`] 投递自定义 `WM_APP + N`
//!    消息，在 [`LayeredApp::on_message`] 中调用 `env.request_show()` /
//!    `env.request_animation()` 显示并驱动动画。
//! 4. 保持回调轻量：不要在 UI 线程回调里阻塞等待锁、I/O 或其它线程；重任务放到工作线程，
//!    完成后投递消息唤醒 UI 线程。
//! 5. 动画结束后确认 [`LayeredApp::frame`] 返回 `false`；稀疏更新使用
//!    [`WindowEnv::ensure_timer`] 触发单帧重绘，避免静止时仍保持 60fps 循环。
//!
//! # 生命周期与线程
//!
//! - [`LayeredWindow::spawn`] 在调用线程等待窗口创建完成（上限 5 秒），返回后窗口处于隐藏态，
//!   UI 线程继续在后台运行消息循环。
//! - [`LayeredWindow::shutdown`]（以及 `Drop`）向 UI 线程发送 [`WM_UI_QUIT`] 销毁窗口并 `join`
//!   线程；它是幂等的，但**不能**在 UI 线程回调内部调用（会等待自身）。
//! - [`WindowEnv`] 引用及其中的 `Gfx` 只在回调期间有效；不要跨帧保存或跨线程使用。
//! - UI 线程初始化 COM STA、设定 Per-Monitor DPI 感知，并使用单线程 Direct2D 工厂；
//!   因此 [`Gfx`] 也必须在同一 UI 线程创建和使用。
//!
//! # 离屏渲染与测试
//!
//! - [`render_to_png`] 使用 WIC 位图目标渲染 PNG，不创建窗口，适合预览图、设计校验与 CI 截图；
//!   传入的闭包拿到与运行时相同的 [`Gfx`] 绘制 API。
//! - [`Gfx::new_layered`] 可创建内存分层目标，配合 [`Gfx::sample_alpha`] 在单元测试中校验
//!   透明边角、投影渐变与图像缓存。
//! - [`cursor_monitor_info`] 可独立测试显示器工作区与 DPI 读取。
//!
//! # 快速示例
//!
//! ```no_run
//! use winx_ui::{
//!     Color, Gfx, LayeredApp, LayeredWindow, Rect, WindowEnv, WindowSpec,
//! };
//!
//! struct Pill;
//!
//! impl LayeredApp for Pill {
//!     fn canvas_size(&self, _env: &WindowEnv) -> (f32, f32) {
//!         (240.0, 64.0)
//!     }
//!
//!     fn window_origin(&self, _env: &WindowEnv, _pixel_size: (i32, i32)) -> (i32, i32) {
//!         (100, 100)
//!     }
//!
//!     fn draw(&self, gfx: &Gfx) {
//!         gfx.fill_round_rect(
//!             Rect::new(8.0, 8.0, 224.0, 48.0),
//!             24.0,
//!             Color::rgb(0x111827),
//!         );
//!     }
//!
//!     fn frame(&mut self, _env: &mut WindowEnv, _elapsed_ms: f64) -> bool {
//!         false
//!     }
//!
//!     fn hit_test(&self, point: (f32, f32)) -> bool {
//!         point.0 >= 8.0 && point.0 <= 232.0 && point.1 >= 8.0 && point.1 <= 56.0
//!     }
//! }
//!
//! let window = LayeredWindow::spawn(
//!     "pill-ui",
//!     WindowSpec {
//!         class_name: "ExamplePillWindow",
//!         title: "Pill",
//!         initial_canvas: (240.0, 64.0),
//!         click_through: false,
//!     },
//!     |_init| Ok(Pill),
//! )
//! .expect("failed to spawn layered window");
//! window.shutdown();
//! ```

#![deny(missing_docs)]

#[cfg(target_os = "windows")]
pub mod gfx;
#[cfg(target_os = "windows")]
pub mod window;

#[cfg(target_os = "windows")]
pub use gfx::{
    render_to_png, Color, Font, Gfx, GlowKind, ImageData, Rect, SurfaceTone, TextAlign,
    TextMetrics, VAlign,
};
#[cfg(target_os = "windows")]
pub use window::{
    cursor_monitor_info, LayeredApp, LayeredWindow, WindowEnv, WindowInit, WindowSpec, WorkArea,
    WM_UI_QUIT,
};
