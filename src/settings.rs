//! WinX 设置：持久化到 `%APPDATA%\WinX\settings.json`。
//!
//! 所有设置项既可由原生独立设置面板修改，也可由控制台命令与 `WinxSettings` API 读写。

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

const SETTINGS_FILE: &str = "settings.json";
const LYRICS_DISPLAY_KEY: &str = "lyricsDisplay";
const HIDE_ON_FULLSCREEN_KEY: &str = "hideOnFullscreen";
const MONITOR_KEY: &str = "monitor";
const LYRIC_OFFSET_KEY: &str = "lyricOffsetMs";
const QUICK_DOUYIN_KEY: &str = "quickDouyin";
const AUDIO_SPECTRUM_KEY: &str = "audioSpectrum";
const THEME_MODE_KEY: &str = "themeMode";
const AUTO_START_KEY: &str = "autoStart";
const AUTO_AVOID_KEY: &str = "autoAvoid";
const AVOID_SENSITIVITY_KEY: &str = "avoidSensitivity";

/// WinX 独立运行时的设置目录（`%APPDATA%\WinX`，不可用时回退到
/// `%LOCALAPPDATA%\WinX` / 临时目录）。
pub fn standalone_data_dir() -> PathBuf {
    if let Some(roaming) = std::env::var_os("APPDATA") {
        return PathBuf::from(roaming).join("WinX");
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(local).join("WinX");
    }
    std::env::temp_dir().join("WinX")
}

/// 设置文件是否已存在（独立 GUI 首次启动时据此决定是否自动打开设置面板）。
pub fn exists(data_dir: &Path) -> bool {
    data_dir.join(SETTINGS_FILE).is_file()
}

/// 歌词偏移校准范围（毫秒）。
pub const LYRIC_OFFSET_MIN_MS: i64 = -5_000;
pub const LYRIC_OFFSET_MAX_MS: i64 = 5_000;

/// 歌词显示位置。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LyricsDisplayMode {
    /// 在灵动岛窗口内部显示：收起态胶囊自适应展开显示当前歌词行，
    /// 展开态在歌手行位置显示当前歌词行；不再创建/显示独立歌词窗口。
    #[default]
    Island,
    /// 灵动岛下方独立的顶层透明歌词胶囊窗口（整窗鼠标穿透）。
    Overlay,
}

impl LyricsDisplayMode {
    /// 写入设置/状态时使用的稳定字符串。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Island => "island",
            Self::Overlay => "overlay",
        }
    }

    /// 解析设置值或控制台输入（兼容少量别名）。
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "island" | "inline" | "inside" | "on-island" => Some(Self::Island),
            "overlay" | "window" | "standalone" | "float" => Some(Self::Overlay),
            _ => None,
        }
    }

    pub const fn to_u8(self) -> u8 {
        match self {
            Self::Island => 0,
            Self::Overlay => 1,
        }
    }

    pub const fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Overlay,
            _ => Self::Island,
        }
    }

    pub const fn toggle(self) -> Self {
        match self {
            Self::Island => Self::Overlay,
            Self::Overlay => Self::Island,
        }
    }
}

/// 主题模式：跟随系统 / 固定浅色 / 固定深色。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemeChoice {
    /// 跟随 Windows 应用主题（`AppsUseLightTheme`）。
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeChoice {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "system" | "auto" | "os" => Some(Self::System),
            "light" | "day" => Some(Self::Light),
            "dark" | "night" => Some(Self::Dark),
            _ => None,
        }
    }

    pub const fn to_u8(self) -> u8 {
        match self {
            Self::System => 0,
            Self::Light => 1,
            Self::Dark => 2,
        }
    }

    pub const fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Light,
            2 => Self::Dark,
            _ => Self::System,
        }
    }
}

/// 灵动岛停靠显示器选择。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MonitorChoice {
    /// 跟随鼠标所在显示器（显示时确定，保持原有行为）。
    #[default]
    Cursor,
    /// 主显示器。
    Primary,
    /// 第二块显示器（第一个非主屏）。
    Display2,
    /// 第三块显示器（第二个非主屏）。
    Display3,
    /// 第四块显示器（第三个非主屏）。
    Display4,
}

