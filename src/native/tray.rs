//! 独立运行模式的系统托盘图标：隐藏灵动岛后仍可左键恢复 / 右键打开菜单。
//!
//! 托盘图标仅由 `NativeWindow::set_standalone_mode(true)` 启动的独立 GUI 进程创建，
//! 图标为运行时生成的暖金 / 赤陶品牌小图标（32×32，
//! 与界面主题一致），不依赖外部资源文件。

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;

use windows::core::{BOOL, PCWSTR};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HGDIOBJ,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, DestroyIcon, DestroyMenu, GetCursorPos,
    LoadIconW, PostMessageW, SetForegroundWindow, TrackPopupMenu, HICON, ICONINFO, IDI_APPLICATION,
    MF_SEPARATOR, MF_STRING, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    WM_APP, WM_NULL,
};

/// 托盘图标回调消息（投递到灵动岛分层窗口，窗口隐藏时仍可接收）。
pub(crate) const WM_APP_TRAY: u32 = WM_APP + 11;

pub(crate) const MENU_TOGGLE: usize = 1;
pub(crate) const MENU_SETTINGS: usize = 2;
pub(crate) const MENU_EXIT: usize = 3;
pub(crate) const MENU_DOUYIN: usize = 4;

const TRAY_ID: u32 = 1;
const TRAY_WIDTH: i32 = 32;
const TRAY_HEIGHT: i32 = 32;

pub(crate) struct TrayIcon {
    hwnd: isize,
    icon: isize,
    owns_icon: bool,
    added: bool,
}

impl TrayIcon {
    /// 将托盘图标挂到灵动岛窗口上；创建失败返回 `None`（不影响灵动岛主体功能）。
    pub(crate) fn new(hwnd: isize) -> Option<Self> {
        let hwnd = HWND(hwnd as *mut c_void);
        let (icon, owns_icon) = match create_brand_icon() {
            Some(icon) => (icon, true),
            None => (unsafe { LoadIconW(None, IDI_APPLICATION) }.ok()?, false),
        };
        let mut data = base_data(hwnd, icon);
        data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        data.uCallbackMessage = WM_APP_TRAY;
        write_tip(&mut data, "WinX 灵动岛 · 左键显示/隐藏 · Ctrl+Alt+Q");
        let added = unsafe { Shell_NotifyIconW(NIM_ADD, &data).as_bool() };
        if !added {
            if owns_icon {
                let _ = unsafe { DestroyIcon(icon) };
            }
            return None;
        }
        Some(Self {
            hwnd: hwnd.0 as isize,
            icon: icon.0 as isize,
            owns_icon,
            added: true,
        })
    }

    /// 更新托盘悬浮提示，让用户知道当前灵动岛是显示还是隐藏状态。
    pub(crate) fn set_visible(&self, visible: bool) {
        if !self.added {
            return;
        }
        let mut data = base_data(
            HWND(self.hwnd as *mut c_void),
            HICON(self.icon as *mut c_void),
        );
        data.uFlags = NIF_TIP;
        if visible {
            write_tip(&mut data, "WinX 灵动岛 · 显示中（左键隐藏 · Ctrl+Alt+Q）");
        } else {
            write_tip(&mut data, "WinX 灵动岛 · 已隐藏（左键显示 · Ctrl+Alt+Q）");
        }
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
        }
    }

    fn remove(&mut self) {
        if !self.added {
            return;
        }
        self.added = false;
        let data = base_data(
            HWND(self.hwnd as *mut c_void),
            HICON(self.icon as *mut c_void),
        );
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &data);
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        self.remove();
        if self.owns_icon {
            let _ = unsafe { DestroyIcon(HICON(self.icon as *mut c_void)) };
        }
    }
}

fn base_data(hwnd: HWND, icon: HICON) -> NOTIFYICONDATAW {
    let mut data = NOTIFYICONDATAW::default();
    data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = hwnd;
    data.uID = TRAY_ID;
    data.hIcon = icon;
    data
}

fn write_tip(data: &mut NOTIFYICONDATAW, text: &str) {
    data.szTip = [0u16; 128];
    let units: Vec<u16> = text.encode_utf16().take(127).collect();
    data.szTip[..units.len()].copy_from_slice(&units);
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 右键托盘图标弹出原生菜单；返回选中的菜单命令（`MENU_*`）。
///
/// `allow_exit` 为真时显示退出项；
/// `quick_douyin` 开启时插入「刷抖音」快捷入口。
pub(crate) fn popup_menu(
    hwnd: isize,
    island_visible: bool,
    allow_exit: bool,
    quick_douyin: bool,
) -> Option<usize> {
    let hwnd = HWND(hwnd as *mut c_void);
    unsafe {
        let menu = CreatePopupMenu().ok()?;
        let toggle_label = if island_visible {
            "隐藏灵动岛"
        } else {
            "显示灵动岛"
        };
        let toggle_wide = wide(toggle_label);
        let settings_wide = wide("打开设置面板");
        let exit_wide = wide("退出 WinX");
        let douyin_wide = wide("刷抖音");
        let _ = AppendMenuW(menu, MF_STRING, MENU_TOGGLE, PCWSTR(toggle_wide.as_ptr()));
        if quick_douyin {
            let _ = AppendMenuW(menu, MF_STRING, MENU_DOUYIN, PCWSTR(douyin_wide.as_ptr()));
        }
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            MENU_SETTINGS,
            PCWSTR(settings_wide.as_ptr()),
        );
        if allow_exit {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, MENU_EXIT, PCWSTR(exit_wide.as_ptr()));
        }

        let mut point = POINT::default();
        let _ = GetCursorPos(&mut point);
        let _ = SetForegroundWindow(hwnd);
        let selected = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD,
            point.x,
            point.y,
            None,
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);
        // 让托盘菜单正确响应点击外部关闭（KB135788）。
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let command = selected.0 as usize;
        (command != 0).then_some(command)
    }
}

