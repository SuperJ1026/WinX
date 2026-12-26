//! 通用图片字节解码：WinRT `BitmapDecoder` → 等比缩放 → 居中裁剪正方形 → 预乘 BGRA [`ImageData`]。
//!
//! 媒体封面与 Toast 自定义图标共用此能力；调用方决定目标像素尺寸与圆角比例，不感知具体业务。
//! 必须在已初始化 COM/线程单元（媒体或 Toast 图标工作线程使用 MTA）或当前线程单元允许阻塞
//! 等待 WinRT 异步操作时调用。

use std::sync::Arc;

use windows::Graphics::Imaging::{
    BitmapAlphaMode, BitmapDecoder, BitmapInterpolationMode, BitmapPixelFormat, BitmapTransform,
    ColorManagementMode, ExifOrientationMode,
};
use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream};
use winx_ui::gfx::ImageData;

/// 把已编码图片字节解码为 `target_px × target_px` 的正方形图像（短边缩放到目标尺寸后
/// 居中裁剪；不拉伸变形），并在像素上预应用抗锯齿圆角遮罩。
///
/// `corner_ratio` 是圆角半径占短边的比例（`0.0..=0.5`），`0.0` 表示直角。
pub(crate) fn decode_image_bytes(
    bytes: &[u8],
    id: u64,
    target_px: u32,
    corner_ratio: f32,
) -> Option<ImageData> {
    if bytes.is_empty() || target_px == 0 {
        return None;
    }
    let stream = InMemoryRandomAccessStream::new().ok()?;
    let writer = DataWriter::CreateDataWriter(&stream).ok()?;
    writer.WriteBytes(bytes).ok()?;
    writer.StoreAsync().ok()?.join().ok()?;
    let _ = writer.DetachStream();
    drop(writer);
    stream.Seek(0).ok()?;
    let decoder = BitmapDecoder::CreateAsync(&stream).ok()?.join().ok()?;
    decode_image_decoder(&decoder, id, target_px, corner_ratio)
}

/// 与 [`decode_image_bytes`] 相同的缩放/裁剪/圆角流程，但复用调用方已经打开的解码器
/// （例如 SMTC 的缩略图流）。
pub(crate) fn decode_image_decoder(
    decoder: &BitmapDecoder,
    id: u64,
    target_px: u32,
    corner_ratio: f32,
) -> Option<ImageData> {
    if target_px == 0 {
        return None;
    }
    let frame = decoder.GetFrameAsync(0).ok()?.join().ok()?;
    let width = frame.PixelWidth().ok()?;
    let height = frame.PixelHeight().ok()?;
    if width == 0 || height == 0 {
        return None;
    }
    // 注意：Windows.Graphics.Imaging 的 BitmapTransform 同时设置 Bounds 与
    // ScaledWidth/ScaledHeight 时，实测缩放不会生效（酷狗 SMTC 的 120×120 PNG 仍返回
    // 120×120 像素，旧的长度校验因此失败并丢失封面）。这里不设 Bounds：按比例把短边缩放到
    // target_px（长边保持比例），再在 CPU 上居中裁剪为正方形，只需一次解码且不变形。
    let (scaled_w, scaled_h) = scaled_dimensions(width, height, target_px);
    let transform = BitmapTransform::new().ok()?;
    transform.SetScaledWidth(scaled_w).ok()?;
    transform.SetScaledHeight(scaled_h).ok()?;
    transform
        .SetInterpolationMode(BitmapInterpolationMode::Fant)
        .ok()?;
    let provider = frame
        .GetPixelDataTransformedAsync(
            BitmapPixelFormat::Bgra8,
            BitmapAlphaMode::Premultiplied,
            &transform,
            // 忽略 EXIF 旋转以保证输出像素尺寸与 PixelWidth/PixelHeight 一致；
            // SMTC 缩略图/网易云 CDN 封面通常已按正确方向生成。
            ExifOrientationMode::IgnoreExifOrientation,
            ColorManagementMode::ColorManageToSRgb,
        )
        .ok()?
        .join()
        .ok()?;
    let data = provider.DetachPixelData().ok()?;
    let pixels = center_crop_square(&data, scaled_w, scaled_h, target_px)?;
    let mut image = ImageData::new(id, target_px, target_px, Arc::from(pixels));
    if corner_ratio > 0.0 {
        image.round_corners(corner_ratio);
    }
    Some(image)
}