impl MonitorChoice {
    /// 写入设置/状态时使用的稳定字符串。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cursor => "cursor",
            Self::Primary => "primary",
            Self::Display2 => "display2",
            Self::Display3 => "display3",
            Self::Display4 => "display4",
        }
    }

    /// 解析设置值或控制台输入。
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "cursor" | "follow" | "mouse" => Some(Self::Cursor),
            "primary" | "main" => Some(Self::Primary),
            "display2" | "second" | "secondary" | "2" => Some(Self::Display2),
            "display3" | "third" | "3" => Some(Self::Display3),
            "display4" | "fourth" | "4" => Some(Self::Display4),
            _ => None,
        }
    }

    pub const fn to_u8(self) -> u8 {
        match self {
            Self::Cursor => 0,
            Self::Primary => 1,
            Self::Display2 => 2,
            Self::Display3 => 3,
            Self::Display4 => 4,
        }
    }

    pub const fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Primary,
            2 => Self::Display2,
            3 => Self::Display3,
            4 => Self::Display4,
            _ => Self::Cursor,
        }
    }
}

/// 鼠标自动避让灵敏度（触发区外扩距离）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AvoidSensitivity {
    /// 较近触发（下方 12 DIP，左右 14 DIP）。
    Near,
    /// 标准触发（下方 22 DIP，左右 24 DIP）。
    #[default]
    Standard,
    /// 较远触发（下方 34 DIP，左右 36 DIP）。
    Far,
}

impl AvoidSensitivity {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Near => "near",
            Self::Standard => "standard",
            Self::Far => "far",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "near" | "low" | "close" | "sp" | "敏感" => Some(Self::Near),
            "standard" | "normal" | "mid" | "medium" | "default" => Some(Self::Standard),
            "far" | "high" | "wide" => Some(Self::Far),
            _ => None,
        }
    }

    pub const fn to_u8(self) -> u8 {
        match self {
            Self::Near => 0,
            Self::Standard => 1,
            Self::Far => 2,
        }
    }

    pub const fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::Near,
            2 => Self::Far,
            _ => Self::Standard,
        }
    }

    /// 触发区下方外扩距离（DIP）。
    pub const fn bottom_margin_dip(self) -> f32 {
        match self {
            Self::Near => 12.0,
            Self::Standard => 22.0,
            Self::Far => 34.0,
        }
    }

    /// 触发区左右外扩距离（DIP）。
    pub const fn horizontal_margin_dip(self) -> f32 {
        match self {
            Self::Near => 14.0,
            Self::Standard => 24.0,
            Self::Far => 36.0,
        }
    }
}

/// WinX 设置。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WinxSettings {
    /// 歌词显示位置：灵动岛内（默认）或独立顶层歌词胶囊。
    pub lyrics_display: LyricsDisplayMode,
    /// 全屏应用/游戏/演示时自动隐藏灵动岛与歌词层，退出全屏后恢复。
    pub hide_on_fullscreen: bool,
    /// 灵动岛停靠显示器。
    pub monitor: MonitorChoice,
    /// 歌词相对播放进度的偏移（毫秒；正值歌词提前，负值延后）。
    pub lyric_offset_ms: i64,
    /// 快捷刷抖音窗口（可选功能，默认关闭）：开启后可从托盘菜单/设置面板快速打开应用内抖音窗口。
    pub quick_douyin: bool,
    /// 显示真实音频频谱（默认开启）：展开媒体面板右侧与歌词胶囊内的跳动频谱；关闭后不显示。
    pub show_audio_spectrum: bool,
    /// 主题模式（默认跟随系统）。
    pub theme_mode: ThemeChoice,
    /// 开机自动启动（默认关闭，写入当前用户 Run 启动项）。
    pub auto_start: bool,
    /// 鼠标靠近自动避让（默认开启）：收起态胶囊向上收缩仅保留极小贴顶边界。
    pub auto_avoid: bool,
    /// 自动避让灵敏度（触发区外扩距离）。
    pub avoid_sensitivity: AvoidSensitivity,
}

impl Default for WinxSettings {
    fn default() -> Self {
        Self {
            lyrics_display: LyricsDisplayMode::default(),
            hide_on_fullscreen: true,
            monitor: MonitorChoice::default(),
            lyric_offset_ms: 0,
            quick_douyin: false,
            show_audio_spectrum: true,
            theme_mode: ThemeChoice::default(),
            auto_start: false,
            auto_avoid: true,
            avoid_sensitivity: AvoidSensitivity::default(),
        }
    }
}

#[allow(dead_code)]
fn parse_bool_value(key: &str, value: &Value) -> Result<bool, String> {
    value.as_bool().ok_or_else(|| format!("{key} 必须是布尔值"))
}

