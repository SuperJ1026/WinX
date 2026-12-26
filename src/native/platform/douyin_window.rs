//! WinX 可选功能「快捷刷抖音」：独立的应用内 WebView2 浏览窗口。
//!
//! 不调用系统默认浏览器：在独立线程上创建标准 Win32 顶层窗口并嵌入
//! Microsoft Edge WebView2 控件，加载 `https://www.douyin.com/`。窗口使用固定
//! 全局句柄，重复触发只会恢复/聚焦已打开的窗口；WebView2 用户数据目录位于
//! `%LOCALAPPDATA%\WinX\EBWebView`，持久保存抖音登录态。

use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use webview2_com::{
    AddScriptToExecuteOnDocumentCreatedCompletedHandler, CoTaskMemPWSTR,
    CoreWebView2EnvironmentOptions, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, ExecuteScriptCompletedHandler,
    Microsoft::Web::WebView2::Win32::*, WebMessageReceivedEventHandler,
};
use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{E_POINTER, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{UpdateWindow, HBRUSH};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    GetWindowLongPtrW, IsIconic, IsWindow, LoadCursorW, LoadIconW, MessageBoxW, PostMessageW,
    PostQuitMessage, RegisterClassW, SetForegroundWindow, SetWindowLongPtrW, ShowWindow,
    TranslateMessage, GWLP_USERDATA, HCURSOR, HICON, IDC_ARROW, IDI_APPLICATION, MB_ICONERROR,
    MB_OK, MSG, SW_RESTORE, SW_SHOW, WM_APP, WM_CLOSE, WM_DESTROY, WM_NCDESTROY, WM_SIZE,
    WNDCLASSW, WS_OVERLAPPEDWINDOW,
};
use winx_ui::cursor_monitor_info;

use super::douyin_script::BRIDGE_SCRIPT;
use crate::native::media::adapters::douyin::DouyinBridgeState;
use crate::native::media::MediaCommand;

const WINDOW_CLASS: &str = "WinXDouyinWindow";
const WINDOW_TITLE: &str = "抖音 · WinX";
const DOUYIN_URL: &str = "https://www.douyin.com/";
const BROWSER_ARGS: &str =
    "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --autoplay-policy=no-user-gesture-required";
/// 窗口线程执行注入脚本控制（播放/暂停/跳转进度）的私有消息。
const WM_APP_DOUYIN_COMMAND: u32 = WM_APP + 0x40;

/// 当前抖音快捷窗口的 HWND（0 表示尚未创建）。
static QUICK_DOUYIN_HWND: AtomicIsize = AtomicIsize::new(0);
/// 窗口线程正在创建/初始化 WebView2，避免连续点击重复创建。
static QUICK_DOUYIN_CREATING: AtomicBool = AtomicBool::new(false);
/// 初始化途中开关被关闭或进程退出：WebView2 就绪后不再显示窗口。
static QUICK_DOUYIN_CANCELLED: AtomicBool = AtomicBool::new(false);
/// 注入脚本最近一次回报的页面状态（媒体线程每轮轮询读取）。
static DOUYIN_BRIDGE_STATE: OnceLock<Mutex<Option<DouyinBridgeState>>> = OnceLock::new();
/// 待窗口线程执行的 JS 控制脚本队列。
static PENDING_BRIDGE_SCRIPTS: OnceLock<Mutex<Vec<String>>> = OnceLock::new();

#[derive(Default)]
struct WindowState {
    controller: Option<ICoreWebView2Controller>,
    webview: Option<ICoreWebView2>,
}

/// 打开（或聚焦）应用内抖音快捷窗口。
pub fn open_quick_douyin_window() -> Result<(), String> {
    let existing = QUICK_DOUYIN_HWND.load(Ordering::SeqCst);
    if existing != 0 {
        let hwnd = HWND(existing as *mut c_void);
        if unsafe { IsWindow(Some(hwnd)).as_bool() } {
            show_and_focus(hwnd);
            return Ok(());
        }
        let _ = QUICK_DOUYIN_HWND.compare_exchange(existing, 0, Ordering::SeqCst, Ordering::SeqCst);
    }

    if QUICK_DOUYIN_CREATING.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    QUICK_DOUYIN_CANCELLED.store(false, Ordering::SeqCst);
    clear_bridge_state();

    let (tx, rx) = mpsc::channel::<Result<(), String>>();
    if let Err(error) = thread::Builder::new()
        .name("winx-douyin-window".to_string())
        .spawn(move || run_window_thread(tx))
    {
        QUICK_DOUYIN_CREATING.store(false, Ordering::SeqCst);
        return Err(format!("启动抖音窗口线程失败：{error}"));
    }

    match rx.recv_timeout(Duration::from_secs(4)) {
        Ok(result) => result,
        Err(_) => {
            QUICK_DOUYIN_CREATING.store(false, Ordering::SeqCst);
            Err("创建抖音窗口超时".to_string())
        }
    }
}

