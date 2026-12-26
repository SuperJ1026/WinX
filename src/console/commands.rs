//! 独立控制台的命令定义、帮助文本与参数解析。

use crate::toast_api::{WinxToastAnchor, WinxToastKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MediaAction {
    Show,
    Mock,
    Real,
    Toggle,
}

#[derive(Debug, PartialEq)]
pub(super) enum ToastCommand {
    Help,
    Demo,
    Add {
        kind: WinxToastKind,
        title: Option<String>,
        description: Option<String>,
    },
    Action {
        title: Option<String>,
        description: Option<String>,
    },
    Progress(f32),
    Burst(usize),
    List,
    Clear,
    Hide,
    Anchor(WinxToastAnchor),
    Dismiss(String),
}

#[derive(Debug, PartialEq)]
pub(super) enum Command {
    Help,
    Status,
    Open { expanded: bool },
    Close,
    Expand,
    Collapse,
    ToggleExpanded,
    Theme(Option<String>),
    Lyrics(Option<String>),
    Fullscreen(Option<String>),
    Monitor(Option<String>),
    LyricOffset(Option<String>),
    QuickDouyin(Option<String>),
    Volume(Option<String>),
    AudioSpectrum(Option<String>),
    AutoStart(Option<String>),
    AutoAvoid(Option<String>),
    Settings,
    Media(MediaAction),
    Play,
    Pause,
    PlayPause,
    Next,
    Previous,
    Seek(u64),
    Toast(ToastCommand),
    Preview(Option<String>),
    Quit,
}

pub(super) fn print_cli_usage() {
    println!("用法：winx [选项]");
    println!("  --no-open   启动控制台但不自动显示灵动岛（用于只调试 Toast/主题/预览）");
    println!("  --settings  启动时同时打开原生独立设置面板");
    println!("  --help      显示本帮助");
    println!();
    print_help();
}

pub(super) fn print_help() {
    println!("可用命令：");
    println!("  灵动岛");
    println!("    open [expanded]    打开灵动岛（默认收起；expanded 直接展开）");
    println!("    close              隐藏灵动岛（进程与控制台保留）");
    println!("    expand / collapse  展开 / 收起灵动岛");
    println!("    toggle             切换展开/收起；未打开时打开为收起态");
    println!("    status             显示灵动岛 / 主题 / 媒体 / Toast 状态");
    println!("  主题");
    println!("    theme              显示当前主题");
    println!("    theme light|dark|system|toggle  切换主题并立即重绘");
    println!("  歌词");
    println!("    lyrics                          显示当前歌词显示位置");
    println!("    lyrics island|overlay|toggle    灵动岛内 / 独立顶层歌词胶囊 / 切换");
    println!("    offset [毫秒]                   显示/设置歌词偏移校准（正值提前，如 +200）");
    println!(
        "    spectrum [on|off|toggle]        显示/开关歌词胶囊与媒体面板的真实音频频谱（默认开启）"
    );
    println!("    startup [on|off|toggle]         开机自动启动（写入当前用户 Run 启动项）");
    println!("    avoid [on|off|toggle|near|standard|far]");
    println!("                                    鼠标靠近自动避让开关与触发灵敏度");
    println!("    douyin [on|off|toggle|open]     快捷刷抖音开关（默认关闭）或打开应用内抖音窗口");
    println!("  显示");
    println!("    fullscreen [on|off|toggle]      全屏应用/游戏时自动隐藏避让");
    println!("    monitor [cursor|primary|display2|display3|display4]");
    println!("                                    查看或切换停靠显示器");
    println!("    settings / panel                打开原生独立设置面板（也可右键点击灵动岛）");
    println!("  媒体（SMTC / 内置模拟源）");
    println!("    media              显示当前媒体源");
    println!("    media mock|real    切换模拟曲目 / 真实系统媒体会话");
    println!("    media toggle       在模拟源与 SMTC 之间切换");
    println!("    play / pause / playpause        播放 / 暂停 / 切换");
    println!("    next / prev                     下一首 / 上一首");
    println!("    seek <mm:ss|毫秒>               跳转进度（如 1:15 或 75000）");
    println!("    volume [0-100|+N|-N|up|down|mute]  查看/调节当前音乐应用（音量合成器）的独立音量与静音");
    println!("  原生 Toast");
    println!("    toast demo         填充 5 条演示通知（动作 / 进度 / 可点击 / 排队）");
    println!("    toast info|success|warning|error|loading [标题 | 描述]");
    println!("    toast action [标题 | 描述]       带动作按钮的通知");
    println!("    toast progress [0..1]            带确定进度的 Loading 通知");
    println!("    toast burst [n]                  连发 n 条测试排队与超时（默认 5）");
    println!("    toast list                       列出当前通知");
    println!("    toast dismiss <id>               移除一条通知");
    println!("    toast clear / hide               清空（播放退场）/ 立即隐藏");
    println!("    anchor top-left|top-right|bottom-left|bottom-right");
    println!("  其他");
    println!("    preview [目录]     离屏渲染全部预览 PNG（默认 target/winx-previews）");
    println!("    help               显示本帮助");
    println!("    quit               退出控制台并关闭窗口");
    println!();
    println!("提示：toast 标题与描述用 | 分隔，例如：toast success 已保存 | 3 个文件已更新");
}

pub(super) fn parse_command(line: &str) -> Result<Option<Command>, String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let (head, rest) = match trimmed.split_once(char::is_whitespace) {
        Some((head, rest)) => (head, rest.trim()),
        None => (trimmed, ""),
    };
    let head = head.to_ascii_lowercase();
    let command = match head.as_str() {
        "help" | "h" | "?" => Command::Help,
        "status" | "st" => Command::Status,
        "open" | "show" => {
            let expanded = matches!(
                rest.to_ascii_lowercase().as_str(),
                "expanded" | "expand" | "1" | "true"
            );
            Command::Open { expanded }
        }
        "close" | "hide" => Command::Close,
        "expand" => Command::Expand,
        "collapse" => Command::Collapse,
        "toggle" => Command::ToggleExpanded,
        "theme" => Command::Theme(if rest.is_empty() {
            None
        } else {
            Some(rest.to_ascii_lowercase())
        }),
        "lyrics" | "lyric" => Command::Lyrics(if rest.is_empty() {
            None
        } else {
            Some(rest.to_ascii_lowercase())
        }),
        "fullscreen" | "fs" => Command::Fullscreen(if rest.is_empty() {
            None
        } else {
            Some(rest.to_ascii_lowercase())
        }),
        "monitor" | "display" => Command::Monitor(if rest.is_empty() {
            None
        } else {
            Some(rest.to_ascii_lowercase())
        }),
        "offset" | "lyric-offset" => Command::LyricOffset(if rest.is_empty() {
            None
        } else {
            Some(rest.to_string())
        }),
        "douyin" | "dy" => Command::QuickDouyin(if rest.is_empty() {
            None
        } else {
            Some(rest.to_ascii_lowercase())
        }),
        "volume" | "vol" => Command::Volume(if rest.is_empty() {
            None
        } else {
            Some(rest.to_string())
        }),
        "spectrum" | "audio-spectrum" | "visualizer" => {
            Command::AudioSpectrum(if rest.is_empty() {
                None
            } else {
                Some(rest.to_ascii_lowercase())
            })
        }
        "startup" | "autostart" | "auto-start" => Command::AutoStart(if rest.is_empty() {
            None
        } else {
            Some(rest.to_ascii_lowercase())
        }),
        "avoid" | "auto-avoid" | "autoavoid" => Command::AutoAvoid(if rest.is_empty() {
            None
        } else {
            Some(rest.to_ascii_lowercase())
        }),
        "settings" | "setting" | "panel" => Command::Settings,
        "media" => {
            let action = match rest.to_ascii_lowercase().as_str() {
                "" | "status" => MediaAction::Show,
                "mock" | "mock on" | "on" | "sim" => MediaAction::Mock,
                "real" | "smtc" | "mock off" | "off" => MediaAction::Real,
                "toggle" => MediaAction::Toggle,
                _ => return Err("media 用法：media [mock|real|toggle]".to_string()),
            };
            Command::Media(action)
        }
        "play" => Command::Play,
        "pause" => Command::Pause,
        "playpause" | "toggle-play" | "toggleplay" | "tp" => Command::PlayPause,
        "next" => Command::Next,
        "prev" | "previous" => Command::Previous,
        "seek" => Command::Seek(parse_position_ms(rest)?),
        "anchor" => Command::Toast(ToastCommand::Anchor(parse_anchor(rest)?)),
        "toast" => Command::Toast(parse_toast(rest)?),
        "preview" | "snapshot" => Command::Preview(if rest.is_empty() {
            None
        } else {
            Some(rest.to_string())
        }),
        "quit" | "exit" | "q" => Command::Quit,
        _ => {
            return Err(format!("未知命令：{head}（输入 help 查看命令）"));
        }
    };
    Ok(Some(command))
}

