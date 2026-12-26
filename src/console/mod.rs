//! WinX 独立调试控制台。
//!
//! 供 debug 构建的 `winx.exe` 使用：在终端里交互式控制灵动岛形态、
//! 明暗主题、SMTC/模拟媒体源与原生 Toast 演示数据。
//! 控制台只响应用户输入的命令，不会自动操纵鼠标/键盘。

use std::collections::HashSet;
use std::io::{BufRead, IsTerminal, Write};
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

mod commands;

use crate::native::{MediaCommand, NativeWindow, WinxToastController};
use crate::settings::{AvoidSensitivity, LyricsDisplayMode, MonitorChoice, ThemeChoice};
use crate::toast_api::{
    WinxToastAction, WinxToastAnchor, WinxToastEvent, WinxToastItem, WinxToastKind,
};
use commands::{parse_command, print_cli_usage, print_help, Command, MediaAction, ToastCommand};

/// 独立调试控制台入口。
pub fn run_console() -> Result<(), String> {
    let mut no_open = false;
    let mut open_settings = false;
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--no-open" => no_open = true,
            "--settings" | "--settings-panel" | "-s" | "settings" => open_settings = true,
            "-h" | "--help" => {
                print_cli_usage();
                return Ok(());
            }
            other => {
                return Err(format!(
                    "未知参数：{other}（可用参数：--no-open / --settings / --help）"
                ));
            }
        }
    }

    crate::theme::refresh_system_theme();
    let mut state = ConsoleState::new();
    if !no_open {
        state.window.open()?;
    }
    if open_settings {
        state.window.open_settings_panel()?;
    }

    println!("WinX 独立调试控制台（Windows 原生 Direct2D 灵动岛 / Toast）");
    println!("右键点击灵动岛打开独立设置面板；输入 help 查看命令，quit 退出。");
    state.print_status();

    let interactive = std::io::stdin().is_terminal();
    let (line_tx, line_rx) = mpsc::channel::<String>();
    thread::Builder::new()
        .name("winx-console-input".to_string())
        .spawn(move || {
            let stdin = std::io::stdin();
            let mut input = stdin.lock();
            let mut line = String::new();
            loop {
                line.clear();
                match input.read_line(&mut line) {
                    Ok(0) => break,
                    Ok(_) => {
                        let cleaned = line.trim_end_matches(['\r', '\n']).to_string();
                        if line_tx.send(cleaned).is_err() {
                            break;
                        }
                    }
                    Err(error) => {
                        eprintln!("读取控制台输入失败：{error}");
                        break;
                    }
                }
            }
        })
        .map_err(|error| format!("启动控制台输入线程失败：{error}"))?;

    print_prompt(interactive);
    loop {
        let logs = state.toast.drain_events();
        if !logs.is_empty() {
            for log in logs {
                println!("{log}");
            }
            print_prompt(interactive);
        }
        match line_rx.recv_timeout(Duration::from_millis(60)) {
            Ok(line) => {
                match parse_command(&line) {
                    Ok(Some(command)) => {
                        if !state.execute(command) {
                            break;
                        }
                    }
                    Ok(None) => {}
                    Err(error) => println!("{error}"),
                }
                print_prompt(interactive);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if state.poll_system_theme() {
                    print_prompt(interactive);
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    state.shutdown();
    Ok(())
}

fn print_prompt(interactive: bool) {
    if interactive {
        print!("winx> ");
        let _ = std::io::stdout().flush();
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

fn lyrics_mode_label(mode: LyricsDisplayMode) -> &'static str {
    match mode {
        LyricsDisplayMode::Island => "灵动岛内",
        LyricsDisplayMode::Overlay => "独立歌词胶囊",
    }
}

fn monitor_label(choice: MonitorChoice) -> &'static str {
    match choice {
        MonitorChoice::Cursor => "跟随鼠标所在显示器",
        MonitorChoice::Primary => "主显示器",
        MonitorChoice::Display2 => "显示器 2",
        MonitorChoice::Display3 => "显示器 3",
        MonitorChoice::Display4 => "显示器 4",
    }
}

fn theme_label() -> &'static str {
    if crate::theme::is_light() {
        "亮色"
    } else {
        "暗色"
    }
}

const fn anchor_name(anchor: WinxToastAnchor) -> &'static str {
    match anchor {
        WinxToastAnchor::TopLeft => "top-left",
        WinxToastAnchor::TopRight => "top-right",
        WinxToastAnchor::BottomLeft => "bottom-left",
        WinxToastAnchor::BottomRight => "bottom-right",
    }
}

const fn kind_name(kind: WinxToastKind) -> &'static str {
    match kind {
        WinxToastKind::Info => "info",
        WinxToastKind::Success => "success",
        WinxToastKind::Warning => "warning",
        WinxToastKind::Error => "error",
        WinxToastKind::Loading => "loading",
    }
}

