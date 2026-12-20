//! 离屏渲染 WinX 灵动岛收起/展开预览图（不会弹出任何窗口）。

fn main() {
    let out_dir = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "target/winx-previews".to_string());
    let out_dir = std::path::PathBuf::from(out_dir);
    for mode in [
        "collapsed",
        "expanded",
        "media-collapsed",
        "media-collapsed-avoided",
        "light-media-collapsed-avoided",
        "media-expanded",
        "media-expanded-art",
        "light-collapsed",
        "light-expanded",
        "light-media-expanded",
        "light-media-expanded-art",
        "toast",
        "toast-light",
        "settings",
        "settings-light",
        "lyrics",
        "lyrics-decrypt",
        "lyrics-light",
        "lyrics-hover",
        "media-collapsed-lyrics",
        "media-collapsed-lyrics-decrypt",
        "media-expanded-lyrics",
        "light-media-collapsed-lyrics",
        "light-media-expanded-lyrics",
        "media-collapsed-lyrics-long",
        "light-media-expanded-lyrics-long",
        "media-collapsed-lyrics-art",
        "media-expanded-lyrics-art",
        "light-media-expanded-lyrics-art",
        "media-collapsed-source-icon",
        "light-media-expanded-source-icon",
    ] {
        let file_name = match mode {
            "toast" => "winx-toast.png".to_string(),
            "toast-light" => "winx-toast-light.png".to_string(),
            "settings" => "winx-settings.png".to_string(),
            "settings-light" => "winx-settings-light.png".to_string(),
            mode if mode.starts_with("lyrics") => format!("winx-{mode}.png"),
            _ => format!("winx-island-{mode}.png"),
        };
        let path = out_dir.join(file_name);
        if let Err(error) = winx::render_preview_png(&path, mode, 2.0) {
            eprintln!("渲染 {mode} 失败：{error}");
            std::process::exit(1);
        }
        println!("已输出 {}", path.display());
    }
}
