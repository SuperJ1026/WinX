//! 媒体源应用图标解析：当 SMTC 会话没有专辑封面时，用来源播放器/浏览器的应用图标填充封面位。
//!
//! 解析顺序（全程只读，不激活窗口、不发送输入）：
//! 1. `shell:AppsFolder\<SourceAppUserModelId>`：通过 Windows Shell 的 `IShellItemImageFactory`
//!    获取 128px 图标，适用于 UWP / 打包应用与注册了开始菜单入口的桌面应用（Edge、Chrome、
//!    酷狗、QQ 音乐、网易云音乐、抖音桌面端等）；
//! 2. 若 AUMID 本身是可执行文件/文件路径，直接用 Shell 解析该路径图标；
//! 3. 仍失败时，用 ToolHelp 枚举当前进程，按 AUMID 与进程映像名匹配正在运行的播放器，
//!    再解析该进程 exe 的 Shell 图标；
//! 4. 全部失败返回 `None`，界面回退到现有渐变均衡器占位块。
//!
//! Shell 返回的位图是 32 位非预乘 BGRA；这里转换为 `ImageData` 需要的预乘 alpha BGRA。

use std::ffi::c_void;
use std::mem::size_of;
use std::path::Path;
use std::sync::Arc;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, SIZE};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HGDIOBJ,
};
use windows::Win32::System::Com::IBindCtx;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Registry::{
    RegGetValueW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY,
    SIIGBF_SCALEUP,
};
use winx_ui::gfx::ImageData;

/// 请求的图标画布尺寸（Shell 可能返回更大的位图，由 `GetObjectW` 读取实际尺寸）。
const ICON_REQUEST_SIZE: i32 = 128;
/// Shell 图标位图允许的最大边长，防御异常 provider 返回超大位图。
const ICON_MAX_DIMENSION: i32 = 512;

/// 解析媒体来源应用图标；`aumid` 来自 SMTC `SourceAppUserModelId`。
pub fn load_app_icon(aumid: &str, id: u64) -> Option<ImageData> {
    let aumid = aumid.trim();
    if aumid.is_empty() {
        return None;
    }
    let apps_folder = format!("shell:AppsFolder\\{aumid}");
    if let Some(icon) = load_shell_item_icon(&apps_folder, id) {
        return Some(icon);
    }
    if Path::new(aumid).exists() {
        if let Some(icon) = load_shell_item_icon(aumid, id) {
            return Some(icon);
        }
    }
    if let Some(path) = registry_app_path(aumid) {
        if let Some(icon) = load_shell_item_icon(&path, id) {
            return Some(icon);
        }
    }
    for path in running_process_paths_for_aumid(aumid) {
        if let Some(icon) = load_shell_item_icon(&path, id) {
            return Some(icon);
        }
    }
    None
}

fn load_shell_item_icon(parsing_name: &str, id: u64) -> Option<ImageData> {
    let wide: Vec<u16> = parsing_name
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let factory: IShellItemImageFactory =
        unsafe { SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None::<&IBindCtx>) }.ok()?;
    let bitmap = unsafe {
        factory.GetImage(
            SIZE {
                cx: ICON_REQUEST_SIZE,
                cy: ICON_REQUEST_SIZE,
            },
            SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK | SIIGBF_SCALEUP,
        )
    }
    .ok()?;
    let image = unsafe { hbitmap_to_image(bitmap, id) };
    unsafe {
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
    }
    image
}