/// 按原始宽高比计算缩放后的像素尺寸：短边恰好为 `target`，长边保持比例且不小于 `target`。
///
/// 用 `u64` 中间值避免大尺寸封面乘法溢出；取整误差最多 1px，由后续居中裁剪吸收。
pub(crate) fn scaled_dimensions(width: u32, height: u32, target: u32) -> (u32, u32) {
    let side = width.min(height).max(1) as u64;
    let target = target.max(1) as u64;
    let scaled_w = ((width as u64 * target + side / 2) / side).max(target) as u32;
    let scaled_h = ((height as u64 * target + side / 2) / side).max(target) as u32;
    (scaled_w, scaled_h)
}

/// 从预乘 BGRA 图像中居中裁剪出 `target × target` 的正方形像素数据。
///
/// 输入尺寸必须不小于 `target`，且 `data` 长度至少为 `width * height * 4`，否则返回 `None`。
pub(crate) fn center_crop_square(
    data: &[u8],
    width: u32,
    height: u32,
    target: u32,
) -> Option<Vec<u8>> {
    if target == 0 || width < target || height < target {
        return None;
    }
    let expected = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    if data.len() < expected {
        return None;
    }
    let (width, height, target) = (width as usize, height as usize, target as usize);
    let offset_x = (width - target) / 2;
    let offset_y = (height - target) / 2;
    let row_bytes = target * 4;
    let mut pixels = vec![0u8; row_bytes * target];
    for row in 0..target {
        let src_start = ((row + offset_y) * width + offset_x) * 4;
        let dst_start = row * row_bytes;
        pixels[dst_start..dst_start + row_bytes]
            .copy_from_slice(&data[src_start..src_start + row_bytes]);
    }
    Some(pixels)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

    #[test]
    fn scaling_preserves_aspect_ratio() {
        assert_eq!(scaled_dimensions(120, 120, 160), (160, 160));
        assert_eq!(scaled_dimensions(1920, 1080, 160), (284, 160));
        assert_eq!(scaled_dimensions(1080, 1920, 160), (160, 284));
        assert_eq!(scaled_dimensions(64, 64, 160), (160, 160));
        assert_eq!(scaled_dimensions(32, 32, 64), (64, 64));
    }

    #[test]
    fn center_crop_takes_middle_square() {
        // 4×2 图像，每个像素用其 (x, y) 编码以便验证裁剪位置。
        let mut data = vec![0u8; 4 * 2 * 4];
        for y in 0..2u8 {
            for x in 0..4u8 {
                let index = (y as usize * 4 + x as usize) * 4;
                data[index] = x;
                data[index + 1] = y;
                data[index + 2] = 99;
                data[index + 3] = 255;
            }
        }
        let cropped = center_crop_square(&data, 4, 2, 2).expect("应裁剪出 2×2");
        assert_eq!(cropped.len(), 2 * 2 * 4);
        // 居中裁剪应取 x=1,2 两列、y=0,1 两行。
        assert_eq!(&cropped[0..4], &[1, 0, 99, 255]);
        assert_eq!(&cropped[4..8], &[2, 0, 99, 255]);
        assert_eq!(&cropped[8..12], &[1, 1, 99, 255]);
        assert_eq!(&cropped[12..16], &[2, 1, 99, 255]);
        assert!(center_crop_square(&cropped, 2, 2, 3).is_none());
        assert!(center_crop_square(&data[..8], 4, 2, 2).is_none());
    }

    #[test]
    fn decodes_rendered_png_into_rounded_square() {
        unsafe {
            let _ = RoInitialize(RO_INIT_MULTITHREADED);
        }
        let path =
            std::env::temp_dir().join(format!("winx-image-decode-test-{}.png", std::process::id()));
        let _ = std::fs::remove_file(&path);
        winx_ui::render_to_png(&path, 32, 32, 96.0, |gfx| {
            gfx.clear(winx_ui::gfx::Color::rgb(0x336699));
        })
        .expect("应渲染测试 PNG");
        let bytes = std::fs::read(&path).expect("应读取测试 PNG");
        let image = decode_image_bytes(&bytes, 0x1234, 64, 0.25).expect("应解码图片字节");
        assert_eq!(image.id, 0x1234);
        assert_eq!((image.width, image.height), (64, 64));
        assert_eq!(image.pixels[0], 0, "圆角角落应透明");
        let center = ((32 * 64 + 32) * 4) as usize;
        assert!(image.pixels[center + 3] > 240);
        let _ = std::fs::remove_file(&path);
    }
}
