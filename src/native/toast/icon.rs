//! Toast 自定义图标的通用异步解析。
//!
//! 输入是通用的图片源字符串：`data:image/...;base64,...` 或 `http(s)://` 图片地址。
//! 解析在独立 MTA 工作线程完成：base64 解码 / HTTP 拉取 → WinRT 图片解码 → 等比缩放、
//! 居中裁剪与圆角遮罩 → 预乘 BGRA [`ImageData`]，结果经通道交回 UI 线程；不阻塞通知渲染。
//! 格式非法、加载失败或超时都只返回 `None`，由 UI 继续显示 `kind` 默认图标。

use std::io::Read;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use base64::Engine as _;
use winx_ui::gfx::ImageData;

use crate::native::media::image_decode;

/// Toast 自定义图标解码后的像素边长（22 DIP 图标按最高约 3x DPI 准备）。
pub(crate) const TOAST_ICON_PX: u32 = 64;
/// 圆角比例与 22 DIP 磁贴的 7 DIP 圆角一致。
pub(crate) const TOAST_ICON_CORNER_RATIO: f32 = 7.0 / 22.0;

/// 数据 URL 字符串长度上限（宿主 Toast 图标校验上限约 1 MiB，留出余量）。
const MAX_ICON_SOURCE_BYTES: usize = 2 * 1024 * 1024;
/// 解码前图片字节上限，避免异常大图占用内存。
const MAX_ICON_IMAGE_BYTES: usize = 2 * 1024 * 1024;
const REQUEST_QUEUE: usize = 128;
const HTTP_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const HTTP_TIMEOUT: Duration = Duration::from_secs(5);

/// 一条图标的解析结果；`image` 为 `None` 表示加载/解码失败。
pub(crate) struct ToastIconResult {
    pub(crate) source: String,
    pub(crate) image: Option<ImageData>,
}

/// UI 线程持有的图标解析器：发送请求并取回工作线程结果。
pub(crate) struct ToastIconResolver {
    requests: Option<SyncSender<String>>,
    results: Receiver<ToastIconResult>,
}

impl ToastIconResolver {
    /// 启动独立 MTA 工作线程；`wake` 在每次有结果写回后调用（用于向 Toast 窗口投递消息）。
    pub(crate) fn start<F>(wake: F) -> Result<Self, String>
    where
        F: Fn() + Send + Sync + 'static,
    {
        let (request_tx, request_rx) = mpsc::sync_channel::<String>(REQUEST_QUEUE);
        let (result_tx, result_rx) = mpsc::channel::<ToastIconResult>();
        let wake = Arc::new(wake);
        thread::Builder::new()
            .name("winx-toast-icons".to_string())
            .spawn(move || {
                let ro_initialized = unsafe {
                    windows::Win32::System::WinRT::RoInitialize(
                        windows::Win32::System::WinRT::RO_INIT_MULTITHREADED,
                    )
                }
                .is_ok();
                let client = reqwest::blocking::Client::builder()
                    .connect_timeout(HTTP_CONNECT_TIMEOUT)
                    .timeout(HTTP_TIMEOUT)
                    .user_agent(concat!("WinX/", env!("CARGO_PKG_VERSION")))
                    .build()
                    .ok();
                let mut next_id = 0x7A00_0000_0000_0001u64;
                while let Ok(source) = request_rx.recv() {
                    let image = resolve_icon_source(&source, client.as_ref(), next_id);
                    next_id = next_id.wrapping_add(1);
                    let result = ToastIconResult { source, image };
                    if result_tx.send(result).is_err() {
                        break;
                    }
                    wake();
                }
                if ro_initialized {
                    unsafe {
                        windows::Win32::System::WinRT::RoUninitialize();
                    }
                }
            })
            .map_err(|error| format!("启动 Toast 图标解析线程失败：{error}"))?;
        Ok(Self {
            requests: Some(request_tx),
            results: result_rx,
        })
    }

    /// 提交一条图标源；队列已满或解析器已关闭时返回 `false`。
    pub(crate) fn request(&self, source: String) -> bool {
        self.requests
            .as_ref()
            .is_some_and(|sender| sender.try_send(source).is_ok())
    }

    /// 取走当前已完成的全部解析结果（非阻塞）。
    pub(crate) fn drain(&self) -> Vec<ToastIconResult> {
        let mut results = Vec::new();
        while let Ok(result) = self.results.try_recv() {
            results.push(result);
        }
        results
    }
}