struct ToastDemo {
    controller: Option<Arc<WinxToastController>>,
    items: Vec<WinxToastItem>,
    anchor: WinxToastAnchor,
    next_id: u64,
    event_tx: mpsc::Sender<WinxToastEvent>,
    event_rx: mpsc::Receiver<WinxToastEvent>,
}

impl ToastDemo {
    fn new() -> Self {
        let (event_tx, event_rx) = mpsc::channel();
        Self {
            controller: None,
            items: Vec::new(),
            anchor: WinxToastAnchor::BottomRight,
            next_id: 0,
            event_tx,
            event_rx,
        }
    }

    fn ensure_controller(&mut self) -> Result<Arc<WinxToastController>, String> {
        if let Some(controller) = &self.controller {
            return Ok(Arc::clone(controller));
        }
        let event_tx = self.event_tx.clone();
        let controller = WinxToastController::start(move |event| {
            let _ = event_tx.send(event);
        })?;
        let controller = Arc::new(controller);
        self.controller = Some(Arc::clone(&controller));
        Ok(controller)
    }

    fn sync(&self) {
        if let Some(controller) = &self.controller {
            controller.set_items(self.items.clone(), self.anchor);
        }
    }

    fn next_item_id(&mut self) -> String {
        self.next_id = self.next_id.wrapping_add(1);
        format!("console-{}", self.next_id)
    }

    fn make_item(
        &mut self,
        kind: WinxToastKind,
        title: String,
        description: Option<String>,
        duration_ms: Option<u64>,
        dismissible: bool,
    ) -> WinxToastItem {
        let id = self.next_item_id();
        WinxToastItem {
            id,
            kind,
            title,
            description,
            icon: None,
            duration_ms,
            dismissible,
            progress: None,
            action: None,
            click_action_id: None,
            key: None,
            version: 1,
            updated_at_ms: now_ms(),
        }
    }

    fn add(&mut self, item: WinxToastItem) -> Result<(), String> {
        self.ensure_controller()?;
        self.items.push(item);
        self.sync();
        Ok(())
    }

    fn replace_all(&mut self, items: Vec<WinxToastItem>) -> Result<(), String> {
        self.ensure_controller()?;
        self.items = items;
        self.sync();
        Ok(())
    }

    fn set_anchor(&mut self, anchor: WinxToastAnchor) -> Result<(), String> {
        self.anchor = anchor;
        if !self.items.is_empty() {
            self.ensure_controller()?;
        }
        self.sync();
        Ok(())
    }

    fn clear(&mut self) {
        self.items.clear();
        self.sync();
    }

    fn hide(&mut self) {
        self.items.clear();
        if let Some(controller) = &self.controller {
            controller.set_items(Vec::new(), self.anchor);
            controller.hide_immediately();
        }
    }

    fn dismiss(&mut self, id: &str) -> bool {
        let before = self.items.len();
        self.items.retain(|item| item.id != id);
        let removed = self.items.len() != before;
        if removed {
            self.sync();
        }
        removed
    }

    fn drain_events(&mut self) -> Vec<String> {
        let mut logs = Vec::new();
        while let Ok(event) = self.event_rx.try_recv() {
            logs.push(self.apply_event(event));
        }
        logs
    }

    fn apply_event(&mut self, event: WinxToastEvent) -> String {
        let log = match &event {
            WinxToastEvent::Dismiss { id } => {
                self.items.retain(|item| &item.id != id);
                format!("[toast] 已关闭 / 超时：{id}")
            }
            WinxToastEvent::Action { id, action_id, key } => {
                self.items.retain(|item| &item.id != id);
                format!(
                    "[toast] 动作：id={id} action={action_id} key={}",
                    key.as_deref().unwrap_or("-")
                )
            }
            WinxToastEvent::ClearQueue { ids } => {
                let removed: HashSet<&str> = ids.iter().map(String::as_str).collect();
                self.items
                    .retain(|item| !removed.contains(item.id.as_str()));
                format!("[toast] 清空排队：{} 条", ids.len())
            }
        };
        self.sync();
        log
    }

    fn shutdown(&mut self) {
        if let Some(controller) = self.controller.take() {
            controller.shutdown();
        }
    }
}

