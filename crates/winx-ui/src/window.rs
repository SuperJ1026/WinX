//! 高性能透明分层窗口运行时。
//!
//! 每个界面运行在独立 UI 线程：创建 `WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST |
//! WS_EX_NOACTIVATE` 窗口，不占任务栏、不抢前台焦点、透明像素穿透鼠标；[`WindowSpec::click_through`]
//! 可进一步添加 `WS_EX_TRANSPARENT` 让整个窗口完全鼠标穿透（适合顶层歌词/悬浮提示等纯展示层）。
//!
//! # 绘制与合成
//!
//! - 应用声明一个**固定逻辑画布**（[`LayeredApp::canvas_size`]，DIP）。运行时按当前显示器
//!   DPI 得到物理像素尺寸，创建 32 位预乘 alpha 的 DIB 与 [`Gfx`] 渲染目标。
//! - 每帧由 [`LayeredApp::draw`] 画入固定画布，再用 `UpdateLayeredWindow(ULW_ALPHA)` 把整块
//!   画布逐像素 alpha 合成到屏幕。动画期间不改变窗口尺寸、位置或窗口区域，只在画布内部做
//!   变换/重绘，因此不会触发窗口管理器重新布局。
//! - 画布左上角在屏幕上的物理像素位置由 [`LayeredApp::window_origin`] 决定，每次上屏前读取；
//!   典型用法是在工作区内居中、顶部对齐或停靠角落。
//!
//! # 帧循环与空闲策略
//!
//! - **静止时**：UI 线程阻塞在 `GetMessageW`，不渲染、不轮询，CPU 占用为 0。
//! - **动画由消息/输入/定时器触发**：回调里调用 [`WindowEnv::request_animation`] 后，运行时进入
//!   动画循环：`PeekMessage` 处理积压消息 → [`LayeredApp::frame`] 按 `elapsed_ms` 步进状态 →
//!   重绘 → `DwmFlush` 对齐显示器刷新节奏。
//! - [`LayeredApp::frame`] 返回 `true` 表示继续下一帧；返回 `false` 时仍会渲染这一帧，
//!   然后回到阻塞消息循环。**不要在静止界面里永远返回 `true`**，否则会持续占用 GPU/CPU。
//! - 稀疏更新（倒计时进度条、时钟、媒体位置）用定时器（[`WindowEnv::ensure_timer`]）触发
//!   单帧重绘，或在播放媒体/loading 流光时才保持连续帧。
//!
//! # 输入模型
//!
//! - `WM_NCHITTEST` 调用 [`LayeredApp::hit_test`]（画布 DIP 坐标）：返回 `true` 的像素区域
//!   接收鼠标并收到后续消息，返回 `false` 的区域为 `HTTRANSPARENT`，鼠标事件穿透到下层窗口。
//! - 窗口不激活（`WM_MOUSEACTIVATE` 返回 `MA_NOACTIVATE`），不抢焦点。
//! - 鼠标坐标从客户端物理像素换算为画布 DIP 后传给回调；左键按下时若
//!   [`LayeredApp::on_mouse_down`] 返回 `true`，运行时会 `SetCapture`，松开后自动释放，
//!   捕获丢失或主动释放时回调 [`LayeredApp::on_capture_changed`]。
//! - 右键通过 [`LayeredApp::on_right_click`] 回调（`WM_RBUTTONUP`），不会弹出系统上下文菜单。
//! - 鼠标离开窗口时回调 [`LayeredApp::on_mouse_leave`]。
//! - 鼠标滚轮通过 `WM_MOUSEWHEEL` 回调 [`LayeredApp::on_mouse_wheel`]（屏幕坐标换算为画布 DIP）。
//!
//! # DPI 与多显示器
//!
//! - [`cursor_monitor_info`] 读取鼠标所在显示器的工作区（物理像素）与有效 DPI。
//! - 显示窗口时（应用在 `request_show` 前通常会调用 [`WindowEnv::refresh_monitor`]）及收到
//!   `WM_DPICHANGED` / `WM_DISPLAYCHANGE` 时刷新显示器信息；工作区/DPI 变化会标记表面待重建，
//!   运行时在消息/帧之间重建
//!   分层表面（新 [`Gfx`]，清空位图缓存）并回调 [`LayeredApp::on_surface_changed`]。
//!   应用应把布局从 `env.canvas_size()` / `env.work()` / `env.scale()` 推导出来，不要缓存像素坐标。
//!
//! # 定时器与自定义消息
//!
//! - 定时器 ID 范围为 `0..64`；[`WindowEnv::ensure_timer`] 幂等且不会重置已有定时器间隔，
//!   要改间隔先 `kill_timer` 再注册。隐藏窗口（[`WindowEnv::hide_window`]）会注销全部定时器。
//! - 应用自定义消息使用 `WM_APP + N`（22 帧内）并通过 [`LayeredApp::on_message`] 处理；
//!   请避开 [`WM_UI_QUIT`] 保留值。工作线程可保存 [`WindowInit::hwnd`] / [`WindowEnv::hwnd`]
//!   后用 `PostMessageW` 投递消息，由 UI 线程读取共享状态并重绘。
//!
//! # 最小完整示例
//!
//! ```no_run
//! use winx_ui::{
//!     Color, Gfx, LayeredApp, LayeredWindow, Rect, WindowEnv, WindowSpec,
//! };
//!
//! struct Capsule {
//!     elapsed_ms: f32,
//! }
//!
//! impl LayeredApp for Capsule {
//!     fn canvas_size(&self, _env: &WindowEnv) -> (f32, f32) {
//!         (220.0, 60.0)
//!     }
//!
//!     fn window_origin(&self, env: &WindowEnv, pixel_size: (i32, i32)) -> (i32, i32) {
//!         let work = env.work();
//!         let x = work.left + ((work.right - work.left) - pixel_size.0) / 2;
//!         (x.max(work.left), work.top)
//!     }
//!
//!     fn draw(&self, gfx: &Gfx) {
//!         gfx.fill_round_rect(
//!             Rect::new(8.0, 8.0, 204.0, 44.0),
//!             22.0,
//!             Color::rgba(0x111827, 0.96),
//!         );
//!     }
//!
//!     fn frame(&mut self, _env: &mut WindowEnv, elapsed_ms: f64) -> bool {
//!         self.elapsed_ms += elapsed_ms as f32;
//!         self.elapsed_ms < 1000.0
//!     }
//!
//!     fn hit_test(&self, point: (f32, f32)) -> bool {
//!         point.0 >= 8.0 && point.0 <= 212.0 && point.1 >= 8.0 && point.1 <= 52.0
//!     }
//! }
//!
//! let window = LayeredWindow::spawn(
//!     "capsule-ui",
//!     WindowSpec {
//!         class_name: "DemoCapsuleWindow",
//!         title: "Demo Capsule",
//!         initial_canvas: (220.0, 60.0),
//!         click_through: false,
//!     },
//!     |_init| Ok(Capsule { elapsed_ms: 0.0 }),
//! )
//! .expect("spawn layered window");
//!
//! // 窗口创建后默认隐藏；需要在 UI 线程上通过自定义消息调用 env.request_show()，
//! // 真实应用可以把 `window.hwnd()` 传给工作线程或用 `window.post(WM_APP + 1, 0, 0)`。
//! window.shutdown();
//! ```

