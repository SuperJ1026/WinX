//! 当前音乐播放应用的会话音量与静音控制（Windows 音量合成器 / Core Audio）。
//!
//! 通过 SMTC 的 `SourceAppUserModelId` 匹配正在播放音乐应用的进程，再在默认输出设备上
//! 枚举 `IAudioSessionManager2` 会话，用 `ISimpleAudioVolume` 只调节该应用的独立音量与静音，
//! **不会改变系统总音量**，也不影响其它应用的声音。
//!
//! 媒体工作线程（MTA）持有 [`VolumeController`]：每轮轮询读取当前曲目所属应用的会话状态并写入
//! [`super::media::MediaSnapshot`] 的 `volume_*` 字段；灵动岛滑块、静音按钮、鼠标滚轮、控制台与
//! 宿主插件命令都通过 `MediaCommand` 回到同一工作线程执行，避免跨线程调用 COM。

use std::time::{Duration, Instant};

use windows::core::Interface;
use windows::Win32::Media::Audio::{
    eConsole, eRender, AudioSessionState, AudioSessionStateActive, AudioSessionStateExpired,
    IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator, ISimpleAudioVolume,
    MMDeviceEnumerator,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
};

use super::audio::device_id_string;
use crate::native::support::process;
use crate::native::VolumeState;

/// 目标应用进程列表的缓存刷新间隔（应用重启/多进程变化后重新匹配）。
const TARGET_REFRESH_INTERVAL: Duration = Duration::from_millis(1500);

/// 把 Windows 标量音量（0.0..=1.0）转换为 0..=100 的整数百分比（四舍五入）。
pub fn percent_from_scalar(scalar: f32) -> u8 {
    if !scalar.is_finite() {
        return 0;
    }
    (scalar.clamp(0.0, 1.0) * 100.0).round() as u8
}

/// 把 0..=100 的百分比换算为 Core Audio 标量音量。
pub fn scalar_from_percent(percent: u8) -> f32 {
    percent.min(100) as f32 / 100.0
}

/// 在当前音量上叠加步进（例如滚轮每格 ±2），夹在 0..=100。
pub(super) fn stepped_percent(current: u8, delta: i16) -> u8 {
    (current as i32 + delta as i32).clamp(0, 100) as u8
}

struct TargetApp {
    aumid: String,
    process_ids: Vec<u32>,
    resolved_at: Instant,
}

struct AudioSessionEntry {
    state: AudioSessionState,
    volume: ISimpleAudioVolume,
}

fn preferred_session_index(sessions: &[AudioSessionEntry]) -> Option<usize> {
    if sessions.is_empty() {
        return None;
    }
    Some(
        sessions
            .iter()
            .position(|session| session.state == AudioSessionStateActive)
            .unwrap_or(0),
    )
}

/// 当前音乐播放应用的会话音量控制器：按 AUMID 解析目标进程并控其 `ISimpleAudioVolume`。
pub struct VolumeController {
    enumerator: Option<IMMDeviceEnumerator>,
    session_manager: Option<IAudioSessionManager2>,
    device_id: Option<String>,
    target: Option<TargetApp>,
    com_initialized: bool,
}