/// 生成 32×32 暖金→赤陶品牌托盘图标（4 点采样抗锯齿的圆角方块 + 白色星芒）。
fn create_brand_icon() -> Option<HICON> {
    let width = TRAY_WIDTH as usize;
    let height = TRAY_HEIGHT as usize;
    let mut pixels = vec![0u8; width * height * 4];
    // 预计算星芒多边形顶点（与界面 Sparkle 图标一致：中心 (16,15)，8 个尖角）。
    let star = star_points(16.0, 15.0, 9.0, 2.3, 8);
    for y in 0..height {
        for x in 0..width {
            let mut accum = [0f32; 4];
            let samples = 4.0f32;
            for (sx, sy) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
                let px = x as f32 + sx;
                let py = y as f32 + sy;
                let sample = sample_icon(px, py, &star);
                for (index, value) in sample.iter().enumerate() {
                    accum[index] += *value;
                }
            }
            let r = accum[0] / samples;
            let g = accum[1] / samples;
            let b = accum[2] / samples;
            let a = accum[3] / samples;
            // DIB 采用 positive height（bottom-up），按 y 翻转写入。
            let row = height - 1 - y;
            let offset = (row * width + x) * 4;
            pixels[offset] = (b * 255.0).round().clamp(0.0, 255.0) as u8;
            pixels[offset + 1] = (g * 255.0).round().clamp(0.0, 255.0) as u8;
            pixels[offset + 2] = (r * 255.0).round().clamp(0.0, 255.0) as u8;
            pixels[offset + 3] = (a * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    unsafe {
        let dc = CreateCompatibleDC(None);
        if dc.0.is_null() {
            return None;
        }
        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: TRAY_WIDTH,
            biHeight: TRAY_HEIGHT,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        let mut bits: *mut c_void = null_mut();
        let color = match CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(bitmap) if !bits.is_null() => bitmap,
            _ => {
                let _ = DeleteDC(dc);
                return None;
            }
        };
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u8, pixels.len());
        let mask_bits = vec![0u8; (TRAY_WIDTH * TRAY_HEIGHT / 8) as usize];
        let mask: HBITMAP = CreateBitmap(
            TRAY_WIDTH,
            TRAY_HEIGHT,
            1,
            1,
            Some(mask_bits.as_ptr() as *const c_void),
        );
        let info = ICONINFO {
            fIcon: BOOL(1),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: color,
        };
        let icon = CreateIconIndirect(&info).ok();
        let _ = DeleteObject(HGDIOBJ(color.0));
        let _ = DeleteObject(HGDIOBJ(mask.0));
        let _ = DeleteDC(dc);
        icon
    }
}

fn sample_icon(px: f32, py: f32, star: &[(f32, f32)]) -> [f32; 4] {
    // 圆角方块：margin 2px，圆角 9px；用 SDF 估算 1px 抗锯齿覆盖率。
    let cx = 16.0f32;
    let cy = 16.0f32;
    let half = 14.0f32;
    let radius = 9.0f32;
    let qx = ((px - cx).abs() - (half - radius)).max(0.0);
    let qy = ((py - cy).abs() - (half - radius)).max(0.0);
    let distance = (qx * qx + qy * qy).sqrt()
        + ((px - cx).abs() - half)
            .max((py - cy).abs() - half)
            .min(0.0)
        - radius;
    let coverage = (0.5 - distance).clamp(0.0, 1.0);
    if coverage <= 0.0 {
        return [0.0, 0.0, 0.0, 0.0];
    }
    // 暖金 (#C8812D) → 赤陶 (#AC4F35) 对角渐变。
    let t = (((px - 2.0) + (py - 2.0)) / 56.0).clamp(0.0, 1.0);
    let mut rgb = [
        (200.0 + (172.0 - 200.0) * t) / 255.0,
        (129.0 + (79.0 - 129.0) * t) / 255.0,
        (45.0 + (53.0 - 45.0) * t) / 255.0,
    ];
    if point_in_polygon(px, py, star) {
        rgb = [1.0, 1.0, 1.0];
    } else if (px - 23.2).powi(2) + (py - 8.0).powi(2) <= 1.7 * 1.7 {
        rgb = [1.0, 0.97, 0.92];
    }
    [rgb[0], rgb[1], rgb[2], coverage]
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

fn point_in_polygon(x: f32, y: f32, points: &[(f32, f32)]) -> bool {
    let mut inside = false;
    let mut j = points.len() - 1;
    for i in 0..points.len() {
        let (xi, yi) = points[i];
        let (xj, yj) = points[j];
        if ((yi > y) != (yj > y)) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brand_icon_is_generated_with_star_center_inside() {
        let star = star_points(16.0, 15.0, 9.0, 2.3, 8);
        assert!(point_in_polygon(16.0, 15.0, &star));
        assert!(!point_in_polygon(3.0, 3.0, &star));
        let icon = create_brand_icon().expect("应能生成托盘品牌图标");
        let _ = unsafe { DestroyIcon(icon) };
    }
}