impl Drop for ToastDemo {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct ConsoleState {
    window: NativeWindow,
    toast: ToastDemo,
    data_dir: PathBuf,
    last_theme_version: u64,
    last_system_poll: Instant,
}

impl ConsoleState {
    fn new() -> Self {
        let data_dir = crate::settings::standalone_data_dir();
        let window = NativeWindow::new();
        window.set_settings_dir(data_dir.clone());
        let settings = crate::settings::load(&data_dir);
        crate::apply_settings_to_window(&window, settings);
        Self {
            window,
            toast: ToastDemo::new(),
            data_dir,
            last_theme_version: crate::theme::theme_version(),
            last_system_poll: Instant::now(),
        }
    }

    fn persist_settings(&self) {
        let settings = crate::settings::WinxSettings {
            lyrics_display: self.window.lyrics_display_mode(),
            hide_on_fullscreen: self.window.hide_on_fullscreen(),
            monitor: self.window.monitor_choice(),
            lyric_offset_ms: self.window.lyric_offset_ms(),
            quick_douyin: self.window.quick_douyin_enabled(),
            show_audio_spectrum: self.window.show_audio_spectrum_enabled(),
            theme_mode: self.window.theme_mode(),
            auto_start: self.window.auto_start_enabled(),
            auto_avoid: self.window.auto_avoid_enabled(),
            avoid_sensitivity: self.window.avoid_sensitivity(),
        };
        if let Err(error) = crate::settings::save(&self.data_dir, &settings) {
            println!("保存设置失败：{error}");
        }
    }

    fn print_status(&self) {
        let island = if !self.window.is_open() {
            "未打开"
        } else if self.window.is_expanded() {
            "打开（已展开）"
        } else {
            "打开（收起）"
        };
        let media_source = if self.window.is_mock_media() {
            "内置模拟媒体源 (mock)"
        } else {
            "系统媒体会话 (SMTC)"
        };
        println!("灵动岛：{island}");
        println!(
            "主题：{}（resolved={}，mode={}，设置={}）",
            theme_label(),
            if crate::theme::is_light() {
                "light"
            } else {
                "dark"
            },
            crate::theme::theme_mode(),
            self.window.theme_mode().as_str()
        );
        println!(
            "开机自启动：{}（autoStart）",
            if self.window.auto_start_enabled() {
                "开启"
            } else {
                "关闭"
            }
        );
        println!(
            "鼠标自动避让：{}（autoAvoid，灵敏度={}）",
            if self.window.auto_avoid_enabled() {
                "开启"
            } else {
                "关闭"
            },
            self.window.avoid_sensitivity().as_str()
        );
        println!("媒体源：{media_source}");
        println!(
            "音乐应用音量：{}",
            volume_description(self.window.volume_state())
        );
        println!(
            "歌词显示：{}（{}）",
            lyrics_mode_label(self.window.lyrics_display_mode()),
            self.window.lyrics_display_mode().as_str()
        );
        println!("歌词偏移：{:+} ms", self.window.lyric_offset_ms());
        println!(
            "音频频谱：{}（audioSpectrum）",
            if self.window.show_audio_spectrum_enabled() {
                "开启"
            } else {
                "关闭"
            }
        );
        println!(
            "快捷刷抖音：{}（quickDouyin）",
            if self.window.quick_douyin_enabled() {
                "开启"
            } else {
                "关闭"
            }
        );
        println!(
            "全屏避让：{}（hideOnFullscreen）",
            if self.window.hide_on_fullscreen() {
                "开启"
            } else {
                "关闭"
            }
        );
        println!(
            "停靠显示器：{}（{}）",
            monitor_label(self.window.monitor_choice()),
            self.window.monitor_choice().as_str()
        );
        println!(
            "Toast：{} 条，锚点 {}",
            self.toast.items.len(),
            anchor_name(self.toast.anchor)
        );
    }

    fn poll_system_theme(&mut self) -> bool {
        if self.last_system_poll.elapsed() < Duration::from_secs(2) {
            return false;
        }
        self.last_system_poll = Instant::now();
        crate::theme::refresh_system_theme();
        let version = crate::theme::theme_version();
        if version == self.last_theme_version {
            return false;
        }
        self.last_theme_version = version;
        self.window.refresh_theme();
        println!(
            "[系统] 主题已切换：{}（mode={}）",
            theme_label(),
            crate::theme::theme_mode()
        );
        true
    }

