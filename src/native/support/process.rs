//! Windows 进程枚举与媒体来源 AUMID 匹配共享工具。
//!
//! 应用图标兜底（`app_icon`）、应用音量合成器匹配（`volume`）与网易云进程探活都依赖
//! ToolHelp 进程快照；统一收敛在这里，避免重复实现与别名表漂移。

use std::mem::size_of;

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};

/// 一条进程快照记录（PID 与可执行文件名，如 `KuGou.exe`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProcessEntry {
    pub pid: u32,
    pub exe_name: String,
}

/// 枚举当前会话可见的进程（ToolHelp 快照失败时返回空列表）。
pub(crate) fn list_processes() -> Vec<ProcessEntry> {
    let mut processes = Vec::new();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return processes;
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
            processes.push(ProcessEntry {
                pid: entry.th32ProcessID,
                exe_name,
            });
            has_entry = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
    processes
}

/// 判断 SMTC `SourceAppUserModelId` 是否对应某个进程映像名。
///
/// 同时覆盖：AUMID 本身就是 exe 名/路径、UWP `包名!应用名`、包名包含进程名，以及
/// 本地化显示名/商店 AUMID 的常见播放器别名。
pub(crate) fn aumid_matches_process(aumid: &str, exe_name: &str) -> bool {
    let aumid = aumid.trim();
    if aumid.is_empty() {
        return false;
    }
    let lower = aumid.to_ascii_lowercase();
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
    {
        return true;
    }
    if (stem.len() >= 4 && lower.contains(stem)) || (lower.len() >= 4 && stem.contains(&lower)) {
        return true;
    }
    const ALIASES: &[(&str, &[&str])] = &[
        ("抖音", &["douyin"]),
        ("酷狗", &["kugou"]),
        ("网易云", &["cloudmusic"]),
        ("qq音乐", &["qqmusic"]),
        ("qqmusic", &["qqmusic"]),
        ("汽水", &["soda"]),
        ("哔哩", &["bilibili"]),
        ("bilibili", &["bilibili"]),
        ("edge", &["msedge"]),
        ("chrome", &["chrome"]),
        ("firefox", &["firefox"]),
        ("spotify", &["spotify"]),
        ("zunemusic", &["music.ui"]),
        ("groove", &["music.ui"]),
    ];
    ALIASES
        .iter()
        .any(|(keyword, stems)| lower.contains(keyword) && (*stems).contains(&stem))
}

/// 按 AUMID 找到所有匹配进程的 PID（保持快照顺序、去重）。
pub(crate) fn running_process_ids_for_aumid(aumid: &str) -> Vec<u32> {
    let mut ids = Vec::new();
    for process in list_processes() {
        if aumid_matches_process(aumid, &process.exe_name) && !ids.contains(&process.pid) {
            ids.push(process.pid);
        }
    }
    ids
}

/// 查询单个进程的可执行文件全路径（只读查询，失败返回 `None`）。
pub(crate) fn process_image_path(pid: u32) -> Option<String> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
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
        if !ok || length == 0 {
            return None;
        }
        let path = String::from_utf16_lossy(&buffer[..length as usize]);
        (!path.is_empty()).then_some(path)
    }
}

/// 按 AUMID 解析匹配进程的可执行文件路径（去重，最多 `limit` 个）。
pub(crate) fn running_process_paths_for_aumid(aumid: &str, limit: usize) -> Vec<String> {
    let mut paths = Vec::new();
    for pid in running_process_ids_for_aumid(aumid) {
        let Some(path) = process_image_path(pid) else {
            continue;
        };
        if !paths.contains(&path) {
            paths.push(path);
            if paths.len() >= limit {
                break;
            }
        }
    }
    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_aumids_to_process_names_and_aliases() {
        assert!(aumid_matches_process("MSEdge", "msedge.exe"));
        assert!(aumid_matches_process("Chrome", "chrome.exe"));
        assert!(aumid_matches_process("kugou", "KuGou.exe"));
        assert!(aumid_matches_process("KuGou.exe", "KuGou.exe"));
        assert!(aumid_matches_process("cloudmusic.exe", "cloudmusic.exe"));
        assert!(aumid_matches_process("Tencent.QQMusic", "QQMusic.exe"));
        assert!(aumid_matches_process("QQ音乐", "QQMusic.exe"));
        assert!(aumid_matches_process("酷狗音乐", "KuGou.exe"));
        assert!(aumid_matches_process(
            "Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic",
            "Music.UI.exe"
        ));
        assert!(!aumid_matches_process("MSEdge", "explorer.exe"));
        assert!(!aumid_matches_process("kugou", "explorer.exe"));
        assert!(!aumid_matches_process("", "KuGou.exe"));
    }

    #[test]
    fn list_processes_contains_current_process() {
        let current = std::process::id();
        let processes = list_processes();
        assert!(processes.iter().any(|process| process.pid == current));
        if let Some(entry) = processes.iter().find(|process| process.pid == current) {
            let path = process_image_path(current).expect("当前进程路径应可读");
            assert!(path
                .to_ascii_lowercase()
                .ends_with(&entry.exe_name.to_ascii_lowercase()));
        }
    }
}
