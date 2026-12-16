//! WinX 独立入口。
//!
//! - debug 构建：打开贴顶灵动岛并进入终端调试控制台（`cargo run --bin winx`）；
//! - release 构建：`windows_subsystem = "windows"` 隐藏黑色控制台窗口，直接以 GUI 模式运行，
//!   首次启动 / `--settings` 时打开原生独立设置面板，右键灵动岛可再次打开。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    let open_settings = std::env::args().skip(1).any(|arg| {
        matches!(
            arg.as_str(),
            "--settings" | "--settings-panel" | "-s" | "settings"
        )
    });
    let result = if cfg!(debug_assertions) {
        winx::run_standalone()
    } else {
        winx::run_standalone_gui(open_settings)
    };
    if let Err(error) = result {
        eprintln!("WinX 启动失败：{error}");
        std::process::exit(1);
    }
}