use std::ffi::c_void;
use std::sync::{mpsc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, GdiFlush, GetMonitorInfoW, MonitorFromPoint, ScreenToClient,
    AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION, HBRUSH, HMONITOR, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, PAINTSTRUCT,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    GetDpiForMonitor, GetDpiForSystem, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::gfx::{create_factories, Color, Gfx};

/// 窗口运行时保留消息：请求销毁窗口并退出 UI 线程（值为 `WM_APP + 0x7000`）。
///
/// 由 [`LayeredWindow::shutdown`] 投递；应用自定义 `WM_APP + N` 消息请避开该值。
pub const WM_UI_QUIT: u32 = WM_APP + 0x7000;
const WM_MOUSELEAVE_MSG: u32 = 0x02A3;

/// 显示器工作区（物理像素，已扣除任务栏/停靠栏）；`right`/`bottom` 为开区间边界。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkArea {
    /// 左边界 x 坐标（物理像素）。
    pub left: i32,
    /// 上边界 y 坐标（物理像素）。
    pub top: i32,
    /// 右边界 x 坐标（不包含，物理像素）。
    pub right: i32,
    /// 下边界 y 坐标（不包含，物理像素）。
    pub bottom: i32,
}

/// 分层窗口创建参数。
#[derive(Clone, Copy, Debug)]
pub struct WindowSpec {
    /// 窗口类名，必须在进程内唯一对应一种 `LayeredApp` 类型。
    ///
    /// 运行时通过 `RegisterClassExW` 把泛型窗口过程 `wnd_proc::<A>` 绑定到类名；
    /// 同名类若已注册，系统会沿用首次注册的窗口过程，所以不同应用类型必须使用不同类名。
    pub class_name: &'static str,
    /// 窗口标题（用于调试工具识别窗口，不显示标题栏）。
    pub title: &'static str,
    /// 初始隐藏窗口的 DIP 尺寸；仅在 `CreateWindowExW` 时使用。真正参与渲染的画布尺寸
    /// 始终来自 [`LayeredApp::canvas_size`]。
    pub initial_canvas: (f32, f32),
    /// 为 `true` 时增加 `WS_EX_TRANSPARENT` 扩展样式，使整个窗口不接收鼠标事件、全部穿透到
    /// 下层窗口（纯展示型悬浮层使用；此时 `hit_test` 与鼠标回调不会被触发，透明度/悬停可自行
    /// 通过只读 `GetCursorPos` 轮询检测）。
    pub click_through: bool,
}

/// 传给界面创建闭包的初始化信息（在 UI 线程 `WM_CREATE` 期间有效）。
#[derive(Clone, Copy, Debug)]
pub struct WindowInit {
    /// 新窗口的 HWND 原始句柄（可保存后在任意线程用 `PostMessageW` 投递自定义消息）。
    pub hwnd: isize,
    /// 窗口创建时鼠标所在显示器的有效 DPI。
    pub dpi: f32,
    /// 窗口创建时鼠标所在显示器的工作区（物理像素）。
    pub work: WorkArea,
}