#[allow(dead_code)]
fn parse_offset_value(value: &Value) -> Result<i64, String> {
    let raw = value
        .as_i64()
        .or_else(|| {
            value
                .as_f64()
                .filter(|v| v.is_finite())
                .map(|v| v.round() as i64)
        })
        .ok_or_else(|| "lyricOffsetMs 必须是数字（毫秒）".to_string())?;
    Ok(raw.clamp(LYRIC_OFFSET_MIN_MS, LYRIC_OFFSET_MAX_MS))
}

impl WinxSettings {
    /// 扁平设置对象（写入 `settings.json`）。
    pub fn to_json(self) -> Value {
        json!({
            LYRICS_DISPLAY_KEY: self.lyrics_display.as_str(),
            HIDE_ON_FULLSCREEN_KEY: self.hide_on_fullscreen,
            MONITOR_KEY: self.monitor.as_str(),
            LYRIC_OFFSET_KEY: self.lyric_offset_ms,
            QUICK_DOUYIN_KEY: self.quick_douyin,
            AUDIO_SPECTRUM_KEY: self.show_audio_spectrum,
            THEME_MODE_KEY: self.theme_mode.as_str(),
            AUTO_START_KEY: self.auto_start,
            AUTO_AVOID_KEY: self.auto_avoid,
            AVOID_SENSITIVITY_KEY: self.avoid_sensitivity.as_str(),
        })
    }

    /// 从 JSON 对象读取设置；缺失或非法值回退默认值。
    pub fn from_json(value: &Value) -> Self {
        let mut settings = Self::default();
        if let Some(mode) = value
            .get(LYRICS_DISPLAY_KEY)
            .and_then(Value::as_str)
            .and_then(LyricsDisplayMode::parse)
        {
            settings.lyrics_display = mode;
        }
        if let Some(hide) = value.get(HIDE_ON_FULLSCREEN_KEY).and_then(Value::as_bool) {
            settings.hide_on_fullscreen = hide;
        }
        if let Some(monitor) = value
            .get(MONITOR_KEY)
            .and_then(Value::as_str)
            .and_then(MonitorChoice::parse)
        {
            settings.monitor = monitor;
        }
        if let Some(offset) = value.get(LYRIC_OFFSET_KEY).and_then(|raw| {
            raw.as_i64()
                .or_else(|| raw.as_f64().map(|v| v.round() as i64))
        }) {
            settings.lyric_offset_ms = offset.clamp(LYRIC_OFFSET_MIN_MS, LYRIC_OFFSET_MAX_MS);
        }
        if let Some(quick) = value.get(QUICK_DOUYIN_KEY).and_then(Value::as_bool) {
            settings.quick_douyin = quick;
        }
        if let Some(spectrum) = value.get(AUDIO_SPECTRUM_KEY).and_then(Value::as_bool) {
            settings.show_audio_spectrum = spectrum;
        }
        if let Some(mode) = value
            .get(THEME_MODE_KEY)
            .and_then(Value::as_str)
            .and_then(ThemeChoice::parse)
        {
            settings.theme_mode = mode;
        }
        if let Some(auto_start) = value.get(AUTO_START_KEY).and_then(Value::as_bool) {
            settings.auto_start = auto_start;
        }
        if let Some(auto_avoid) = value.get(AUTO_AVOID_KEY).and_then(Value::as_bool) {
            settings.auto_avoid = auto_avoid;
        }
        if let Some(sensitivity) = value
            .get(AVOID_SENSITIVITY_KEY)
            .and_then(Value::as_str)
            .and_then(AvoidSensitivity::parse)
        {
            settings.avoid_sensitivity = sensitivity;
        }
        settings
    }