impl VolumeController {
    pub fn new() -> Self {
        // 媒体工作线程已通过 RoInitialize(MTA) 初始化 COM；这里显式再初始化一次用于配对
        // Drop 里的 CoUninitialize，使控制器在任何 MTA 线程上创建都自洽。
        let com_initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok().is_ok() };
        Self {
            enumerator: None,
            session_manager: None,
            device_id: None,
            target: None,
            com_initialized,
        }
    }

    fn ensure_session_manager(&mut self) -> bool {
        unsafe {
            if self.enumerator.is_none() {
                self.enumerator = CoCreateInstance(
                    &MMDeviceEnumerator,
                    None::<&windows::core::IUnknown>,
                    CLSCTX_ALL,
                )
                .ok();
            }
            let Some(enumerator) = self.enumerator.as_ref() else {
                return false;
            };
            let Ok(device) = enumerator.GetDefaultAudioEndpoint(eRender, eConsole) else {
                self.session_manager = None;
                self.device_id = None;
                return false;
            };
            let device_id = device_id_string(&device);
            if self.session_manager.is_some() && self.device_id == device_id {
                return true;
            }
            let manager: Result<IAudioSessionManager2, _> = device.Activate(CLSCTX_ALL, None);
            match manager {
                Ok(manager) => {
                    self.session_manager = Some(manager);
                    self.device_id = device_id;
                    true
                }
                Err(_) => {
                    self.session_manager = None;
                    self.device_id = None;
                    false
                }
            }
        }
    }

    fn target_process_ids(&mut self, aumid: &str) -> Vec<u32> {
        let key = aumid.trim().to_ascii_lowercase();
        if let Some(target) = &self.target {
            if target.aumid == key && target.resolved_at.elapsed() < TARGET_REFRESH_INTERVAL {
                return target.process_ids.clone();
            }
        }
        let process_ids: Vec<u32> = process::running_process_ids_for_aumid(aumid)
            .into_iter()
            .take(32)
            .collect();
        self.target = Some(TargetApp {
            aumid: key,
            process_ids: process_ids.clone(),
            resolved_at: Instant::now(),
        });
        process_ids
    }

    fn find_sessions(&mut self, aumid: &str) -> Option<Vec<AudioSessionEntry>> {
        if !self.ensure_session_manager() {
            return None;
        }
        let process_ids = self.target_process_ids(aumid);
        if process_ids.is_empty() {
            return None;
        }
        let manager = self.session_manager.as_ref()?;
        let enumerator = unsafe { manager.GetSessionEnumerator() }.ok()?;
        let count = unsafe { enumerator.GetCount() }.ok()?;
        let mut sessions = Vec::new();
        for index in 0..count {
            let Ok(control) = (unsafe { enumerator.GetSession(index) }) else {
                continue;
            };
            let Ok(control2) = control.cast::<IAudioSessionControl2>() else {
                continue;
            };
            let pid = unsafe { control2.GetProcessId() }.unwrap_or(0);
            if !process_ids.contains(&pid) {
                continue;
            }
            let state = unsafe { control.GetState() }.unwrap_or(AudioSessionStateExpired);
            if state == AudioSessionStateExpired {
                continue;
            }
            let Ok(volume) = control.cast::<ISimpleAudioVolume>() else {
                continue;
            };
            sessions.push(AudioSessionEntry { state, volume });
        }
        (!sessions.is_empty()).then_some(sessions)
    }

    /// 读取当前音乐播放应用的会话音量与静音；无媒体应用或无音频会话时返回不可用状态。
    pub fn read_for_app(&mut self, aumid: Option<&str>) -> VolumeState {
        let Some(aumid) = aumid.map(str::trim).filter(|id| !id.is_empty()) else {
            return VolumeState::default();
        };
        let Some(sessions) = self.find_sessions(aumid) else {
            return VolumeState::default();
        };
        let Some(session) =
            preferred_session_index(&sessions).and_then(|index| sessions.get(index))
        else {
            return VolumeState::default();
        };
        unsafe {
            match (session.volume.GetMasterVolume(), session.volume.GetMute()) {
                (Ok(volume), Ok(muted)) => VolumeState {
                    available: true,
                    percent: percent_from_scalar(volume),
                    muted: muted.as_bool(),
                },
                _ => VolumeState::default(),
            }
        }
    }

    /// 设置当前音乐播放应用的会话主音量（0..=100）；目标大于 0 时同时取消该应用静音。
    pub fn set_percent(&mut self, percent: u8, aumid: Option<&str>) -> VolumeState {
        let Some(aumid) = aumid.map(str::trim).filter(|id| !id.is_empty()) else {
            return VolumeState::default();
        };
        let Some(sessions) = self.find_sessions(aumid) else {
            return VolumeState::default();
        };
        let percent = percent.min(100);
        let scalar = scalar_from_percent(percent);
        unsafe {
            for session in &sessions {
                if percent > 0 {
                    let _ = session.volume.SetMute(false, std::ptr::null());
                }
                let _ = session.volume.SetMasterVolume(scalar, std::ptr::null());
            }
        }
        self.read_for_app(Some(aumid))
    }

    /// 在当前音乐应用会话音量上叠加步进百分比。
    pub fn step(&mut self, delta: i16, aumid: Option<&str>) -> VolumeState {
        if delta == 0 {
            return self.read_for_app(aumid);
        }
        let current = self.read_for_app(aumid);
        if !current.available {
            return current;
        }
        self.set_percent(stepped_percent(current.percent, delta), aumid)
    }

    /// 切换当前音乐播放应用的会话静音（保留标量音量）。
    pub fn toggle_mute(&mut self, aumid: Option<&str>) -> VolumeState {
        let Some(aumid) = aumid.map(str::trim).filter(|id| !id.is_empty()) else {
            return VolumeState::default();
        };
        let Some(sessions) = self.find_sessions(aumid) else {
            return VolumeState::default();
        };
        let Some(preferred) =
            preferred_session_index(&sessions).and_then(|index| sessions.get(index))
        else {
            return VolumeState::default();
        };
        let muted = unsafe { preferred.volume.GetMute() }
            .map(|mute| mute.as_bool())
            .unwrap_or(false);
        unsafe {
            for session in &sessions {
                let _ = session.volume.SetMute(!muted, std::ptr::null());
            }
        }
        self.read_for_app(Some(aumid))
    }
}

impl Default for VolumeController {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for VolumeController {
    fn drop(&mut self) {
        self.session_manager = None;
        self.enumerator = None;
        self.target = None;
        if self.com_initialized {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_scalar_and_percent_with_rounding_and_clamping() {
        assert_eq!(percent_from_scalar(0.0), 0);
        assert_eq!(percent_from_scalar(0.004), 0);
        assert_eq!(percent_from_scalar(0.006), 1);
        assert_eq!(percent_from_scalar(0.5), 50);
        assert_eq!(percent_from_scalar(1.0), 100);
        assert_eq!(percent_from_scalar(1.4), 100);
        assert_eq!(percent_from_scalar(-0.2), 0);
        assert_eq!(percent_from_scalar(f32::NAN), 0);
        assert!((scalar_from_percent(0) - 0.0).abs() < f32::EPSILON);
        assert!((scalar_from_percent(35) - 0.35).abs() < 0.0001);
        assert!((scalar_from_percent(100) - 1.0).abs() < f32::EPSILON);
        assert!((scalar_from_percent(140) - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn steps_volume_within_bounds() {
        assert_eq!(stepped_percent(50, 2), 52);
        assert_eq!(stepped_percent(99, 5), 100);
        assert_eq!(stepped_percent(1, -5), 0);
        assert_eq!(stepped_percent(0, -2), 0);
        assert_eq!(stepped_percent(100, 2), 100);
        assert_eq!(stepped_percent(40, 0), 40);
    }

    #[test]
    fn reads_current_app_session_without_panicking() {
        // 只读探测：无目标 / 无正在运行的目标应用都返回不可用状态，不改变系统或应用音量。
        let mut controller = VolumeController::new();
        let none = controller.read_for_app(None);
        assert!(!none.available);
        assert_eq!(none.percent, 0);
        let state = controller.read_for_app(Some("kugou"));
        assert!(state.percent <= 100);
        if !state.available {
            assert_eq!(state.percent, 0);
            assert!(!state.muted);
        }
    }
}