/// 可复用分层界面场景：由 [`LayeredWindow`] 在独立 UI 线程中驱动。
///
/// 运行时通过泛型静态分发调用这些回调，不装箱、不做 trait object 动态分发；所有回调都在 UI 线程
/// 执行，必须保持轻量：可以更新状态、向工作线程发消息（`post` 风格）或启动短任务，但**不要**
/// 阻塞等待 I/O、锁或其它线程，否则消息循环、动画和鼠标响应都会卡住。
///
/// 应用不需要自己创建窗口或启动帧循环：实现本 trait，用 [`LayeredWindow::spawn`] 创建窗口，
/// 再通过自定义消息让回调调用 [`WindowEnv::request_show`] / [`WindowEnv::request_animation`]。
/// 坐标参数与返回值均为画布 DIP 坐标；`WindowEnv` 引用仅在回调期间有效，不要保存到外部。
pub trait LayeredApp: Send + 'static {
    /// 当前逻辑画布尺寸（DIP），返回 `(宽, 高)`。
    ///
    /// 在窗口创建时和每次表面重建前调用；运行时按当前 DPI 把画布换算为物理像素尺寸
    /// （`ceil(尺寸 * dpi / 96)`）重建分层表面与 [`Gfx`]。画布尺寸变化会清空 `Gfx` 里的位图缓存，
    /// 因此不要在动画过程中频繁改变画布尺寸——固定画布、在内部做位移动画性能更好。
    fn canvas_size(&self, env: &WindowEnv) -> (f32, f32);

    /// 画布左上角在屏幕上的物理像素坐标 `(x, y)`。
    ///
    /// 每次渲染上屏前调用；可读取 [`WindowEnv::work`]、[`WindowEnv::scale`]、`pixel_size`
    /// 计算多显示器/DPI 下的位置（通常用工作区居中、贴顶或停靠角落）。应与 `pixel_size` 一致地
    /// 限制在工作区内，避免窗口部分落在屏幕外。窗口本身不会被移动或缩放，只改变画布上屏位置。
    fn window_origin(&self, env: &WindowEnv, pixel_size: (i32, i32)) -> (i32, i32);

    /// 绘制整块透明画布（画布逻辑坐标为 DIP）。
    ///
    /// 调用前运行时已执行 `begin_draw` 并用全透明清空目标；回调内直接绘制即可，**不要**调用
    /// [`Gfx::begin_draw`] / [`Gfx::end_draw`]。`end_draw` 后运行时把整块画布交给
    /// `UpdateLayeredWindow` 合成上屏。
    ///
    /// 绘制热路径应避免重建资源：文字测量、布局计算等放在数据/尺寸变化时缓存；静态图像走
    /// [`Gfx::draw_image`] 多条目位图缓存，阴影走 [`Gfx::draw_soft_shadow`] 位图缓存。`draw` 里也
    /// 无法修改状态——需要动画的状态在 [`LayeredApp::frame`] 或输入/定时器回调里推进。
    fn draw(&self, gfx: &Gfx);

    /// 动画帧步进回调（与 vsync 对齐），`elapsed_ms` 为距上一帧的实际毫秒数。
    ///
    /// 返回 `true` 继续下一帧动画；返回 `false` 时本帧仍会渲染上屏，随后回到阻塞消息循环。
    /// 只在需要连续动画（弹簧回弹、加载流光等）时返回 `true`；稀疏变化用定时器触发
    /// [`WindowEnv::request_animation`] 单帧重绘。`elapsed_ms` 可能因系统卡顿偏大，步进弹簧时应
    /// 自行限制最大 `dt`（例如 50ms）。
    fn frame(&mut self, env: &mut WindowEnv, elapsed_ms: f64) -> bool;

    /// 命中测试：`point` 为画布 DIP 坐标。返回 `true` 表示该像素接收鼠标，`false` 表示穿透。
    ///
    /// 由 `WM_NCHITTEST` 调用（仅窗口可见时）。建议只让可见形状/可交互区域返回 `true`，
    /// 透明留白返回 `false`，避免遮挡下层窗口。需要与 [`LayeredApp::cursor_hand`] 和鼠标回调的
    /// 判定保持一致；命中判定使用逻辑坐标，不受绘制变换影响。
    fn hit_test(&self, point: (f32, f32)) -> bool;

    /// 光标当前是否显示手型（`IDC_HAND`）；默认显示箭头（`IDC_ARROW`）。
    ///
    /// 由 `WM_SETCURSOR` 在命中测试为 `HTCLIENT` 时调用。
    fn cursor_hand(&self) -> bool {
        false
    }

    /// 鼠标移动到画布内（`WM_MOUSEMOVE`，仅窗口可见时调用）。
    ///
    /// `point` 为画布 DIP 坐标，可能落在命中测试为 `false` 的透明区域（取决于系统命中测试，
    /// 通常不会），需要时再自行用 `hit_test` 判断。运行时已自动跟踪鼠标离开。
    fn on_mouse_move(&mut self, env: &mut WindowEnv, point: (f32, f32)) {
        let _ = (env, point);
    }

    /// 鼠标离开窗口区域（`WM_MOUSELEAVE` / 非客户区移动，仅窗口可见时调用）。
    ///
    /// 用于清除悬停/按压状态；窗口隐藏时也应取消悬停视觉效果。
    fn on_mouse_leave(&mut self, env: &mut WindowEnv) {
        let _ = env;
    }

    /// 鼠标滚轮滚动（`WM_MOUSEWHEEL`，仅窗口可见时调用）。
    ///
    /// `point` 为光标在画布 DIP 坐标；`delta` 为原始滚轮增量（每格 ±120，正值向上/远离用户）。
    fn on_mouse_wheel(&mut self, env: &mut WindowEnv, point: (f32, f32), delta: i32) {
        let _ = (env, point, delta);
    }

    /// 鼠标左键按下（`WM_LBUTTONDOWN`，仅窗口可见时调用）。
    ///
    /// 返回 `true` 时运行时会 `SetCapture`，这样拖动到窗口外仍能收到移动与松开事件（进度条拖动
    /// 等场景）；松开左键后运行时自动释放捕获并回调 [`LayeredApp::on_capture_changed`]。返回
    /// `false` 不设置捕获。`point` 为画布 DIP 坐标。
    fn on_mouse_down(&mut self, env: &mut WindowEnv, point: (f32, f32)) -> bool {
        let _ = (env, point);
        false
    }

    /// 鼠标左键松开（`WM_LBUTTONUP`，仅窗口可见时调用）。
    ///
    /// 回调返回后运行时会释放鼠标捕获。即使按下时没有请求捕获，也会收到松开回调。
    fn on_mouse_up(&mut self, env: &mut WindowEnv, point: (f32, f32)) {
        let _ = (env, point);
    }

    /// 鼠标右键点击（`WM_RBUTTONUP`，仅窗口可见时调用）。
    ///
    /// 运行时不会弹出系统上下文菜单；应用可在这里执行自定义操作或自行显示菜单。`point` 为
    /// 画布 DIP 坐标。
    fn on_right_click(&mut self, env: &mut WindowEnv, point: (f32, f32)) {
        let _ = (env, point);
    }

    /// 鼠标捕获丢失（`WM_CAPTURECHANGED`）时回调。
    ///
    /// 包括其它窗口抢占捕获，以及拖动结束/松开按键后运行时主动 `ReleaseCapture`。用于清理
    /// 按压、拖动状态；运行时不会在这里自动隐藏或重置应用状态。
    fn on_capture_changed(&mut self, env: &mut WindowEnv) {
        let _ = env;
    }

    /// 定时器到期回调；`id` 来自 [`WindowEnv::ensure_timer`]，`elapsed_ms` 为间隔估算。
    ///
    /// 定时器在 UI 线程上以 Win32 `WM_TIMER` 触发（精度约 10–16ms，不适合做 60fps 动画）。
    /// 若当前处于动画循环中 `elapsed_ms` 为 0；否则为距上一次动画/定时器事件的毫秒数。
    /// 窗口隐藏或销毁时运行时会自动注销全部定时器，重新显示后应用需再次调用 `ensure_timer`。
    fn on_timer(&mut self, env: &mut WindowEnv, id: usize, elapsed_ms: f64) {
        let _ = (env, id, elapsed_ms);
    }

    /// 分层渲染表面已重建（初始创建、DPI/画布尺寸/显示器变化后），`gfx` 缓存已清空。
    ///
    /// 可在这里同步依赖环境尺寸的布局常量或重新测量文字；`env.canvas_size()` 已更新为新的
    /// 逻辑尺寸，若表面创建失败 `env.gfx()` 为 `None`。
    fn on_surface_changed(&mut self, env: &mut WindowEnv) {
        let _ = env;
    }

    /// 自定义窗口消息回调（主要用于 `WM_APP + N` 跨线程通知）。
    ///
    /// 返回 `Some(result)` 表示消息已处理；返回 `None` 交由 `DefWindowProcW`。`wparam`/`lparam`
    /// 是原始 `WPARAM`/`LPARAM` 的整数形式，需要时自行解码。消息循环在动画期间也会及时
    /// `PeekMessage` 派发；自定义消息里可以调用 `env` 的任意方法（例如 `request_show`、
    /// `request_animation`、`hide_window`）。
    fn on_message(
        &mut self,
        env: &mut WindowEnv,
        msg: u32,
        wparam: usize,
        lparam: isize,
    ) -> Option<isize> {
        let _ = (env, msg, wparam, lparam);
        None
    }

    /// 收到 `WM_CLOSE`（例如 Alt+F4 / 系统关闭请求）。
    ///
    /// 默认只调用 [`WindowEnv::hide_window`] 隐藏窗口而不销毁；如需真正退出可自行记录状态或
    /// 通过句柄关闭。运行时只在 `WM_UI_QUIT`（[`LayeredWindow::shutdown`]）时销毁窗口。
    fn on_close(&mut self, env: &mut WindowEnv) {
        env.hide_window();
    }

    /// 窗口销毁（`WM_DESTROY`）：已注销全部定时器并标记不可见，随后发送退出消息。
    ///
    /// 在这里做最后的状态清理（置位停止标志等）；`WindowEnv` 仍可用但窗口即将销毁，不要在此
    /// 调用显示/动画请求。运行时 `Box<A>` 会在 `WM_NCDESTROY` 中释放。
    fn on_destroy(&mut self, env: &mut WindowEnv) {
        let _ = env;
    }
}