/// 把 Shell 返回的 32 位 HBITMAP 转换为预乘 alpha BGRA `ImageData`。
unsafe fn hbitmap_to_image(bitmap: HBITMAP, id: u64) -> Option<ImageData> {
    let mut info = BITMAP::default();
    if GetObjectW(
        HGDIOBJ(bitmap.0),
        size_of::<BITMAP>() as i32,
        Some(&mut info as *mut BITMAP as *mut c_void),
    ) == 0
    {
        return None;
    }
    let width = info.bmWidth;
    let height = info.bmHeight;
    if width <= 0 || height <= 0 || width > ICON_MAX_DIMENSION || height > ICON_MAX_DIMENSION {
        return None;
    }
    let (width_u32, height_u32) = (width as u32, height as u32);
    let mut bmi = BITMAPINFO::default();
    bmi.bmiHeader = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: width,
        biHeight: -height,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
    };
    let mut pixels = vec![0u8; (width_u32 as usize) * (height_u32 as usize) * 4];
    let dc = CreateCompatibleDC(None);
    if dc.0.is_null() {
        return None;
    }
    let lines = GetDIBits(
        dc,
        bitmap,
        0,
        height_u32,
        Some(pixels.as_mut_ptr() as *mut c_void),
        &mut bmi,
        DIB_RGB_COLORS,
    );
    let _ = DeleteDC(dc);
    if lines <= 0 {
        return None;
    }
    let has_alpha = pixels.chunks_exact(4).any(|pixel| pixel[3] != 0);
    if has_alpha {
        premultiply_bgra(&mut pixels);
    } else {
        for pixel in pixels.chunks_exact_mut(4) {
            pixel[3] = 255;
        }
    }
    Some(ImageData::new(id, width_u32, height_u32, Arc::from(pixels)))
}

/// 把非预乘 BGRA 转为预乘 alpha BGRA；完全透明像素清空 RGB 避免边缘发黑/亮边。
fn premultiply_bgra(pixels: &mut [u8]) {
    for pixel in pixels.chunks_exact_mut(4) {
        let alpha = pixel[3] as u32;
        if alpha == 0 {
            pixel[0] = 0;
            pixel[1] = 0;
            pixel[2] = 0;
        } else if alpha < 255 {
            for channel in &mut pixel[..3] {
                *channel = ((*channel as u32 * alpha + 127) / 255) as u8;
            }
        }
    }
}

/// 查询注册表 App Paths：桌面播放器即使以管理员身份运行导致 OpenProcess 失败，
/// 也能按 AUMID 文件名（如 `cloudmusic.exe`）找到 exe 路径再解析图标。
fn registry_app_path(aumid: &str) -> Option<String> {
    let trimmed = aumid.trim().trim_matches('"');
    if trimmed.is_empty() {
        return None;
    }
    let exe = if trimmed.to_ascii_lowercase().ends_with(".exe") {
        trimmed.to_string()
    } else {
        format!("{trimmed}.exe")
    };
    let subkey: Vec<u16> =
        format!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\App Paths\\{exe}")
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        let read = |root: HKEY| -> Option<String> {
            unsafe {
                let mut size: u32 = 0;
                let status = RegGetValueW(
                    root,
                    PCWSTR(subkey.as_ptr()),
                    PCWSTR::null(),
                    RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
                    None,
                    None,
                    Some(&mut size),
                );
                if status.0 != 0 || size == 0 {
                    return None;
                }
                let mut buffer = vec![0u16; (size as usize / 2) + 1];
                let mut length = size;
                let status = RegGetValueW(
                    root,
                    PCWSTR(subkey.as_ptr()),
                    PCWSTR::null(),
                    RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
                    None,
                    Some(buffer.as_mut_ptr() as *mut c_void),
                    Some(&mut length),
                );
                if status.0 != 0 || length == 0 {
                    return None;
                }
                let units = (length as usize / 2).saturating_sub(1);
                let path = String::from_utf16_lossy(&buffer[..units]);
                let path = path.trim().trim_matches('"').trim().to_string();
                (!path.is_empty() && Path::new(&path).exists()).then_some(path)
            }
        };
        if let Some(path) = read(root) {
            return Some(path);
        }
    }
    None
}

fn aumid_matches_process(aumid: &str, exe_name: &str) -> bool {
    let lower = aumid.trim().to_ascii_lowercase();
    let exe = exe_name.trim().to_ascii_lowercase();
    let stem = exe.strip_suffix(".exe").unwrap_or(&exe);
    if stem.len() < 3 {
        return false;
    }
    if lower == exe
        || lower == stem
        || lower.ends_with(&format!("!{stem}"))
        || lower.ends_with(&format!("!{exe}"))
        || lower.ends_with(&format!("\\{exe}"))
        || lower.ends_with(&format!("/{exe}"))
        || (stem.len() >= 4 && lower.contains(stem))
    {
        return true;
    }
    // 个别桌面播放器/商店版会返回本地化显示名作为 AUMID，用常见播放器别名兜底匹配进程名。
    const ALIASES: &[(&str, &str)] = &[
        ("抖音", "douyin"),
        ("酷狗", "kugou"),
        ("网易云", "cloudmusic"),
        ("qq音乐", "qqmusic"),
        ("qqmusic", "qqmusic"),
        ("汽水", "soda"),
        ("哔哩", "bilibili"),
        ("bilibili", "bilibili"),
    ];
    ALIASES
        .iter()
        .any(|(keyword, alias)| lower.contains(keyword) && stem == *alias)
}

