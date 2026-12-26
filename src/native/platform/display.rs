//! 桌面显示状态探测：前台全屏应用检测与多显示器目标解析。
//!
//! 只做只读查询，不发送输入、不激活窗口：
//! - 通过 `SHQueryUserNotificationState` 判断前台全屏应用 / 独占 D3D 全屏 / 演示模式；
//!   再以“无标题栏且窗口矩形覆盖整个显示器”的前台窗口作为兜底（排除最大化普通窗口与桌面壳层，
//!   避免任务栏自动隐藏时误判）；
//! - 通过 `EnumDisplayMonitors` 枚举显示器，为固定显示器设置解析目标显示器中心点，
//!   交给 `winx-ui` 的 `refresh_monitor_at` 切换工作区与 DPI。

use std::mem::size_of;

use windows::core::BOOL;
use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
};
use windows::Win32::UI::Shell::{
    SHQueryUserNotificationState, QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetWindowLongW, GetWindowRect, IsIconic, IsWindowVisible,
    GWL_STYLE, MONITORINFOF_PRIMARY, WS_CAPTION,
};

use crate::settings::MonitorChoice;

/// 前台是否处于全屏应用 / 独占全屏游戏 / 演示模式。
pub fn foreground_is_fullscreen() -> bool {
    unsafe {
        if let Ok(state) = SHQueryUserNotificationState() {
            if state == QUNS_BUSY
                || state == QUNS_RUNNING_D3D_FULL_SCREEN
                || state == QUNS_PRESENTATION_MODE
            {
                return true;
            }
        }
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() || !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return false;
        }
        let mut class_buf = [0u16; 64];
        let class_len = GetClassNameW(hwnd, &mut class_buf);
        if class_len > 0 {
            let class = String::from_utf16_lossy(&class_buf[..class_len as usize]);
            if matches!(
                class.as_str(),
                "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
            ) {
                return false;
            }
        }
        // 带标题栏的窗口（普通最大化、任务栏自动隐藏时的最大化窗口）不视为全屏；
        // 真正的无边框全屏/游戏窗口才继续做矩形覆盖判断。
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        if style & WS_CAPTION.0 != 0 {
            return false;
        }
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return false;
        }
        let monitor = windows::Win32::Graphics::Gdi::MonitorFromWindow(
            hwnd,
            windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTONEAREST,
        );
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return false;
        }
        let screen = info.rcMonitor;
        rect.left <= screen.left + 1
            && rect.top <= screen.top + 1
            && rect.right >= screen.right - 1
            && rect.bottom >= screen.bottom - 1
    }
}

struct MonitorEntry {
    center: (i32, i32),
    primary: bool,
}

unsafe extern "system" fn collect_monitor(
    monitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let entries = &mut *(lparam.0 as *mut Vec<MonitorEntry>);
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if GetMonitorInfoW(monitor, &mut info).as_bool() {
        let screen = info.rcMonitor;
        entries.push(MonitorEntry {
            center: (
                screen.left + (screen.right - screen.left) / 2,
                screen.top + (screen.bottom - screen.top) / 2,
            ),
            primary: info.dwFlags & MONITORINFOF_PRIMARY != 0,
        });
    }
    BOOL(1)
}

fn enumerate_monitors() -> Vec<MonitorEntry> {
    let mut entries = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(collect_monitor),
            LPARAM(&mut entries as *mut Vec<MonitorEntry> as isize),
        );
    }
    entries
}

/// 解析设置中选择的显示器目标点；`Cursor` 返回 `None`（沿用鼠标所在显示器）。
pub fn monitor_target_point(choice: MonitorChoice) -> Option<(i32, i32)> {
    if choice == MonitorChoice::Cursor {
        return None;
    }
    let entries = enumerate_monitors();
    if entries.is_empty() {
        return None;
    }
    let primary = entries
        .iter()
        .find(|entry| entry.primary)
        .unwrap_or(&entries[0]);
    if choice == MonitorChoice::Primary {
        return Some(primary.center);
    }
    let order = match choice {
        MonitorChoice::Display2 => 0,
        MonitorChoice::Display3 => 1,
        MonitorChoice::Display4 => 2,
        MonitorChoice::Cursor | MonitorChoice::Primary => 0,
    };
    let secondary: Vec<&MonitorEntry> = entries.iter().filter(|entry| !entry.primary).collect();
    if let Some(entry) = secondary.get(order) {
        return Some(entry.center);
    }
    // 没有对应的副屏时回退到主屏，避免窗口落到不可见的坐标。
    Some(primary.center)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enumerates_monitors_and_resolves_primary_target() {
        let entries = enumerate_monitors();
        if entries.is_empty() {
            return;
        }
        assert_eq!(monitor_target_point(MonitorChoice::Cursor), None);
        assert!(monitor_target_point(MonitorChoice::Primary).is_some());
        // 没有对应副屏时应回退主屏，而不是返回不可见坐标。
        assert!(monitor_target_point(MonitorChoice::Display4).is_some());
        // 检测函数本身只读且不应 panic（当前前台窗口不一定是全屏）。
        let _ = foreground_is_fullscreen();
    }
}