/// 关闭应用内抖音快捷窗口（关闭快捷刷抖音开关时调用）。
pub fn close_quick_douyin_window() {
    QUICK_DOUYIN_CANCELLED.store(true, Ordering::SeqCst);
    clear_bridge_state();
    let raw = QUICK_DOUYIN_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    let hwnd = HWND(raw as *mut c_void);
    if unsafe { IsWindow(Some(hwnd)).as_bool() } {
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

fn run_window_thread(tx: mpsc::Sender<Result<(), String>>) {
    let com_initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().is_ok() };
    let hwnd = match create_window() {
        Ok(hwnd) => hwnd,
        Err(error) => {
            QUICK_DOUYIN_CREATING.store(false, Ordering::SeqCst);
            let _ = tx.send(Err(error));
            if com_initialized {
                unsafe {
                    CoUninitialize();
                }
            }
            return;
        }
    };
    // 调用方等到窗口句柄创建完成即可返回，WebView2 初始化继续在本线程完成。
    let _ = tx.send(Ok(()));

    if let Err(error) = init_webview(hwnd) {
        eprintln!("[winx] 初始化抖音窗口失败：{error}");
        show_error_dialog(&format!(
            "无法打开抖音窗口：{error}\n\n请确认系统已安装 Microsoft Edge WebView2 运行时。"
        ));
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        QUICK_DOUYIN_CREATING.store(false, Ordering::SeqCst);
    } else if QUICK_DOUYIN_CANCELLED.load(Ordering::SeqCst) {
        QUICK_DOUYIN_CREATING.store(false, Ordering::SeqCst);
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    } else {
        QUICK_DOUYIN_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
        QUICK_DOUYIN_CREATING.store(false, Ordering::SeqCst);
        show_and_focus(hwnd);

        let mut message = MSG::default();
        loop {
            let result = unsafe { GetMessageW(&mut message, None, 0, 0) };
            match result.0 {
                0 | -1 => break,
                _ => unsafe {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                },
            }
        }
    }

    if com_initialized {
        unsafe {
            CoUninitialize();
        }
    }
}

fn create_window() -> Result<HWND, String> {
    unsafe {
        let module =
            GetModuleHandleW(None).map_err(|error| format!("获取模块句柄失败：{error}"))?;
        let hinstance = HINSTANCE(module.0);
        let class_name = HSTRING::from(WINDOW_CLASS);
        let title = HSTRING::from(WINDOW_TITLE);
        let class = WNDCLASSW {
            lpfnWndProc: Some(douyin_window_proc),
            hInstance: hinstance,
            hIcon: LoadIconW(None, IDI_APPLICATION).unwrap_or(HICON(null_mut())),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or(HCURSOR(null_mut())),
            hbrBackground: HBRUSH(null_mut()),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        // 第二次打开时类已注册过，忽略 ERROR_CLASS_ALREADY_EXISTS。
        let _ = RegisterClassW(&class);

        let (work, dpi) = cursor_monitor_info();
        let scale = (dpi / 96.0).max(0.5);
        let work_w = (work.right - work.left).max(1);
        let work_h = (work.bottom - work.top).max(1);
        let width = ((1280.0 * scale).round() as i32)
            .min(work_w)
            .max(640.min(work_w));
        let height = ((820.0 * scale).round() as i32)
            .min(work_h)
            .max(480.min(work_h));
        let x = work.left + (work_w - width) / 2;
        let y = work.top + (work_h - height) / 2;

        let hwnd = CreateWindowExW(
            Default::default(),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPEDWINDOW,
            x,
            y,
            width,
            height,
            None,
            None,
            Some(hinstance),
            None,
        )
        .map_err(|error| format!("创建抖音窗口失败：{error}"))?;

        let state = Box::new(WindowState::default());
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
        Ok(hwnd)
    }
}

fn init_webview(hwnd: HWND) -> Result<(), String> {
    let data_dir = webview_data_dir();
    let _ = std::fs::create_dir_all(&data_dir);

    let (env_tx, env_rx) = mpsc::channel();
    let options = CoreWebView2EnvironmentOptions::default();
    unsafe {
        options.set_additional_browser_arguments(BROWSER_ARGS.to_string());
    }
    let data_dir = HSTRING::from(data_dir.as_os_str());
    CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| unsafe {
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                &data_dir,
                &ICoreWebView2EnvironmentOptions::from(options),
                &handler,
            )
            .map_err(webview2_com::Error::WindowsError)
        }),
        Box::new(move |error_code, environment| {
            error_code?;
            let environment = environment.ok_or_else(|| windows::core::Error::from(E_POINTER))?;
            let _ = env_tx.send(environment);
            Ok(())
        }),
    )
    .map_err(|error| format!("初始化 WebView2 环境失败：{error}"))?;
    let environment = env_rx
        .recv()
        .map_err(|_| "初始化 WebView2 环境失败：回调未返回".to_string())?;

    let (controller_tx, controller_rx) = mpsc::channel();
    CreateCoreWebView2ControllerCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| unsafe {
            environment
                .CreateCoreWebView2Controller(hwnd, &handler)
                .map_err(webview2_com::Error::WindowsError)
        }),
        Box::new(move |error_code, controller| {
            error_code?;
            let controller = controller.ok_or_else(|| windows::core::Error::from(E_POINTER))?;
            let _ = controller_tx.send(controller);
            Ok(())
        }),
    )
    .map_err(|error| format!("初始化 WebView2 控制器失败：{error}"))?;
    let controller = controller_rx
        .recv()
        .map_err(|_| "初始化 WebView2 控制器失败：回调未返回".to_string())?;

    let webview = unsafe { controller.CoreWebView2() }
        .map_err(|error| format!("获取 WebView2 实例失败：{error}"))?;
    if let Some(state) = unsafe { window_state(hwnd) } {
        state.controller = Some(controller.clone());
        state.webview = Some(webview.clone());
    }
    attach_bridge(&webview)?;
    unsafe {
        let mut rect = RECT::default();
        let _ = GetClientRect(hwnd, &mut rect);
        controller
            .SetBounds(RECT {
                left: 0,
                top: 0,
                right: rect.right,
                bottom: rect.bottom,
            })
            .map_err(|error| format!("设置 WebView2 尺寸失败：{error}"))?;
        controller
            .SetIsVisible(true)
            .map_err(|error| format!("显示 WebView2 失败：{error}"))?;
        let url = HSTRING::from(DOUYIN_URL);
        webview
            .Navigate(&url)
            .map_err(|error| format!("加载抖音页面失败：{error}"))?;
    }
    Ok(())
}