    fn execute(&mut self, command: Command) -> bool {
        match command {
            Command::Help => print_help(),
            Command::Status => self.print_status(),
            Command::Open { expanded } => {
                if expanded {
                    match self.window.expand() {
                        Ok(()) => println!("灵动岛已打开并展开"),
                        Err(error) => println!("打开失败：{error}"),
                    }
                } else if self.window.is_open() {
                    println!("灵动岛已经打开（输入 expand 展开）");
                } else {
                    match self.window.open() {
                        Ok(()) => println!("灵动岛已打开"),
                        Err(error) => println!("打开失败：{error}"),
                    }
                }
            }
            Command::Close => {
                let _ = self.window.close();
                println!("灵动岛已隐藏（控制台继续运行，输入 open 重新显示）");
            }
            Command::Expand => match self.window.expand() {
                Ok(()) => println!("灵动岛已展开"),
                Err(error) => println!("展开失败：{error}"),
            },
            Command::Collapse => {
                if self.window.collapse() {
                    println!("灵动岛已收起");
                } else {
                    println!("灵动岛当前未打开");
                }
            }
            Command::ToggleExpanded => match self.window.toggle_expanded() {
                Ok(()) => println!(
                    "灵动岛：{}",
                    if self.window.is_expanded() {
                        "已打开并展开"
                    } else {
                        "已打开并收起"
                    }
                ),
                Err(error) => println!("切换失败：{error}"),
            },
            Command::Theme(arg) => self.apply_theme(arg),
            Command::Lyrics(arg) => self.apply_lyrics(arg),
            Command::Fullscreen(arg) => self.apply_fullscreen(arg),
            Command::Monitor(arg) => self.apply_monitor(arg),
            Command::LyricOffset(arg) => self.apply_lyric_offset(arg),
            Command::QuickDouyin(arg) => self.apply_quick_douyin(arg),
            Command::Volume(arg) => self.apply_volume(arg),
            Command::AudioSpectrum(arg) => self.apply_audio_spectrum(arg),
            Command::AutoStart(arg) => self.apply_auto_start(arg),
            Command::AutoAvoid(arg) => self.apply_auto_avoid(arg),
            Command::Settings => match self.window.open_settings_panel() {
                Ok(()) => println!("已打开 WinX 独立设置面板"),
                Err(error) => println!("打开设置面板失败：{error}"),
            },
            Command::Media(action) => match action {
                MediaAction::Show => {
                    println!(
                        "当前媒体源：{}",
                        if self.window.is_mock_media() {
                            "内置模拟媒体源 (mock)"
                        } else {
                            "系统媒体会话 (SMTC)"
                        }
                    );
                }
                MediaAction::Mock => {
                    self.window.set_mock_media(true);
                    println!("已切换到内置模拟媒体源（play/pause/next/prev/seek 控制曲目）");
                }
                MediaAction::Real => {
                    self.window.set_mock_media(false);
                    println!("已切换到系统媒体会话 (SMTC)");
                }
                MediaAction::Toggle => {
                    let next = !self.window.is_mock_media();
                    self.window.set_mock_media(next);
                    println!(
                        "当前媒体源：{}",
                        if next {
                            "内置模拟媒体源 (mock)"
                        } else {
                            "系统媒体会话 (SMTC)"
                        }
                    );
                }
            },
            Command::Play => self.send_media(MediaCommand::Play, "播放"),
            Command::Pause => self.send_media(MediaCommand::Pause, "暂停"),
            Command::PlayPause => self.send_media(MediaCommand::Toggle, "播放/暂停切换"),
            Command::Next => self.send_media(MediaCommand::Next, "下一首"),
            Command::Previous => self.send_media(MediaCommand::Previous, "上一首"),
            Command::Seek(position_ms) => self.send_media(
                MediaCommand::Seek(position_ms),
                &format!("seek {position_ms}ms"),
            ),
            Command::Toast(command) => self.execute_toast(command),
            Command::Preview(dir) => {
                let dir = dir
                    .filter(|value| !value.trim().is_empty())
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("target/winx-previews"));
                match crate::render_all_previews(&dir) {
                    Ok(paths) => {
                        for path in paths {
                            println!("已输出 {}", path.display());
                        }
                        println!("全部预览已输出到 {}", dir.display());
                    }
                    Err(error) => println!("渲染预览失败：{error}"),
                }
            }
            Command::Quit => {
                println!("正在退出 WinX ...");
                return false;
            }
        }
        true
    }

    fn apply_theme(&mut self, arg: Option<String>) {
        let Some(arg) = arg else {
            println!(
                "当前主题：{}（resolved={}，mode={}）",
                theme_label(),
                if crate::theme::is_light() {
                    "light"
                } else {
                    "dark"
                },
                crate::theme::theme_mode()
            );
            return;
        };
        let normalized = arg.trim().to_ascii_lowercase();
        let mode = if normalized == "toggle" {
            if crate::theme::is_light() {
                ThemeChoice::Dark
            } else {
                ThemeChoice::Light
            }
        } else if let Some(mode) = ThemeChoice::parse(&normalized) {
            mode
        } else {
            println!("未知主题：{arg}（可用 light / dark / system / toggle）");
            return;
        };
        self.window.set_theme_mode(mode);
        self.last_theme_version = crate::theme::theme_version();
        self.window.refresh_theme();
        self.persist_settings();
        println!(
            "主题已切换为{}（resolved={}，mode={}）",
            theme_label(),
            if crate::theme::is_light() {
                "light"
            } else {
                "dark"
            },
            crate::theme::theme_mode()
        );
    }