/// 界面在 UI 线程内可访问的窗口/渲染环境。
///
/// 只在 [`LayeredApp`] 的回调期间由运行时传给应用；不要把它或其中任何引用保存到回调之外
/// （尤其不能跨线程使用）。所有尺寸相关值以环境记录为准：
/// - 物理像素：`work`、`pixel_size`、`window_origin`、`hwnd`；
/// - 逻辑 DIP：`canvas_size`、传给鼠标回调/命中测试的坐标；
/// - `dpi` 与 `scale`（`dpi / 96.0`）连接两者。
pub struct WindowEnv {
    hwnd: HWND,
    factory: windows::Win32::Graphics::Direct2D::ID2D1Factory,
    dwrite: windows::Win32::Graphics::DirectWrite::IDWriteFactory,
    gfx: Option<Gfx>,
    dpi: f32,
    work: WorkArea,
    canvas_size: (f32, f32),
    pixel_size: (i32, i32),
    visible: bool,
    animating: bool,
    last_tick: Instant,
    tracking_mouse: bool,
    surface_dirty: bool,
    pending_show: bool,
    timer_mask: u64,
}

impl WindowEnv {
    fn new(
        hwnd: HWND,
        factory: windows::Win32::Graphics::Direct2D::ID2D1Factory,
        dwrite: windows::Win32::Graphics::DirectWrite::IDWriteFactory,
        work: WorkArea,
        dpi: f32,
    ) -> Self {
        Self {
            hwnd,
            factory,
            dwrite,
            gfx: None,
            dpi,
            work,
            canvas_size: (1.0, 1.0),
            pixel_size: (1, 1),
            visible: false,
            animating: false,
            last_tick: Instant::now(),
            tracking_mouse: false,
            surface_dirty: false,
            pending_show: false,
            timer_mask: 0,
        }
    }

    /// 返回底层窗口的原始 `HWND` 句柄（整数值），可用于在工作线程 `PostMessageW` 自定义消息。
    ///
    /// 句柄只在窗口存活期间有效；关闭/销毁后不要继续投递。
    #[inline]
    pub fn hwnd(&self) -> isize {
        self.hwnd.0 as isize
    }

    /// 当前帧的绘制上下文；表面尚未创建或重建失败时为 `None`。
    ///
    /// 通常只在 [`LayeredApp::draw`] 之外用于在布局变化时重新测量文本（`measure_text`），运行时会
    /// 在表面重建后清空其资源缓存。不要跨帧/跨线程持有 [`Gfx`]。
    #[inline]
    pub fn gfx(&self) -> Option<&Gfx> {
        self.gfx.as_ref()
    }

    /// 当前显示器的有效 DPI（物理像素/英寸，96 为 100% 缩放）；默认 96。
    #[inline]
    pub fn dpi(&self) -> f32 {
        self.dpi
    }

    /// 当前 DIP 缩放比例（`dpi / 96.0`）；逻辑坐标乘它得到物理像素。
    #[inline]
    pub fn scale(&self) -> f32 {
        self.dpi / 96.0
    }

    /// 当前显示器工作区（物理像素，已扣除任务栏），由最近一次 [`WindowEnv::refresh_monitor`]
    /// 或窗口创建时记录。
    #[inline]
    pub fn work(&self) -> WorkArea {
        self.work
    }

    /// 当前画布的逻辑尺寸（DIP），即最后一次 [`LayeredApp::canvas_size`] 的结果。
    #[inline]
    pub fn canvas_size(&self) -> (f32, f32) {
        self.canvas_size
    }

    /// 当前分层表面的物理像素尺寸 `(宽, 高)`（= `ceil(canvas_size * scale)`）。
    #[inline]
    pub fn pixel_size(&self) -> (i32, i32) {
        self.pixel_size
    }

    /// 窗口当前是否可见（已通过 `request_show` 显示且未被隐藏）。
    #[inline]
    pub fn is_visible(&self) -> bool {
        self.visible
    }

    /// 当前是否处于 vsync 动画帧循环中。
    #[inline]
    pub fn is_animating(&self) -> bool {
        self.animating
    }

    /// 请求启动/保持动画帧循环（由消息、输入、定时器等回调调用）。
    ///
    /// 若当前未在动画中，会把帧间隔计时基点设为当前时刻并唤醒 UI 消息循环；已在动画中时保持运行。
    /// 动画循环每帧调用 [`LayeredApp::frame`] 并重绘，直到 `frame` 返回 `false`。若在 `frame`
    /// 内部需要继续下一帧，应直接返回 `true`（而不是只调用本方法）。
    #[inline]
    pub fn request_animation(&mut self) {
        if !self.animating {
            self.last_tick = Instant::now();
            self.animating = true;
        }
    }

    /// 请求在本次消息/回调处理完成后显示窗口。
    ///
    /// 首次显示前会先按当前 `window_origin` 完整渲染一帧，再 `ShowWindow(SW_SHOWNOACTIVATE)` 并
    /// 置顶（不激活焦点）。若窗口已可见，本请求不产生额外效果。若同时有表面待重建，会先重建表面。
    /// 显示后在合适时机（例如显示动画开头）调用 [`WindowEnv::request_animation`]。
    #[inline]
    pub fn request_show(&mut self) {
        self.pending_show = true;
    }