fn parse_toast(rest: &str) -> Result<ToastCommand, String> {
    let rest = rest.trim();
    if rest.is_empty() {
        return Ok(ToastCommand::Help);
    }
    let (sub, args) = match rest.split_once(char::is_whitespace) {
        Some((sub, args)) => (sub.to_ascii_lowercase(), args.trim()),
        None => (rest.to_ascii_lowercase(), ""),
    };
    match sub.as_str() {
        "help" | "h" | "?" => Ok(ToastCommand::Help),
        "demo" | "sample" => Ok(ToastCommand::Demo),
        "action" => {
            let (title, description) = split_title_description(args);
            Ok(ToastCommand::Action { title, description })
        }
        "progress" => {
            if args.is_empty() {
                return Ok(ToastCommand::Progress(0.42));
            }
            let value = args
                .split_whitespace()
                .next()
                .unwrap_or("")
                .parse::<f32>()
                .map_err(|_| "toast progress 用法：toast progress [0..1]".to_string())?;
            Ok(ToastCommand::Progress(value.clamp(0.0, 1.0)))
        }
        "burst" | "queue" => {
            let count = if args.is_empty() {
                5
            } else {
                args.split_whitespace()
                    .next()
                    .unwrap_or("")
                    .parse::<usize>()
                    .map_err(|_| "toast burst 用法：toast burst [1-12]".to_string())?
                    .clamp(1, 12)
            };
            Ok(ToastCommand::Burst(count))
        }
        "list" | "ls" => Ok(ToastCommand::List),
        "clear" => Ok(ToastCommand::Clear),
        "hide" => Ok(ToastCommand::Hide),
        "dismiss" | "remove" | "rm" => {
            if args.is_empty() {
                return Err("用法：toast dismiss <id>".to_string());
            }
            Ok(ToastCommand::Dismiss(args.to_string()))
        }
        "anchor" => Ok(ToastCommand::Anchor(parse_anchor(args)?)),
        "info" | "success" | "warning" | "warn" | "error" | "loading" | "load" => {
            let kind = match sub.as_str() {
                "info" => WinxToastKind::Info,
                "success" => WinxToastKind::Success,
                "warning" | "warn" => WinxToastKind::Warning,
                "error" => WinxToastKind::Error,
                _ => WinxToastKind::Loading,
            };
            let (title, description) = split_title_description(args);
            Ok(ToastCommand::Add {
                kind,
                title,
                description,
            })
        }
        other => Err(format!(
            "未知 toast 子命令：{other}（输入 toast help 查看用法）"
        )),
    }
}