    fn apply_lyrics(&mut self, arg: Option<String>) {
        let Some(arg) = arg else {
            println!(
                "当前歌词显示：{}（{}）",
                lyrics_mode_label(self.window.lyrics_display_mode()),
                self.window.lyrics_display_mode().as_str()
            );
            return;
        };
        let normalized = arg.trim().to_ascii_lowercase();
        let mode = if normalized == "toggle" {
            Some(self.window.toggle_lyrics_display_mode())
        } else if let Some(mode) = LyricsDisplayMode::parse(&normalized) {
            self.window.set_lyrics_display_mode(mode);
            Some(mode)
        } else {
            None
        };
        match mode {
            Some(mode) => {
                println!(
                    "歌词显示已切换为：{}（{}）",
                    lyrics_mode_label(mode),
                    mode.as_str()
                );
                self.persist_settings();
            }
            None => println!("未知歌词显示位置：{arg}（可用 island / overlay / toggle）"),
        }
    }

    fn apply_quick_douyin(&mut self, arg: Option<String>) {
        let Some(arg) = arg else {
            println!(
                "当前快捷刷抖音：{}（输入 douyin on|off|toggle|open 操作）",
                if self.window.quick_douyin_enabled() {
                    "开启"
                } else {
                    "关闭"
                }
            );
            return;
        };
        match arg.trim().to_ascii_lowercase().as_str() {
            "open" | "launch" => {
                if !self.window.quick_douyin_enabled() {
                    println!("快捷刷抖音未开启，请先输入 douyin on");
                    return;
                }
                match crate::native::open_quick_douyin_window() {
                    Ok(()) => println!("已打开应用内抖音窗口"),
                    Err(error) => println!("打开抖音窗口失败：{error}"),
                }
            }
            "toggle" => {
                let next = !self.window.quick_douyin_enabled();
                self.window.set_quick_douyin(next);
                self.persist_settings();
                println!("快捷刷抖音已{}", if next { "开启" } else { "关闭" });
            }
            "on" | "true" | "1" => {
                self.window.set_quick_douyin(true);
                self.persist_settings();
                println!("快捷刷抖音已开启");
            }
            "off" | "false" | "0" => {
                self.window.set_quick_douyin(false);
                self.persist_settings();
                println!("快捷刷抖音已关闭");
            }
            _ => println!("用法：douyin [on|off|toggle|open]"),
        }
    }

    fn apply_auto_start(&mut self, arg: Option<String>) {
        let Some(arg) = arg else {
            println!(
                "当前开机自启动：{}（输入 startup on|off|toggle 操作）",
                if self.window.auto_start_enabled() {
                    "开启"
                } else {
                    "关闭"
                }
            );
            return;
        };
        let current = self.window.auto_start_enabled();
        let next = match arg.trim().to_ascii_lowercase().as_str() {
            "toggle" => !current,
            "on" | "true" | "1" | "enable" | "yes" => true,
            "off" | "false" | "0" | "disable" | "no" => false,
            other => {
                println!("未知参数：{other}（可用 on / off / toggle）");
                return;
            }
        };
        match self.window.set_auto_start(next) {
            Ok(_) => {
                self.persist_settings();
                println!("开机自启动已{}", if next { "开启" } else { "关闭" });
            }
            Err(error) => println!("设置开机自启动失败：{error}"),
        }
    }

    fn apply_auto_avoid(&mut self, arg: Option<String>) {
        let Some(arg) = arg else {
            println!(
                "当前鼠标自动避让：{}（autoAvoid，灵敏度={}；输入 avoid on|off|toggle 或 avoid near|standard|far）",
                if self.window.auto_avoid_enabled() {
                    "开启"
                } else {
                    "关闭"
                },
                self.window.avoid_sensitivity().as_str()
            );
            return;
        };
        let normalized = arg.trim().to_ascii_lowercase();
        if let Some(sensitivity) = AvoidSensitivity::parse(&normalized) {
            self.window.set_avoid_sensitivity(sensitivity);
            self.persist_settings();
            println!("鼠标自动避让灵敏度已设置为：{}", sensitivity.as_str());
            return;
        }
        let next = match normalized.as_str() {
            "toggle" => !self.window.auto_avoid_enabled(),
            "on" | "true" | "1" | "enable" | "yes" => true,
            "off" | "false" | "0" | "disable" | "no" => false,
            other => {
                println!("未知参数：{other}（可用 on / off / toggle / near / standard / far）");
                return;
            }
        };
        self.window.set_auto_avoid(next);
        self.persist_settings();
        println!("鼠标自动避让已{}", if next { "开启" } else { "关闭" });
    }