    /// 立即隐藏窗口并停止动画、鼠标离开跟踪与全部已注册定时器。
    ///
    /// 不销毁窗口也不释放界面状态；之后再调用 `request_show` 可重新显示（需要重新注册定时器，
    /// 并在显示前按需 `refresh_monitor`）。常用于右键隐藏、外部 `close` 命令或收起面板。
    pub fn hide_window(&mut self) {
        self.kill_all_timers();
        self.animating = false;
        self.pending_show = false;
        self.tracking_mouse = false;
        self.visible = false;
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    /// 重新读取鼠标所在显示器的工作区与 DPI。
    ///
    /// 若工作区或 DPI 相对当前记录发生变化，会立即更新 `work` / `dpi` 并标记表面待重建；
    /// 运行时在本条消息/本帧结束前重建分层表面与 [`Gfx`]（清空位图缓存）并回调
    /// [`LayeredApp::on_surface_changed`]，随后按新尺寸重绘。显示窗口前应调用一次以保证落在
    /// 光标所在显示器上；未变化时无开销。
    pub fn refresh_monitor(&mut self) {
        let (work, dpi) = cursor_monitor_info();
        if work != self.work || (dpi - self.dpi).abs() > 0.5 {
            self.work = work;
            self.dpi = dpi;
            self.surface_dirty = true;
        }
    }

    /// 重新读取指定屏幕坐标所在显示器的工作区与 DPI。
    ///
    /// 物理像素坐标 `point` 可用作多显示器选择：与 [`WindowEnv::refresh_monitor`] 不同，
    /// 它不看鼠标位置，而是按给定坐标就近选择显示器；工作区或 DPI 变化时同样标记表面待重建。
    pub fn refresh_monitor_at(&mut self, point: (i32, i32)) {
        let (work, dpi) = monitor_info_at(POINT {
            x: point.0,
            y: point.1,
        });
        if work != self.work || (dpi - self.dpi).abs() > 0.5 {
            self.work = work;
            self.dpi = dpi;
            self.surface_dirty = true;
        }
    }

    /// 注册（或保持）一个 Win32 定时器；`id` 范围 `0..64`，超出范围忽略。
    ///
    /// 重复调用同一个已注册 `id` 不会重置现有计时器间隔；若要改间隔，先 [`WindowEnv::kill_timer`]
    /// 再以新间隔调用本方法。间隔为毫秒（系统定时器精度约 10–16ms）。窗口隐藏或销毁时全部
    /// 定时器自动注销。
    pub fn ensure_timer(&mut self, id: usize, interval_ms: u32) {
        if id >= 64 {
            return;
        }
        let bit = 1u64 << id;
        if self.timer_mask & bit == 0 {
            unsafe {
                SetTimer(Some(self.hwnd), id, interval_ms, None);
            }
            self.timer_mask |= bit;
        }
    }

    /// 取消一个通过 [`WindowEnv::ensure_timer`] 注册的定时器；`id` 范围 `0..64`，超出或未注册时忽略。
    pub fn kill_timer(&mut self, id: usize) {
        if id >= 64 {
            return;
        }
        let bit = 1u64 << id;
        if self.timer_mask & bit != 0 {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), id);
            }
            self.timer_mask &= !bit;
        }
    }

    fn kill_all_timers(&mut self) {
        let mask = self.timer_mask;
        self.timer_mask = 0;
        for id in 0..64usize {
            if mask & (1u64 << id) != 0 {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), id);
                }
            }
        }
    }
}

type CreateApp<A> = Box<dyn FnOnce(WindowInit) -> Result<A, String> + Send + 'static>;

struct ThreadInit<A: LayeredApp> {
    create: Option<CreateApp<A>>,
}

struct WindowHost<A: LayeredApp> {
    app: A,
    env: WindowEnv,
}

impl<A: LayeredApp> WindowHost<A> {
    fn sync_surface(&mut self) -> bool {
        let Self { app, env } = self;
        let (w, h) = app.canvas_size(env);
        let w = w.max(1.0);
        let h = h.max(1.0);
        let scale = env.scale();
        let pixel_w = ((w * scale).round().max(1.0)) as i32;
        let pixel_h = ((h * scale).round().max(1.0)) as i32;
        env.canvas_size = (w, h);
        env.pixel_size = (pixel_w, pixel_h);
        env.gfx = None;
        match Gfx::new_layered_with_factories(
            env.factory.clone(),
            env.dwrite.clone(),
            pixel_w as u32,
            pixel_h as u32,
            env.dpi,
        ) {
            Ok(gfx) => env.gfx = Some(gfx),
            Err(error) => eprintln!("[winx-ui] 重建分层渲染目标失败：{error}"),
        }
        let ok = env.gfx.is_some();
        app.on_surface_changed(env);
        ok
    }

    fn render(&mut self) -> bool {
        let origin = self.app.window_origin(&self.env, self.env.pixel_size);
        let Some(gfx) = self.env.gfx.as_ref() else {
            return false;
        };
        gfx.begin_draw();
        gfx.clear(Color::new(0.0, 0.0, 0.0, 0.0));
        self.app.draw(gfx);
        let result = gfx.end_draw();
        if result.is_err() {
            let _ = self.sync_surface();
            return false;
        }
        present_layered(self.env.hwnd, gfx, origin, self.env.pixel_size);
        true
    }

    fn process_pending(&mut self) {
        if self.env.surface_dirty {
            self.env.surface_dirty = false;
            let _ = self.sync_surface();
        }
        if self.env.pending_show {
            self.env.pending_show = false;
            if !self.env.visible {
                self.render();
                unsafe {
                    let _ = ShowWindow(self.env.hwnd, SW_SHOWNOACTIVATE);
                    let _ = SetWindowPos(
                        self.env.hwnd,
                        Some(HWND_TOPMOST),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                }
                self.env.visible = true;
            }
        }
    }

    fn frame(&mut self) {
        if !self.env.visible {
            self.env.animating = false;
            return;
        }
        let now = Instant::now();
        let elapsed = now.duration_since(self.env.last_tick);
        self.env.last_tick = now;
        let elapsed_ms = elapsed.as_secs_f64() * 1000.0;
        let keep = {
            let Self { app, env } = self;
            app.frame(env, elapsed_ms)
        };
        self.process_pending();
        if !self.env.visible {
            self.env.animating = false;
            return;
        }
        self.render();
        if keep {
            self.env.animating = true;
            unsafe {
                let _ = DwmFlush();
            }
        } else {
            self.env.animating = false;
        }
    }

    fn handle_timer(&mut self, id: usize) {
        let elapsed_ms = if self.env.animating {
            0.0
        } else {
            let now = Instant::now();
            let elapsed_ms = now.duration_since(self.env.last_tick).as_secs_f64() * 1000.0;
            self.env.last_tick = now;
            elapsed_ms
        };
        let Self { app, env } = self;
        app.on_timer(env, id, elapsed_ms);
    }

    fn mouse_canvas_pos(&self, lparam: LPARAM) -> (f32, f32) {
        let scale = self.env.scale();
        let x = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
        let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
        (x, y)
    }

    fn dispatch_custom(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        let Self { app, env } = self;
        app.on_message(env, msg, wparam.0, lparam.0)
            .map(|value| LRESULT(value))
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn monitor_work_area(monitor: HMONITOR) -> WorkArea {
    unsafe {
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            WorkArea {
                left: info.rcWork.left,
                top: info.rcWork.top,
                right: info.rcWork.right,
                bottom: info.rcWork.bottom,
            }
        } else {
            WorkArea {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            }
        }
    }
}

fn monitor_dpi(monitor: HMONITOR) -> f32 {
    let mut dpi_x: u32 = 0;
    let mut dpi_y: u32 = 0;
    if unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }.is_ok()
        && dpi_x > 0
    {
        return dpi_x as f32;
    }
    let system = unsafe { GetDpiForSystem() };
    if system > 0 {
        system as f32
    } else {
        96.0
    }
}

/// 鼠标所在显示器的工作区（物理像素，已扣除任务栏）与有效 DPI。
///
/// 通过 `GetCursorPos` + `MonitorFromPoint(MONITOR_DEFAULTTONEAREST)` + `GetMonitorInfoW` /
/// `GetDpiForMonitor` 获取；光标查询失败时按 `(0, 0)` 所在显示器，DPI 查询失败时退回系统 DPI，
/// 最终兜底 96。该函数不要求 COM 初始化，可在任意线程调用。
pub fn cursor_monitor_info() -> (WorkArea, f32) {
    let mut point = POINT::default();
    if unsafe { GetCursorPos(&mut point) }.is_err() {
        point = POINT { x: 0, y: 0 };
    }
    monitor_info_at(point)
}

fn monitor_info_at(point: POINT) -> (WorkArea, f32) {
    let monitor = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST) };
    (monitor_work_area(monitor), monitor_dpi(monitor))
}

