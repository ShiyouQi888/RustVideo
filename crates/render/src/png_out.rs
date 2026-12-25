//! PNG output for headless snapshots and tests.

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

use crate::buffer::RgbaImage;

/// Write an RGBA8 image to `path` as an 8-bit RGBA PNG.
pub fn save_png(path: impl AsRef<Path>, img: &RgbaImage) -> Result<(), String> {
    let path = path.as_ref();
    if img.is_empty() {
        return Err(format!("{}: empty image", path.display()));
    }
    let file = File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let w = BufWriter::new(file);
    let mut encoder = png::Encoder::new(w, img.w as u32, img.h as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder
        .write_header()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    writer
        .write_image_data(&img.px[..img.w * img.h * 4])
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(())
}