/// 为快捷抖音 WebView2 注入页面桥接脚本并监听页面回报的状态。
fn attach_bridge(webview: &ICoreWebView2) -> Result<(), String> {
    let mut token = 0i64;
    unsafe {
        webview
            .add_WebMessageReceived(
                &WebMessageReceivedEventHandler::create(Box::new(move |_webview, args| {
                    let Some(args) = args else {
                        return Ok(());
                    };
                    let mut message = PWSTR::null();
                    if args.WebMessageAsJson(&mut message).is_err() {
                        return Ok(());
                    }
                    let message = CoTaskMemPWSTR::from(message);
                    let text = message.to_string();
                    if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
                        if let Some(state) = DouyinBridgeState::from_json(&value) {
                            *bridge_state_slot()
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(state);
                        }
                    }
                    Ok(())
                })),
                &mut token,
            )
            .map_err(|error| format!("注册抖音页面消息监听失败：{error}"))?;

        let script = HSTRING::from(BRIDGE_SCRIPT);
        let handler = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(
            |error_code, _id| {
                if let Err(error) = error_code {
                    eprintln!("[winx] 注入抖音桥接脚本失败：{error}");
                }
                Ok(())
            },
        ));
        webview
            .AddScriptToExecuteOnDocumentCreated(&script, &handler)
            .map_err(|error| format!("注入抖音页面脚本失败：{error}"))?;
    }
    Ok(())
}

fn bridge_state_slot() -> &'static Mutex<Option<DouyinBridgeState>> {
    DOUYIN_BRIDGE_STATE.get_or_init(|| Mutex::new(None))
}

fn clear_bridge_state() {
    if let Some(slot) = DOUYIN_BRIDGE_STATE.get() {
        *slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    }
    if let Some(slot) = PENDING_BRIDGE_SCRIPTS.get() {
        slot.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
    }
}