fn present_layered(hwnd: HWND, gfx: &Gfx, origin: (i32, i32), pixel_size: (i32, i32)) {
    let Some(hdc) = gfx.mem_dc() else {
        return;
    };
    let dst = POINT {
        x: origin.0,
        y: origin.1,
    };
    let size = SIZE {
        cx: pixel_size.0.max(1),
        cy: pixel_size.1.max(1),
    };
    let src = POINT { x: 0, y: 0 };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    unsafe {
        let _ = GdiFlush();
        let _ = UpdateLayeredWindow(
            hwnd,
            None,
            Some(&dst),
            Some(&size),
            Some(hdc),
            Some(&src),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        );
    }
}

fn context<A: LayeredApp>(hwnd: HWND) -> Option<&'static mut WindowHost<A>> {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowHost<A>;
    if ptr.is_null() {
        None
    } else {
        Some(unsafe { &mut *ptr })
    }
}

fn run_window<A: LayeredApp>(
    spec: WindowSpec,
    create: CreateApp<A>,
    ready_tx: mpsc::SyncSender<Result<isize, String>>,
) {
    let com_initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().is_ok() };
    if let Err(error) = run_window_inner::<A>(spec, create, &ready_tx) {
        let _ = ready_tx.send(Err(error));
    }
    if com_initialized {
        unsafe {
            CoUninitialize();
        }
    }
}

fn run_window_inner<A: LayeredApp>(
    spec: WindowSpec,
    create: CreateApp<A>,
    ready_tx: &mpsc::SyncSender<Result<isize, String>>,
) -> Result<(), String> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let module =
        unsafe { GetModuleHandleW(None) }.map_err(|error| format!("获取模块句柄失败：{error}"))?;
    let hinstance = HINSTANCE(module.0);
    let icon = unsafe { LoadIconW(None, IDI_APPLICATION) }
        .ok()
        .unwrap_or(HICON(std::ptr::null_mut()));
    let cursor = unsafe { LoadCursorW(None, IDC_ARROW) }
        .ok()
        .unwrap_or(HCURSOR(std::ptr::null_mut()));

    let class_wide = wide(spec.class_name);
    let title_wide = wide(spec.title);
    let class_name = PCWSTR(class_wide.as_ptr());
    let title = PCWSTR(title_wide.as_ptr());

    let mut class = WNDCLASSEXW::default();
    class.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
    class.style = CS_HREDRAW | CS_VREDRAW;
    class.lpfnWndProc = Some(wnd_proc::<A>);
    class.hInstance = hinstance;
    class.hIcon = icon;
    class.hCursor = cursor;
    class.hbrBackground = HBRUSH(std::ptr::null_mut());
    class.lpszClassName = class_name;
    class.hIconSm = icon;
    unsafe {
        let _ = RegisterClassExW(&class);
    }

    let (_work, dpi) = cursor_monitor_info();
    let scale = (dpi / 96.0).max(0.5);
    let initial_w = ((spec.initial_canvas.0 * scale).round() as i32).max(1);
    let initial_h = ((spec.initial_canvas.1 * scale).round() as i32).max(1);

    let mut init = ThreadInit::<A> {
        create: Some(create),
    };
    let mut ex_style = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
    if spec.click_through {
        ex_style |= WS_EX_TRANSPARENT;
    }
    let hwnd = unsafe {
        CreateWindowExW(
            ex_style,
            class_name,
            title,
            WS_POPUP,
            0,
            0,
            initial_w,
            initial_h,
            None,
            None,
            Some(hinstance),
            Some(&mut init as *mut ThreadInit<A> as *const c_void),
        )
    }
    .map_err(|error| format!("创建分层窗口「{}」失败：{error}", spec.title))?;

    if ready_tx.send(Ok(hwnd.0 as isize)).is_err() {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        return Ok(());
    }

    let mut message = MSG::default();
    'outer: loop {
        let animating = match context::<A>(hwnd) {
            Some(host) => host.env.animating,
            None => break,
        };
        if animating {
            while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
                if message.message == WM_QUIT {
                    break 'outer;
                }
                unsafe {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
                if unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } == 0 {
                    break 'outer;
                }
                if let Some(host) = context::<A>(hwnd) {
                    host.process_pending();
                }
            }
            if let Some(host) = context::<A>(hwnd) {
                host.frame();
            } else {
                break;
            }
            continue;
        }
        let result = unsafe { GetMessageW(&mut message, None, 0, 0) };
        if result.0 == -1 || !result.as_bool() {
            break;
        }
        if message.message == WM_QUIT {
            break;
        }
        unsafe {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        if unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } == 0 {
            break;
        }
        if let Some(host) = context::<A>(hwnd) {
            host.process_pending();
        }
    }
    Ok(())
}

