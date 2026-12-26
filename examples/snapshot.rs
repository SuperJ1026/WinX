//! 离屏渲染 WinX 全部预览图（不会弹出任何窗口）。

fn main() {
    let out_dir = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "target/winx-previews".to_string());
    let out_dir = std::path::PathBuf::from(out_dir);
    match winx::render_all_previews(&out_dir) {
        Ok(paths) => {
            for path in paths {
                println!("已输出 {}", path.display());
            }
        }
        Err(error) => {
            eprintln!("渲染预览失败：{error}");
            std::process::exit(1);
        }
    }
}