    /// 应用扁平 JSON 补丁；非法值返回用户可读错误。
    #[allow(dead_code)]
    pub fn apply_patch(&mut self, patch: &Value) -> Result<(), String> {
        let Some(object) = patch.as_object() else {
            if patch.is_null() {
                return Ok(());
            }
            return Err("设置补丁必须是 JSON 对象".to_string());
        };
        if let Some(value) = object.get(LYRICS_DISPLAY_KEY) {
            let Some(text) = value.as_str() else {
                return Err("lyricsDisplay 必须是字符串（island / overlay）".to_string());
            };
            let Some(mode) = LyricsDisplayMode::parse(text) else {
                return Err(format!(
                    "未知的歌词显示位置：{text}（可用 island / overlay）"
                ));
            };
            self.lyrics_display = mode;
        }
        if let Some(value) = object.get(HIDE_ON_FULLSCREEN_KEY) {
            self.hide_on_fullscreen = parse_bool_value(HIDE_ON_FULLSCREEN_KEY, value)?;
        }
        if let Some(value) = object.get(MONITOR_KEY) {
            let Some(text) = value.as_str() else {
                return Err("monitor 必须是字符串（cursor / primary / display2..4）".to_string());
            };
            let Some(choice) = MonitorChoice::parse(text) else {
                return Err(format!(
                    "未知的显示器：{text}（可用 cursor / primary / display2 / display3 / display4）"
                ));
            };
            self.monitor = choice;
        }
        if let Some(value) = object.get(LYRIC_OFFSET_KEY) {
            self.lyric_offset_ms = parse_offset_value(value)?;
        }
        if let Some(value) = object.get(QUICK_DOUYIN_KEY) {
            self.quick_douyin = parse_bool_value(QUICK_DOUYIN_KEY, value)?;
        }
        if let Some(value) = object.get(AUDIO_SPECTRUM_KEY) {
            self.show_audio_spectrum = parse_bool_value(AUDIO_SPECTRUM_KEY, value)?;
        }
        if let Some(value) = object.get(THEME_MODE_KEY) {
            let Some(text) = value.as_str() else {
                return Err("themeMode 必须是字符串（system / light / dark）".to_string());
            };
            let Some(mode) = ThemeChoice::parse(text) else {
                return Err(format!(
                    "未知的主题模式：{text}（可用 system / light / dark）"
                ));
            };
            self.theme_mode = mode;
        }
        if let Some(value) = object.get(AUTO_START_KEY) {
            self.auto_start = parse_bool_value(AUTO_START_KEY, value)?;
        }
        if let Some(value) = object.get(AUTO_AVOID_KEY) {
            self.auto_avoid = parse_bool_value(AUTO_AVOID_KEY, value)?;
        }
        if let Some(value) = object.get(AVOID_SENSITIVITY_KEY) {
            let Some(text) = value.as_str() else {
                return Err("avoidSensitivity 必须是字符串（near / standard / far）".to_string());
            };
            let Some(sensitivity) = AvoidSensitivity::parse(text) else {
                return Err(format!(
                    "未知的避让灵敏度：{text}（可用 near / standard / far）"
                ));
            };
            self.avoid_sensitivity = sensitivity;
        }
        Ok(())
    }
}

/// 从设置目录读取设置；文件不存在或损坏时回退默认值。
pub fn load(data_dir: &Path) -> WinxSettings {
    let Ok(text) = fs::read_to_string(data_dir.join(SETTINGS_FILE)) else {
        return WinxSettings::default();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return WinxSettings::default();
    };
    WinxSettings::from_json(&value)
}