unsafe extern "system" fn wnd_proc<A: LayeredApp>(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCCREATE => DefWindowProcW(hwnd, msg, wparam, lparam),
        WM_CREATE => {
            let create = lparam.0 as *const CREATESTRUCTW;
            if create.is_null() {
                return LRESULT(-1);
            }
            let init = unsafe { &mut *((*create).lpCreateParams as *mut ThreadInit<A>) };
            let Some(create_app) = init.create.take() else {
                return LRESULT(-1);
            };
            let (factory, dwrite) = match create_factories() {
                Ok(factories) => factories,
                Err(error) => {
                    eprintln!("[winx-ui] {error}");
                    return LRESULT(-1);
                }
            };
            let (work, dpi) = cursor_monitor_info();
            let env = WindowEnv::new(hwnd, factory, dwrite, work, dpi);
            let app = match create_app(WindowInit {
                hwnd: hwnd.0 as isize,
                dpi,
                work,
            }) {
                Ok(app) => app,
                Err(error) => {
                    eprintln!("[winx-ui] 创建界面状态失败：{error}");
                    return LRESULT(-1);
                }
            };
            let mut host = Box::new(WindowHost { app, env });
            if !host.sync_surface() {
                return LRESULT(-1);
            }
            let ptr = Box::into_raw(host);
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);
            }
            LRESULT(0)
        }
        WM_UI_QUIT => {
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(3),
        WM_NCHITTEST => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut point = POINT { x, y };
            let _ = unsafe { ScreenToClient(hwnd, &mut point) };
            if let Some(host) = context::<A>(hwnd) {
                if host.env.visible {
                    let scale = host.env.scale();
                    let cx = point.x as f32 / scale;
                    let cy = point.y as f32 / scale;
                    if host.app.hit_test((cx, cy)) {
                        return LRESULT(HTCLIENT as isize);
                    }
                }
            }
            LRESULT(HTTRANSPARENT as isize)
        }
        WM_SETCURSOR => {
            let hit_test = (lparam.0 & 0xFFFF) as u32;
            if hit_test == HTCLIENT {
                if let Some(host) = context::<A>(hwnd) {
                    let name = if host.app.cursor_hand() {
                        IDC_HAND
                    } else {
                        IDC_ARROW
                    };
                    if let Ok(cursor) = unsafe { LoadCursorW(None, name) } {
                        unsafe {
                            SetCursor(Some(cursor));
                        }
                    }
                    return LRESULT(1);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEMOVE => {
            if let Some(host) = context::<A>(hwnd) {
                if host.env.visible {
                    if !host.env.tracking_mouse {
                        let mut track = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        let _ = unsafe { TrackMouseEvent(&mut track) };
                        host.env.tracking_mouse = true;
                    }
                    let point = host.mouse_canvas_pos(lparam);
                    let WindowHost { app, env } = host;
                    app.on_mouse_move(env, point);
                }
            }
            LRESULT(0)
        }
        WM_NCMOUSEMOVE => {
            if let Some(host) = context::<A>(hwnd) {
                if host.env.visible {
                    let WindowHost { app, env } = host;
                    app.on_mouse_leave(env);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSELEAVE_MSG => {
            if let Some(host) = context::<A>(hwnd) {
                host.env.tracking_mouse = false;
                if host.env.visible {
                    let WindowHost { app, env } = host;
                    app.on_mouse_leave(env);
                }
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            if let Some(host) = context::<A>(hwnd) {
                if host.env.visible {
                    // WM_MOUSEWHEEL 的 lParam 是屏幕坐标，先换算到窗口客户区再转画布 DIP。
                    let x = (lparam.0 & 0xFFFF) as i16 as i32;
                    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                    let mut point = POINT { x, y };
                    let _ = unsafe { ScreenToClient(hwnd, &mut point) };
                    let scale = host.env.scale();
                    let canvas_point = (point.x as f32 / scale, point.y as f32 / scale);
                    let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as i32;
                    let WindowHost { app, env } = host;
                    app.on_mouse_wheel(env, canvas_point, delta);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            if let Some(host) = context::<A>(hwnd) {
                if host.env.visible {
                    let point = host.mouse_canvas_pos(lparam);
                    let WindowHost { app, env } = host;
                    if app.on_mouse_down(env, point) {
                        unsafe {
                            SetCapture(hwnd);
                        }
                    }
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if let Some(host) = context::<A>(hwnd) {
                if host.env.visible {
                    let point = host.mouse_canvas_pos(lparam);
                    {
                        let WindowHost { app, env } = host;
                        app.on_mouse_up(env, point);
                    }
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                }
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            if let Some(host) = context::<A>(hwnd) {
                if host.env.visible {
                    let point = host.mouse_canvas_pos(lparam);
                    let WindowHost { app, env } = host;
                    app.on_right_click(env, point);
                }
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            if let Some(host) = context::<A>(hwnd) {
                let WindowHost { app, env } = host;
                app.on_capture_changed(env);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if let Some(host) = context::<A>(hwnd) {
                let id = wparam.0;
                if id < 64 && host.env.timer_mask & (1u64 << id) != 0 {
                    host.handle_timer(id);
                }
            }
            LRESULT(0)
        }
        WM_DPICHANGED | WM_DISPLAYCHANGE => {
            if let Some(host) = context::<A>(hwnd) {
                if host.env.visible {
                    let WindowHost { app: _, env } = host;
                    env.refresh_monitor();
                    if env.surface_dirty {
                        env.request_animation();
                    }
                }
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let _ = unsafe { BeginPaint(hwnd, &mut paint) };
            let _ = unsafe { EndPaint(hwnd, &paint) };
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_CLOSE => {
            if let Some(host) = context::<A>(hwnd) {
                let WindowHost { app, env } = host;
                app.on_close(env);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            if let Some(host) = context::<A>(hwnd) {
                host.env.kill_all_timers();
                host.env.visible = false;
                host.env.animating = false;
                let WindowHost { app, env } = host;
                app.on_destroy(env);
            }
            unsafe {
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        WM_NCDESTROY => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowHost<A>;
            if !ptr.is_null() {
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    let _ = Box::from_raw(ptr);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => {
            if let Some(host) = context::<A>(hwnd) {
                if let Some(result) = host.dispatch_custom(msg, wparam, lparam) {
                    return result;
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }
}

struct WindowHandle {
    hwnd: isize,
    thread: JoinHandle<()>,
}

/// 独立 UI 线程上的分层窗口句柄。
///
/// [`LayeredWindow::spawn`] 在后台线程创建隐藏的分层窗口并等待其就绪；句柄可跨线程共享，
/// 通过 [`LayeredWindow::post`] 向 UI 线程投递自定义消息。窗口的生命周期由句柄管理：
/// `shutdown`（或 `Drop`）发送 [`WM_UI_QUIT`] 销毁窗口并等待 UI 线程退出。
///
/// 窗口创建后默认**隐藏**；需要由应用在 UI 线程收到自定义消息时调用
/// [`WindowEnv::request_show`] 才会显示（例如 `spawn` 返回后立即 `window.post(WM_APP + 1, 0, 0)`）。
/// 句柄本身不提供 `&WindowEnv` 访问；所有状态操作都应在 UI 线程回调中完成。
pub struct LayeredWindow {
    inner: Mutex<Option<WindowHandle>>,
}

impl LayeredWindow {
    /// 创建并启动一个隐藏的分层窗口 UI 线程，等待窗口完成创建后返回句柄。
    ///
    /// - `thread_name`：UI 线程名（调试器/性能分析可见）；
    /// - `spec`：窗口类名、标题与初始画布尺寸（类名需唯一对应应用类型 `A`）；
    /// - `create`：在 UI 线程 `WM_CREATE` 中调用一次（传入 [`WindowInit`] 的 `hwnd/dpi/work`），
    ///   返回应用状态 `A`；可在这里启动持有 `init.hwnd` 的工作线程。
    ///
    /// UI 线程初始化设定 Per-Monitor DPI 感知（V2）、COM STA、创建分层窗口与初始表面后通过
    /// 同步通道通知本函数，最多等待 5 秒。窗口创建/应用初始化/表面创建任一步失败都会返回带
    /// 中文说明的错误。返回的窗口仍处于隐藏状态；通过 `post` 触发应用自己的显示消息。
    ///
    /// # 示例
    ///
    /// ```no_run
    /// # use winx_ui::{LayeredWindow, WindowSpec};
    /// # struct Demo;
    /// # impl winx_ui::LayeredApp for Demo {
    /// #     fn canvas_size(&self, _: &winx_ui::WindowEnv) -> (f32, f32) { (200.0, 60.0) }
    /// #     fn window_origin(&self, _: &winx_ui::WindowEnv, _: (i32, i32)) -> (i32, i32) { (0, 0) }
    /// #     fn draw(&self, _: &winx_ui::Gfx) {}
    /// #     fn frame(&mut self, _: &mut winx_ui::WindowEnv, _: f64) -> bool { false }
    /// #     fn hit_test(&self, _: (f32, f32)) -> bool { false }
    /// # }
    /// let window = LayeredWindow::spawn(
    ///     "demo-ui",
    ///     WindowSpec {
    ///         class_name: "DemoLayeredWindow",
    ///         title: "Demo",
    ///         initial_canvas: (200.0, 60.0),
    ///         click_through: false,
    ///     },
    ///     |_init| Ok(Demo),
    /// )?;
    /// // 自定义消息在 on_message 里调用 env.request_show()/request_animation()。
    /// window.post(0x8001, 0, 0); // WM_APP + 1 示例值
    /// # Ok::<(), String>(())
    /// ```
    pub fn spawn<A, F>(thread_name: &str, spec: WindowSpec, create: F) -> Result<Self, String>
    where
        A: LayeredApp,
        F: FnOnce(WindowInit) -> Result<A, String> + Send + 'static,
    {
        let (tx, rx) = mpsc::sync_channel::<Result<isize, String>>(1);
        let create_box: CreateApp<A> = Box::new(create);
        let thread = thread::Builder::new()
            .name(thread_name.to_string())
            .spawn(move || run_window::<A>(spec, create_box, tx))
            .map_err(|error| format!("启动界面线程失败：{error}"))?;

        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(hwnd)) => Ok(Self {
                inner: Mutex::new(Some(WindowHandle { hwnd, thread })),
            }),
            Ok(Err(error)) => {
                let _ = thread.join();
                Err(error)
            }
            Err(_) => {
                let _ = thread;
                Err("等待分层窗口创建超时".to_string())
            }
        }
    }

    /// 向 UI 线程窗口投递一条自定义消息（`PostMessageW`，非阻塞、线程安全）。
    ///
    /// 返回 `false` 表示句柄已 `shutdown`、UI 线程已结束或 `PostMessageW` 失败。`wparam`/`lparam`
    /// 会原样传给 [`LayeredApp::on_message`]。不要使用 [`WM_UI_QUIT`] 作为应用消息。
    pub fn post(&self, msg: u32, wparam: usize, lparam: isize) -> bool {
        let Ok(guard) = self.inner.lock() else {
            return false;
        };
        let Some(handle) = guard.as_ref() else {
            return false;
        };
        if handle.thread.is_finished() {
            return false;
        }
        let hwnd = HWND(handle.hwnd as *mut c_void);
        unsafe { PostMessageW(Some(hwnd), msg, WPARAM(wparam), LPARAM(lparam)).is_ok() }
    }

    /// 当前窗口线程是否仍在运行；已调用 `shutdown` 或线程意外退出时返回 `false`。
    pub fn is_running(&self) -> bool {
        let Ok(guard) = self.inner.lock() else {
            return false;
        };
        guard
            .as_ref()
            .map(|handle| !handle.thread.is_finished())
            .unwrap_or(false)
    }

    /// 返回当前窗口的原始 `HWND` 句柄（整数值）；已关闭/销毁后返回 `None`。
    ///
    /// 可在工作线程保存该值并用 `PostMessageW` 投递消息；窗口销毁后句柄失效。
    pub fn hwnd(&self) -> Option<isize> {
        let guard = self.inner.lock().ok()?;
        guard.as_ref().map(|handle| handle.hwnd)
    }

    /// 销毁窗口、退出 UI 线程并等待其结束（幂等）。
    ///
    /// 发送 [`WM_UI_QUIT`] 使 UI 线程销毁窗口、触发 `on_destroy` 并退出消息循环，然后 `join`
    /// 线程。可在任意非 UI 线程调用（**不能**在 `LayeredApp` 回调内调用，否则会等待自身导致
    /// 死锁）；返回后不会再有回调运行，`LayeredWindow` 上的后续操作均为空操作或返回 `false`。
    pub fn shutdown(&self) {
        let handle = {
            let Ok(mut guard) = self.inner.lock() else {
                return;
            };
            guard.take()
        };
        if let Some(handle) = handle {
            let hwnd = HWND(handle.hwnd as *mut c_void);
            if !handle.thread.is_finished() {
                unsafe {
                    let _ = PostMessageW(Some(hwnd), WM_UI_QUIT, WPARAM(0), LPARAM(0));
                }
            }
            let _ = handle.thread.join();
        }
    }
}

impl Drop for LayeredWindow {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monitor_info_reports_non_empty_work_area() {
        let (work, dpi) = cursor_monitor_info();
        assert!(work.right > work.left);
        assert!(work.bottom > work.top);
        assert!(dpi >= 96.0);
    }
}