    fn apply_audio_spectrum(&mut self, arg: Option<String>) {
        let Some(arg) = arg else {
            println!(
                "当前音频频谱：{}（输入 spectrum on|off|toggle 操作）",
                if self.window.show_audio_spectrum_enabled() {
                    "开启"
                } else {
                    "关闭"
                }
            );
            return;
        };
        let current = self.window.show_audio_spectrum_enabled();
        let next = match arg.trim().to_ascii_lowercase().as_str() {
            "toggle" => !current,
            "on" | "true" | "1" | "enable" | "yes" => true,
            "off" | "false" | "0" | "disable" | "no" => false,
            other => {
                println!("未知参数：{other}（可用 on / off / toggle）");
                return;
            }
        };
        self.window.set_show_audio_spectrum(next);
        self.persist_settings();
        println!("音频频谱已{}", if next { "开启" } else { "关闭" });
    }

    fn apply_fullscreen(&mut self, arg: Option<String>) {
        let Some(arg) = arg else {
            println!(
                "当前全屏避让：{}（输入 fullscreen on|off|toggle 切换）",
                if self.window.hide_on_fullscreen() {
                    "开启"
                } else {
                    "关闭"
                }
            );
            return;
        };
        let current = self.window.hide_on_fullscreen();
        let next = match arg.trim().to_ascii_lowercase().as_str() {
            "toggle" => !current,
            "on" | "true" | "1" | "enable" | "yes" => true,
            "off" | "false" | "0" | "disable" | "no" => false,
            other => {
                println!("未知参数：{other}（可用 on / off / toggle）");
                return;
            }
        };
        self.window
            .set_display_settings(next, self.window.monitor_choice());
        self.persist_settings();
        println!("全屏避让已{}", if next { "开启" } else { "关闭" });
    }

    fn apply_monitor(&mut self, arg: Option<String>) {
        let Some(arg) = arg else {
            println!(
                "当前停靠显示器：{}（{}）",
                monitor_label(self.window.monitor_choice()),
                self.window.monitor_choice().as_str()
            );
            return;
        };
        match MonitorChoice::parse(&arg) {
            Some(choice) => {
                self.window
                    .set_display_settings(self.window.hide_on_fullscreen(), choice);
                self.persist_settings();
                println!(
                    "停靠显示器已切换为：{}（{}）",
                    monitor_label(choice),
                    choice.as_str()
                );
            }
            None => println!(
                "未知显示器：{arg}（可用 cursor / primary / display2 / display3 / display4）"
            ),
        }
    }

    fn apply_lyric_offset(&mut self, arg: Option<String>) {
        let Some(arg) = arg else {
            println!(
                "当前歌词偏移：{:+} ms（正值提前，输入 offset <毫秒> 调整）",
                self.window.lyric_offset_ms()
            );
            return;
        };
        let normalized = arg.trim().trim_end_matches("ms").trim();
        let parsed = if normalized.eq_ignore_ascii_case("reset") {
            Ok(0)
        } else if normalized.is_empty() {
            Err(())
        } else {
            normalized.parse::<i64>().map_err(|_| ())
        };
        match parsed {
            Ok(value) => {
                self.window.set_lyric_offset_ms(value);
                self.persist_settings();
                println!(
                    "歌词偏移已设为：{:+} ms（正值歌词提前）",
                    self.window.lyric_offset_ms()
                );
            }
            Err(()) => println!("用法：offset <毫秒>（如 200 / -150 / reset）"),
        }
    }

    fn apply_volume(&mut self, arg: Option<String>) {
        let Some(arg) = arg else {
            println!(
                "当前音乐应用音量：{}",
                volume_description(self.window.volume_state())
            );
            return;
        };
        let usage = "用法：volume [0-100|+N|-N|up|down|mute]";
        let trimmed = arg.trim();
        let sent = match trimmed.to_ascii_lowercase().as_str() {
            "mute" | "toggle-mute" | "静音" => self.window.toggle_mute(),
            "up" | "raise" => self.window.adjust_volume(5),
            "down" | "lower" => self.window.adjust_volume(-5),
            _ => {
                if let Ok(delta) = trimmed.parse::<i16>() {
                    if trimmed.starts_with('+') || trimmed.starts_with('-') {
                        self.window.adjust_volume(delta)
                    } else if (0..=100).contains(&delta) {
                        self.window.set_volume_percent(delta as u8)
                    } else {
                        println!("{usage}");
                        return;
                    }
                } else {
                    println!("{usage}");
                    return;
                }
            }
        };
        if !sent {
            println!("音量命令未发送：请先 open 打开灵动岛");
            return;
        }
        // 音量命令由媒体工作线程异步执行；短暂等待新快照后再打印最新状态。
        std::thread::sleep(Duration::from_millis(40));
        println!(
            "音乐应用音量：{}",
            volume_description(self.window.volume_state())
        );
    }