/// 保存设置到设置目录（自动创建目录），采用临时文件 + rename 避免半截写入。
pub fn save(data_dir: &Path, settings: &WinxSettings) -> Result<(), String> {
    fs::create_dir_all(data_dir).map_err(|error| format!("创建设置目录失败：{error}"))?;
    let text = serde_json::to_string_pretty(&settings.to_json())
        .map_err(|error| format!("序列化设置失败：{error}"))?;
    let target = data_dir.join(SETTINGS_FILE);
    let temporary = data_dir.join(format!("{SETTINGS_FILE}.tmp"));
    fs::write(&temporary, text).map_err(|error| format!("写入设置失败：{error}"))?;
    fs::rename(&temporary, &target).map_err(|error| format!("保存设置失败：{error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_lyrics_display_modes_and_patches() {
        assert_eq!(
            LyricsDisplayMode::parse(" island "),
            Some(LyricsDisplayMode::Island)
        );
        assert_eq!(
            LyricsDisplayMode::parse("OVERLAY"),
            Some(LyricsDisplayMode::Overlay)
        );
        assert_eq!(LyricsDisplayMode::parse("unknown"), None);
        assert_eq!(LyricsDisplayMode::default(), LyricsDisplayMode::Island);

        let mut settings = WinxSettings::default();
        settings
            .apply_patch(&json!({ "lyricsDisplay": "overlay" }))
            .unwrap();
        assert_eq!(settings.lyrics_display, LyricsDisplayMode::Overlay);
        assert_eq!(
            WinxSettings::from_json(&settings.to_json()).lyrics_display,
            LyricsDisplayMode::Overlay
        );
        assert!(settings
            .apply_patch(&json!({ "lyricsDisplay": "nope" }))
            .is_err());
        assert!(settings
            .apply_patch(&json!({ "lyricsDisplay": 1 }))
            .is_err());
        assert!(settings.apply_patch(&json!([1, 2])).is_err());
    }

    #[test]
    fn parses_display_and_lyric_offset_settings() {
        assert_eq!(
            MonitorChoice::parse("primary"),
            Some(MonitorChoice::Primary)
        );
        assert_eq!(
            MonitorChoice::parse("DISPLAY3"),
            Some(MonitorChoice::Display3)
        );
        assert_eq!(MonitorChoice::parse("nope"), None);
        let mut settings = WinxSettings::default();
        settings
            .apply_patch(&json!({
                "hideOnFullscreen": false,
                "monitor": "display2",
                "lyricOffsetMs": 1250,
            }))
            .unwrap();
        assert!(!settings.hide_on_fullscreen);
        assert_eq!(settings.monitor, MonitorChoice::Display2);
        assert_eq!(settings.lyric_offset_ms, 1250);
        // 越界偏移夹到合法范围。
        settings
            .apply_patch(&json!({ "lyricOffsetMs": 99_999 }))
            .unwrap();
        assert_eq!(settings.lyric_offset_ms, LYRIC_OFFSET_MAX_MS);
        assert!(settings
            .apply_patch(&json!({ "hideOnFullscreen": "yes" }))
            .is_err());
        assert!(settings.apply_patch(&json!({ "monitor": 2 })).is_err());
        assert!(settings
            .apply_patch(&json!({ "lyricOffsetMs": "100" }))
            .is_err());
        assert!(!settings.quick_douyin);
        assert!(settings.show_audio_spectrum);
        settings
            .apply_patch(&json!({ "quickDouyin": true }))
            .unwrap();
        assert!(settings.quick_douyin);
        assert!(settings
            .apply_patch(&json!({ "quickDouyin": "yes" }))
            .is_err());
        settings
            .apply_patch(&json!({ "audioSpectrum": false }))
            .unwrap();
        assert!(!settings.show_audio_spectrum);
        assert!(settings
            .apply_patch(&json!({ "audioSpectrum": "no" }))
            .is_err());
        assert!(settings.theme_mode == ThemeChoice::System);
        settings
            .apply_patch(&json!({ "themeMode": "dark", "autoStart": true }))
            .unwrap();
        assert_eq!(settings.theme_mode, ThemeChoice::Dark);
        assert!(settings.auto_start);
        assert!(settings
            .apply_patch(&json!({ "themeMode": "neon" }))
            .is_err());
        assert!(settings
            .apply_patch(&json!({ "autoStart": "yes" }))
            .is_err());
        assert!(settings.auto_avoid);
        assert_eq!(settings.avoid_sensitivity, AvoidSensitivity::Standard);
        settings
            .apply_patch(&json!({ "autoAvoid": false, "avoidSensitivity": "far" }))
            .unwrap();
        assert!(!settings.auto_avoid);
        assert_eq!(settings.avoid_sensitivity, AvoidSensitivity::Far);
        assert_eq!(
            AvoidSensitivity::parse("NEAR"),
            Some(AvoidSensitivity::Near)
        );
        assert!(settings
            .apply_patch(&json!({ "avoidSensitivity": "nope" }))
            .is_err());
        assert!(settings
            .apply_patch(&json!({ "autoAvoid": "off" }))
            .is_err());
        let json = settings.to_json();
        assert_eq!(json["hideOnFullscreen"], json!(false));
        assert_eq!(json["monitor"], json!("display2"));
        assert_eq!(json["lyricOffsetMs"], json!(LYRIC_OFFSET_MAX_MS));
        assert_eq!(json["quickDouyin"], json!(true));
        assert_eq!(json["audioSpectrum"], json!(false));
        assert_eq!(json["themeMode"], json!("dark"));
        assert_eq!(json["autoStart"], json!(true));
        assert_eq!(json["autoAvoid"], json!(false));
        assert_eq!(json["avoidSensitivity"], json!("far"));
    }

    #[test]
    fn round_trips_settings_file_and_falls_back_on_garbage() {
        let dir = std::env::temp_dir().join(format!(
            "winx-settings-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let settings = WinxSettings {
            lyrics_display: LyricsDisplayMode::Overlay,
            hide_on_fullscreen: false,
            monitor: MonitorChoice::Display3,
            lyric_offset_ms: -350,
            quick_douyin: true,
            show_audio_spectrum: false,
            theme_mode: ThemeChoice::Dark,
            auto_start: true,
            auto_avoid: false,
            avoid_sensitivity: AvoidSensitivity::Near,
        };
        save(&dir, &settings).unwrap();
        assert_eq!(load(&dir), settings);
        fs::write(dir.join(SETTINGS_FILE), "not json").unwrap();
        assert_eq!(load(&dir), WinxSettings::default());
        let _ = fs::remove_dir_all(&dir);
    }
}