/// 读取快捷抖音窗口注入脚本最近一次回报的页面状态（媒体工作线程轮询）。
pub(crate) fn shared_bridge_state() -> Option<DouyinBridgeState> {
    if QUICK_DOUYIN_HWND.load(Ordering::SeqCst) == 0 {
        return None;
    }
    bridge_state_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// 通过注入脚本控制快捷抖音窗口当前可见视频的播放/暂停/进度。
pub(crate) fn send_media_command(command: MediaCommand) -> bool {
    let script = match command {
        MediaCommand::Toggle => {
            "window.__winxDouyinBridge && window.__winxDouyinBridge.command('toggle');".to_string()
        }
        MediaCommand::Play => {
            "window.__winxDouyinBridge && window.__winxDouyinBridge.command('play');".to_string()
        }
        MediaCommand::Pause => {
            "window.__winxDouyinBridge && window.__winxDouyinBridge.command('pause');".to_string()
        }
        MediaCommand::Seek(position_ms) => format!(
            "window.__winxDouyinBridge && window.__winxDouyinBridge.command('seek', {position_ms});"
        ),
        _ => return false,
    };
    let raw = QUICK_DOUYIN_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        return false;
    }
    let hwnd = HWND(raw as *mut c_void);
    if !unsafe { IsWindow(Some(hwnd)).as_bool() } {
        return false;
    }
    PENDING_BRIDGE_SCRIPTS
        .get_or_init(|| Mutex::new(Vec::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(script);
    unsafe { PostMessageW(Some(hwnd), WM_APP_DOUYIN_COMMAND, WPARAM(0), LPARAM(0)).is_ok() }
}

unsafe fn drain_bridge_scripts(hwnd: HWND) {
    let scripts: Vec<String> = match PENDING_BRIDGE_SCRIPTS.get() {
        Some(slot) => slot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .drain(..)
            .collect(),
        None => return,
    };
    if scripts.is_empty() {
        return;
    }
    let Some(state) = window_state(hwnd) else {
        return;
    };
    let Some(webview) = state.webview.as_ref() else {
        return;
    };
    for script in scripts {
        let script = HSTRING::from(script);
        let handler = ExecuteScriptCompletedHandler::create(Box::new(|_, _| Ok(())));
        let _ = webview.ExecuteScript(&script, &handler);
    }
}

/// 覆盖快捷抖音 WebView2 用户数据目录（默认 `%LOCALAPPDATA%\WinX\EBWebView`）。
/// 供嵌入方复用已有登录态目录；未设置时保持 WinX 独立默认值。
static WEBVIEW_DATA_DIR: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();

pub fn set_webview_data_dir(dir: PathBuf) {
    let slot = WEBVIEW_DATA_DIR.get_or_init(|| Mutex::new(None));
    *slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(dir);
}

fn webview_data_dir() -> PathBuf {
    if let Some(slot) = WEBVIEW_DATA_DIR.get() {
        let configured = slot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(dir) = configured {
            return dir;
        }
    }
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("APPDATA").map(PathBuf::from))
        .unwrap_or_else(std::env::temp_dir);
    base.join("WinX").join("EBWebView")
}

fn show_and_focus(hwnd: HWND) {
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        } else {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
        let _ = UpdateWindow(hwnd);
        let _ = SetForegroundWindow(hwnd);
    }
}

fn show_error_dialog(message: &str) {
    let text = HSTRING::from(message);
    let caption = HSTRING::from("WinX");
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(text.as_ptr()),
            PCWSTR(caption.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

unsafe fn window_state(hwnd: HWND) -> Option<&'static mut WindowState> {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState;
    if ptr.is_null() {
        None
    } else {
        Some(&mut *ptr)
    }
}

unsafe fn resize_webview(hwnd: HWND) {
    if let Some(state) = window_state(hwnd) {
        if let Some(controller) = &state.controller {
            let mut rect = RECT::default();
            if GetClientRect(hwnd, &mut rect).is_ok() {
                let _ = controller.SetBounds(RECT {
                    left: 0,
                    top: 0,
                    right: rect.right,
                    bottom: rect.bottom,
                });
            }
        }
    }
}

unsafe extern "system" fn douyin_window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_SIZE => {
            resize_webview(hwnd);
            LRESULT(0)
        }
        WM_APP_DOUYIN_COMMAND => {
            drain_bridge_scripts(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            if let Some(state) = window_state(hwnd) {
                if let Some(controller) = state.controller.take() {
                    let _ = controller.Close();
                }
                state.webview = None;
            }
            clear_bridge_state();
            let raw = hwnd.0 as isize;
            let _ = QUICK_DOUYIN_HWND.compare_exchange(raw, 0, Ordering::SeqCst, Ordering::SeqCst);
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_NCDESTROY => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState;
            if !ptr.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webview_data_dir_ends_with_app_webview_folder() {
        let dir = webview_data_dir();
        assert_eq!(
            dir.file_name().and_then(|name| name.to_str()),
            Some("EBWebView")
        );
        assert!(dir.ends_with("WinX/EBWebView") || dir.ends_with("WinX\\EBWebView"));
    }
}
