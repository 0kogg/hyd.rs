use image::imageops::{resize, FilterType};
use image::RgbaImage;
use sha2::{Digest, Sha256};

use crate::template::RenderError;

pub const MAP_TARGET_WIDTH: u32 = 1600;

/// Downscales using successive half-size passes and a final Lanczos3 pass for
/// crisp 1px borders and readable territory labels without blocky pixelation.
pub fn downscale(img: RgbaImage, target_width: u32) -> RgbaImage {
    if target_width == 0 || img.width() <= target_width {
        return img;
    }
    let mut current = img;
    while current.width() / 2 >= target_width {
        let nw = (current.width() / 2).max(1);
        let nh = ((current.height() as f32 / 2.0).round() as u32).max(1);
        current = resize(&current, nw, nh, FilterType::Lanczos3);
    }
    if current.width() == target_width {
        return current;
    }
    let nh = ((current.height() as f32 * (target_width as f32 / current.width() as f32)).round()
        as u32)
        .max(1);
    resize(&current, target_width, nh, FilterType::Lanczos3)
}

/// Lossless PNG encoder using fast compression (matches Java ImageIO `quality=0.85f` intent).
pub fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, RenderError> {
    let mut out = Vec::with_capacity(256 * 1024);
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        encoder.set_filter(png::FilterType::Sub);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(rgba)?;
    }
    Ok(out)
}

/// Exact pixel hash matching `GoldenRenderTest.pixelHash` (`SHA-256([w BE][h BE][ARGB rows])`).
pub fn golden_pixel_hash(width: u32, height: u32, rgba: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(width.to_be_bytes());
    hasher.update(height.to_be_bytes());
    for px in rgba.as_chunks::<4>().0 {
        // ARGB big-endian byte order matching Java DataBufferInt.
        hasher.update([px[3], px[0], px[1], px[2]]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}