fn running_process_paths_for_aumid(aumid: &str) -> Vec<String> {
    let mut paths = Vec::new();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return paths;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut has_entry = Process32FirstW(snapshot, &mut entry).is_ok();
        while has_entry {
            let name_len = entry
                .szExeFile
                .iter()
                .position(|&ch| ch == 0)
                .unwrap_or(entry.szExeFile.len());
            let exe_name = String::from_utf16_lossy(&entry.szExeFile[..name_len]);
            if aumid_matches_process(aumid, &exe_name) {
                if let Ok(process) = OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION,
                    false,
                    entry.th32ProcessID,
                ) {
                    let mut buffer = [0u16; 1024];
                    let mut length = buffer.len() as u32;
                    let ok = QueryFullProcessImageNameW(
                        process,
                        PROCESS_NAME_WIN32,
                        windows::core::PWSTR(buffer.as_mut_ptr()),
                        &mut length,
                    )
                    .is_ok();
                    let _ = CloseHandle(process);
                    if ok && length > 0 {
                        let path = String::from_utf16_lossy(&buffer[..length as usize]);
                        if !path.is_empty() && !paths.contains(&path) {
                            paths.push(path);
                            if paths.len() >= 4 {
                                break;
                            }
                        }
                    }
                }
            }
            has_entry = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn premultiplies_transparent_bgra_pixels() {
        let mut pixels = [200u8, 100, 50, 0, 200, 100, 50, 128, 200, 100, 50, 255];
        premultiply_bgra(&mut pixels);
        assert_eq!(&pixels[0..4], &[0, 0, 0, 0]);
        assert!((pixels[4] as i32 - 100).abs() <= 1);
        assert!((pixels[5] as i32 - 50).abs() <= 1);
        assert!((pixels[6] as i32 - 25).abs() <= 1);
        assert_eq!(&pixels[8..12], &[200, 100, 50, 255]);
    }

    #[test]
    fn matches_aumid_and_process_stems() {
        assert!(aumid_matches_process("MSEdge", "msedge.exe"));
        assert!(aumid_matches_process("Chrome", "chrome.exe"));
        assert!(aumid_matches_process("Kugou", "kugou.exe"));
        assert!(
            aumid_matches_process(
                "Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic",
                "Music.UI.exe"
            ) == false
        );
        assert!(!aumid_matches_process("MSEdge", "explorer.exe"));
    }

    #[test]
    fn extracts_real_shell_icon_or_known_executable_icon() {
        // 媒体工作线程会先 RoInitialize(MTA)，单元测试需要显式初始化 COM 才能解析 Shell 项。
        unsafe {
            let _ = windows::Win32::System::WinRT::RoInitialize(
                windows::Win32::System::WinRT::RO_INIT_MULTITHREADED,
            );
        }
        // explorer.exe 覆盖「AUMID 不是路径 -> 按进程映像名找到 exe -> Shell 解析 exe 图标」回退链。
        let explorer =
            load_app_icon("explorer.exe", 0x1001).expect("应能通过进程回退解析 explorer.exe 图标");
        assert!(explorer.width >= 32 && explorer.height >= 32);
        assert!(explorer.pixels.iter().any(|&byte| byte != 0));
        assert!(explorer.pixels.chunks_exact(4).any(|pixel| pixel[3] > 0));
        // MSEdge 覆盖 shell:AppsFolder\<AUMID> 路径；精简系统上没有 Edge 时跳过。
        if let Some(edge) = load_app_icon("MSEdge", 0x1000) {
            assert!(edge.width >= 32 && edge.height >= 32);
            assert!(edge.pixels.iter().any(|&byte| byte != 0));
        }
    }
}