fn split_title_description(args: &str) -> (Option<String>, Option<String>) {
    let args = args.trim();
    if args.is_empty() {
        return (None, None);
    }
    match args.split_once('|') {
        Some((title, description)) => {
            let title = title.trim();
            let description = description.trim();
            (
                if title.is_empty() {
                    None
                } else {
                    Some(title.to_string())
                },
                if description.is_empty() {
                    None
                } else {
                    Some(description.to_string())
                },
            )
        }
        None => (Some(args.to_string()), None),
    }
}

fn parse_anchor(text: &str) -> Result<WinxToastAnchor, String> {
    let normalized = text.trim().to_ascii_lowercase().replace('_', "-");
    match normalized.as_str() {
        "top-left" | "tl" | "左上" => Ok(WinxToastAnchor::TopLeft),
        "top-right" | "tr" | "右上" => Ok(WinxToastAnchor::TopRight),
        "bottom-left" | "bl" | "左下" => Ok(WinxToastAnchor::BottomLeft),
        "bottom-right" | "br" | "右下" => Ok(WinxToastAnchor::BottomRight),
        _ => Err("anchor 用法：top-left | top-right | bottom-left | bottom-right".to_string()),
    }
}

fn parse_position_ms(text: &str) -> Result<u64, String> {
    let raw = text.trim();
    if raw.is_empty() {
        return Err("用法：seek <mm:ss | 毫秒>（如 seek 1:15 或 seek 75000）".to_string());
    }
    let lower = raw.to_ascii_lowercase();
    if let Some(value) = lower.strip_suffix("ms") {
        return value
            .trim()
            .parse::<u64>()
            .map_err(|_| "seek 毫秒数无效".to_string());
    }
    if let Some(value) = lower.strip_suffix('s') {
        let seconds = value
            .trim()
            .parse::<u64>()
            .map_err(|_| "seek 秒数无效".to_string())?;
        return Ok(seconds.saturating_mul(1000));
    }
    if let Some((minutes, seconds)) = lower.split_once(':') {
        let minutes = minutes
            .trim()
            .parse::<u64>()
            .map_err(|_| "seek 分钟数无效".to_string())?;
        let seconds = seconds
            .trim()
            .parse::<u64>()
            .map_err(|_| "seek 秒数无效".to_string())?;
        if seconds >= 60 {
            return Err("seek 秒数应在 0-59 之间".to_string());
        }
        return Ok(minutes
            .saturating_mul(60)
            .saturating_add(seconds)
            .saturating_mul(1000));
    }
    lower
        .parse::<u64>()
        .map_err(|_| "seek 参数无效（使用 mm:ss 或毫秒）".to_string())
}