fn ascii_starts_with(value: &str, prefix: &str) -> bool {
    value.len() >= prefix.len()
        && value.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

fn resolve_icon_source(
    source: &str,
    client: Option<&reqwest::blocking::Client>,
    id: u64,
) -> Option<ImageData> {
    let source = source.trim();
    if source.is_empty() || source.len() > MAX_ICON_SOURCE_BYTES {
        return None;
    }
    let bytes = if ascii_starts_with(source, "data:image/") {
        decode_data_url(source)?
    } else if ascii_starts_with(source, "https://") || ascii_starts_with(source, "http://") {
        fetch_remote_bytes(client?, source)?
    } else {
        return None;
    };
    if bytes.len() > MAX_ICON_IMAGE_BYTES {
        return None;
    }
    image_decode::decode_image_bytes(&bytes, id, TOAST_ICON_PX, TOAST_ICON_CORNER_RATIO)
}

fn decode_data_url(source: &str) -> Option<Vec<u8>> {
    let (header, payload) = source.split_once(',')?;
    if !ascii_starts_with(header, "data:image/") {
        return None;
    }
    let header = header.to_ascii_lowercase();
    if !header.contains(";base64") {
        return None;
    }
    let encoded: String = payload.chars().filter(|ch| !ch.is_whitespace()).collect();
    let engine = base64::engine::general_purpose::STANDARD;
    engine
        .decode(&encoded)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(&encoded))
        .ok()
}

fn fetch_remote_bytes(client: &reqwest::blocking::Client, url: &str) -> Option<Vec<u8>> {
    let response = client.get(url).send().ok()?;
    if !response.status().is_success() {
        return None;
    }
    if response
        .content_length()
        .is_some_and(|len| len > MAX_ICON_IMAGE_BYTES as u64)
    {
        return None;
    }
    let mut bytes = Vec::new();
    response
        .take((MAX_ICON_IMAGE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.is_empty() || bytes.len() > MAX_ICON_IMAGE_BYTES {
        return None;
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    fn test_png_data_url() -> String {
        let path = std::env::temp_dir().join(format!(
            "winx-toast-icon-test-{}-{}.png",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|dur| dur.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_file(&path);
        winx_ui::render_to_png(&path, 32, 32, 96.0, |gfx| {
            gfx.clear(winx_ui::gfx::Color::rgb(0xE05A3F));
        })
        .expect("应渲染测试 PNG");
        let bytes = std::fs::read(&path).expect("应读取测试 PNG");
        let _ = std::fs::remove_file(&path);
        format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(bytes)
        )
    }

    #[test]
    fn decodes_data_url_into_rounded_square_icon() {
        unsafe {
            let _ = windows::Win32::System::WinRT::RoInitialize(
                windows::Win32::System::WinRT::RO_INIT_MULTITHREADED,
            );
        }
        let source = test_png_data_url();
        let image = resolve_icon_source(&source, None, 7).expect("应解析 data URL 图标");
        assert_eq!(image.id, 7);
        assert_eq!((image.width, image.height), (TOAST_ICON_PX, TOAST_ICON_PX));
        assert_eq!(image.pixels[0], 0, "圆角角落应透明");
        let center = (((TOAST_ICON_PX / 2) * TOAST_ICON_PX + TOAST_ICON_PX / 2) * 4) as usize;
        assert!(image.pixels[center + 3] > 240);
    }

    #[test]
    fn rejects_invalid_sources_without_panicking() {
        assert!(resolve_icon_source("", None, 1).is_none());
        assert!(resolve_icon_source("   ", None, 1).is_none());
        assert!(resolve_icon_source("file:///C:/avatar.png", None, 1).is_none());
        assert!(resolve_icon_source("data:text/plain;base64,AAAA", None, 1).is_none());
        assert!(resolve_icon_source("data:image/png;base64,AAAA", None, 1).is_none());
        assert!(resolve_icon_source("https://example.invalid/avatar.png", None, 1).is_none());
    }

    #[test]
    fn worker_resolves_requested_icon_and_wakes_ui() {
        let woke = Arc::new(AtomicUsize::new(0));
        let wake_counter = Arc::clone(&woke);
        let resolver = ToastIconResolver::start(move || {
            wake_counter.fetch_add(1, Ordering::SeqCst);
        })
        .expect("应启动图标解析器");
        assert!(resolver.request(test_png_data_url()));

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut resolved = None;
        while Instant::now() < deadline && resolved.is_none() {
            resolved = resolver
                .drain()
                .into_iter()
                .find(|result| result.image.is_some());
            if resolved.is_none() {
                thread::sleep(Duration::from_millis(20));
            }
        }
        let result = resolved.expect("工作线程应完成图标解码");
        assert!(woke.load(Ordering::SeqCst) >= 1, "完成后应唤醒 UI");
        let image = result.image.expect("应返回已解码图像");
        assert_eq!((image.width, image.height), (TOAST_ICON_PX, TOAST_ICON_PX));
    }

    // 防止未使用的导入在非 Windows 平台报警（本模块仅 Windows 编译，保留此断言用于类型检查）。
    #[test]
    fn corner_ratio_matches_toast_tile() {
        assert!((TOAST_ICON_CORNER_RATIO - 7.0 / 22.0).abs() < 0.0001);
    }
}