    fn send_media(&self, command: MediaCommand, label: &str) {
        let mock = self.window.is_mock_media();
        if self.window.media_command(command) {
            println!(
                "已发送媒体命令：{label}（{}）",
                if mock { "mock" } else { "SMTC" }
            );
        } else {
            println!("媒体命令未发送：请先 open 打开灵动岛（模拟源可先 media mock）");
        }
    }

    fn execute_toast(&mut self, command: ToastCommand) {
        match command {
            ToastCommand::Help => print_toast_help(),
            ToastCommand::Demo => {
                let items = demo_toast_items();
                match self.toast.replace_all(items) {
                    Ok(()) => println!("已填充 5 条演示通知（前 3 张可见，2 条进入排队胶囊）"),
                    Err(error) => println!("启动 Toast 失败：{error}"),
                }
            }
            ToastCommand::Add {
                kind,
                title,
                description,
            } => {
                let (default_title, default_description, duration_ms) = toast_defaults(kind);
                let item = self.toast.make_item(
                    kind,
                    title.unwrap_or_else(|| default_title.to_string()),
                    description.or_else(|| Some(default_description.to_string())),
                    duration_ms,
                    true,
                );
                let summary = format!("{} {}", item.id, kind_name(item.kind));
                match self.toast.add(item) {
                    Ok(()) => println!("已添加通知：{summary}"),
                    Err(error) => println!("启动 Toast 失败：{error}"),
                }
            }
            ToastCommand::Action { title, description } => {
                let mut item = self.toast.make_item(
                    WinxToastKind::Success,
                    title.unwrap_or_else(|| "WinX 通知演示".to_string()),
                    description
                        .or_else(|| Some("点击「查看详情」可回传通知动作事件。".to_string())),
                    Some(9000),
                    true,
                );
                item.action = Some(WinxToastAction {
                    label: "查看详情".to_string(),
                    action_id: "detail".to_string(),
                });
                let id = item.id.clone();
                match self.toast.add(item) {
                    Ok(()) => println!("已添加带动作通知：{id}（点击按钮回传 Action 事件）"),
                    Err(error) => println!("启动 Toast 失败：{error}"),
                }
            }
            ToastCommand::Progress(progress) => {
                let mut item = self.toast.make_item(
                    WinxToastKind::Loading,
                    "正在刷新媒体信息".to_string(),
                    Some("正在更新当前曲目与歌词…".to_string()),
                    None,
                    false,
                );
                item.progress = Some(progress);
                let id = item.id.clone();
                match self.toast.add(item) {
                    Ok(()) => println!("已添加确定进度通知：{id}（progress={progress:.2}）"),
                    Err(error) => println!("启动 Toast 失败：{error}"),
                }
            }
            ToastCommand::Burst(count) => {
                if let Err(error) = self.toast.ensure_controller() {
                    println!("启动 Toast 失败：{error}");
                    return;
                }
                for index in 0..count {
                    let item = self.toast.make_item(
                        WinxToastKind::Info,
                        format!("排队测试 #{}", index + 1),
                        Some("用于测试同屏上限、排队胶囊与 15 秒超时。".to_string()),
                        Some(6000),
                        true,
                    );
                    self.toast.items.push(item);
                }
                self.toast.sync();
                println!(
                    "已追加 {count} 条测试通知，当前共 {} 条",
                    self.toast.items.len()
                );
            }
            ToastCommand::List => {
                if self.toast.items.is_empty() {
                    println!("当前没有通知");
                } else {
                    for (index, item) in self.toast.items.iter().enumerate() {
                        let mut flags = Vec::new();
                        if let Some(duration) = item.duration_ms {
                            flags.push(format!("{duration}ms"));
                        } else {
                            flags.push("常驻".to_string());
                        }
                        if item.action.is_some() {
                            flags.push("action".to_string());
                        }
                        if item.click_action_id.is_some() {
                            flags.push("click".to_string());
                        }
                        if let Some(progress) = item.progress {
                            flags.push(format!("progress={progress:.2}"));
                        }
                        println!(
                            "{:>2}. {} [{}] {} ({})",
                            index + 1,
                            item.id,
                            kind_name(item.kind),
                            item.title,
                            flags.join(", ")
                        );
                    }
                    println!(
                        "共 {} 条，同屏最多 3 张，其余 {} 条排队；锚点 {}",
                        self.toast.items.len(),
                        self.toast.items.len().saturating_sub(3),
                        anchor_name(self.toast.anchor)
                    );
                }
            }
            ToastCommand::Clear => {
                if self.toast.controller.is_none() {
                    println!("当前没有通知");
                } else {
                    self.toast.clear();
                    println!("已清空全部通知（播放退场动画）");
                }
            }
            ToastCommand::Hide => {
                self.toast.hide();
                println!("已隐藏通知层");
            }
            ToastCommand::Anchor(anchor) => match self.toast.set_anchor(anchor) {
                Ok(()) => println!("Toast 锚点已切换为 {}", anchor_name(anchor)),
                Err(error) => println!("切换锚点失败：{error}"),
            },
            ToastCommand::Dismiss(id) => {
                if self.toast.dismiss(&id) {
                    println!("已移除通知：{id}");
                } else {
                    println!("未找到通知：{id}");
                }
            }
        }
    }

    fn shutdown(&mut self) {
        self.toast.shutdown();
        self.window.shutdown();
    }
}

fn print_toast_help() {
    println!("Toast 调试命令：");
    println!("  toast demo                         5 条演示通知（动作/进度/可点击/排队）");
    println!("  toast info|success|warning|error|loading [标题 | 描述]");
    println!("  toast action [标题 | 描述]         带动作按钮（点击回传 Action）");
    println!("  toast progress [0..1]              带确定进度的 Loading");
    println!("  toast burst [n]                    连发 n 条（默认 5，最多 12）");
    println!("  toast list                         列出当前通知");
    println!("  toast dismiss <id>                 移除指定通知");
    println!("  toast clear / hide                 清空（退场动画）/ 立即隐藏");
    println!("  toast anchor top-left|top-right|bottom-left|bottom-right");
}

fn volume_description(state: crate::VolumeState) -> String {
    if !state.available {
        "不可用（当前没有可调节的音乐应用会话）".to_string()
    } else if state.muted {
        format!("{}%（静音）", state.percent)
    } else {
        format!("{}%", state.percent)
    }
}

fn toast_defaults(kind: WinxToastKind) -> (&'static str, &'static str, Option<u64>) {
    match kind {
        WinxToastKind::Info => ("新消息通知", "这是一条信息通知。", Some(5000)),
        WinxToastKind::Success => ("操作成功", "更改已保存并同步。", Some(5000)),
        WinxToastKind::Warning => ("请注意", "请确认当前操作。", Some(7000)),
        WinxToastKind::Error => ("操作失败", "请重试或检查网络连接。", Some(8000)),
        WinxToastKind::Loading => ("正在处理…", "请稍候，正在执行任务。", None),
    }
}

fn demo_toast_items() -> Vec<WinxToastItem> {
    let now = now_ms();
    let make = |id: &str,
                kind: WinxToastKind,
                title: &str,
                description: Option<&str>,
                duration_ms: Option<u64>,
                dismissible: bool| WinxToastItem {
        id: id.to_string(),
        kind,
        title: title.to_string(),
        description: description.map(str::to_string),
        icon: None,
        duration_ms,
        dismissible,
        progress: None,
        action: None,
        click_action_id: None,
        key: None,
        version: 1,
        updated_at_ms: now,
    };
    let mut action_item = make(
        "demo-1",
        WinxToastKind::Success,
        "WinX 通知演示",
        Some("灵动岛与媒体服务已就绪，点击可回传通知动作事件。"),
        Some(9000),
        true,
    );
    action_item.action = Some(WinxToastAction {
        label: "查看详情".to_string(),
        action_id: "demo-detail".to_string(),
    });
    let mut progress_item = make(
        "demo-2",
        WinxToastKind::Loading,
        "正在刷新媒体信息",
        Some("正在更新当前曲目与歌词…"),
        None,
        false,
    );
    progress_item.progress = Some(0.42);
    let mut click_item = make(
        "demo-3",
        WinxToastKind::Error,
        "连接失败：请检查网络",
        Some("请检查网络连接后重试，本地设置不会丢失。"),
        None,
        true,
    );
    click_item.click_action_id = Some("demo-account".to_string());
    vec![
        action_item,
        progress_item,
        click_item,
        make(
            "demo-4",
            WinxToastKind::Warning,
            "系统通知示例",
            Some("这是一条通知示例，可点击卡片或关闭。"),
            Some(7000),
            true,
        ),
        make(
            "demo-5",
            WinxToastKind::Info,
            "已切换到亮色主题",
            None,
            Some(4000),
            true,
        ),
    ]
}

#[cfg(test)]
mod tests;
