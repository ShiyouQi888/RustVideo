//! Straight RGBA8 images and the CPU path from a decoded frame to a window-sized buffer.
//!
//! Everything here is pure math on pixel buffers: no display, no window — testable headlessly.

use rv_frame::VideoFrame;

/// A straight-alpha RGBA8 image, row-major, `w * h * 4` bytes.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct RgbaImage {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u8>,
}

impl RgbaImage {
    /// An opaque black image.
    pub fn black(w: usize, h: usize) -> Self {
        let n = w.saturating_mul(h).saturating_mul(4);
        let mut px = vec![0u8; n];
        for p in px.chunks_exact_mut(4) {
            p[3] = 255;
        }
        Self { w, h, px }
    }

    /// A decoded frame as RGBA8 (video-range YUV is converted to full-range R'G'B' here).
    pub fn from_frame(frame: &VideoFrame) -> Self {
        Self {
            w: frame.width as usize,
            h: frame.height as usize,
            px: frame.to_rgba8(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.w == 0 || self.h == 0 || self.px.len() < self.w * self.h * 4
    }

    #[inline]
    fn pixel(&self, x: usize, y: usize) -> [u8; 4] {
        let i = (y * self.w + x) * 4;
        [self.px[i], self.px[i + 1], self.px[i + 2], self.px[i + 3]]
    }
}

/// Where a `src_w × src_h` image lands in a `dst_w × dst_h` canvas when scaled to fit and
/// centred: `(x, y, w, h)` — the classic letterbox/pillarbox rectangle.
pub fn fit_rect(
    src_w: usize,
    src_h: usize,
    dst_w: usize,
    dst_h: usize,
) -> (usize, usize, usize, usize) {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return (0, 0, dst_w, dst_h);
    }
    // Compare aspect ratios without floating point: sw/dh vs dw/dh.
    let (w, h) = if src_w * dst_h >= dst_w * src_h {
        // Source is wider (or equal): fit width, letterbox top/bottom.
        let h = (dst_w * src_h + src_w / 2) / src_w;
        (dst_w, h.clamp(1, dst_h))
    } else {
        // Source is taller: fit height, pillarbox left/right.
        let w = (dst_h * src_w + src_h / 2) / src_h;
        (w.clamp(1, dst_w), dst_h)
    };
    ((dst_w - w) / 2, (dst_h - h) / 2, w, h)
}

/// Bilinear resize of an RGBA8 image to `dst_w × dst_h`.
pub fn scale_bilinear(src: &RgbaImage, dst_w: usize, dst_h: usize) -> RgbaImage {
    if src.is_empty() || dst_w == 0 || dst_h == 0 {
        return RgbaImage::black(dst_w, dst_h);
    }
    if src.w == dst_w && src.h == dst_h {
        return src.clone();
    }
    let mut out = vec![0u8; dst_w * dst_h * 4];
    let (sw, sh) = (src.w as f32, src.h as f32);
    let (dw, dh) = (dst_w as f32, dst_h as f32);
    for y in 0..dst_h {
        // Centre-mapped source position, clamped to the last pixel.
        let fy = ((y as f32 + 0.5) * sh / dh - 0.5).clamp(0.0, sh - 1.0);
        let y0 = fy.floor() as usize;
        let y1 = (y0 + 1).min(src.h - 1);
        let ty = fy - y0 as f32;
        for x in 0..dst_w {
            let fx = ((x as f32 + 0.5) * sw / dw - 0.5).clamp(0.0, sw - 1.0);
            let x0 = fx.floor() as usize;
            let x1 = (x0 + 1).min(src.w - 1);
            let tx = fx - x0 as f32;
            let p00 = src.pixel(x0, y0);
            let p10 = src.pixel(x1, y0);
            let p01 = src.pixel(x0, y1);
            let p11 = src.pixel(x1, y1);
            let o = (y * dst_w + x) * 4;
            for c in 0..4 {
                let top = p00[c] as f32 * (1.0 - tx) + p10[c] as f32 * tx;
                let bot = p01[c] as f32 * (1.0 - tx) + p11[c] as f32 * tx;
                out[o + c] = (top * (1.0 - ty) + bot * ty).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    RgbaImage {
        w: dst_w,
        h: dst_h,
        px: out,
    }
}

/// Scale `src` into a `canvas_w × canvas_h` opaque black canvas, preserving aspect ratio and
/// centring it (letterbox). This is the frame a window of that size should show.
pub fn letterbox_compose_to(src: &RgbaImage, canvas_w: usize, canvas_h: usize) -> RgbaImage {
    let mut canvas = RgbaImage::black(canvas_w, canvas_h);
    if src.is_empty() || canvas_w == 0 || canvas_h == 0 {
        return canvas;
    }
    let (x, y, w, h) = fit_rect(src.w, src.h, canvas_w, canvas_h);
    let scaled = scale_bilinear(src, w, h);
    for row in 0..h {
        let dst_start = ((y + row) * canvas_w + x) * 4;
        let src_start = row * w * 4;
        canvas.px[dst_start..dst_start + w * 4]
            .copy_from_slice(&scaled.px[src_start..src_start + w * 4]);
    }
    canvas
}

/// Pack an RGBA8 image into `0x00RRGGBB` words (the layout `minifb`'s `update_with_buffer` takes).
pub fn to_window_words(img: &RgbaImage) -> Vec<u32> {
    img.px
        .chunks_exact(4)
        .map(|p| ((p[0] as u32) << 16) | ((p[1] as u32) << 8) | p[2] as u32)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_rect_letterboxes_wide_source() {
        // 16:9 into 4:3 window: full width, bar above and below.
        let (x, y, w, h) = fit_rect(1920, 1080, 800, 600);
        assert_eq!((x, w), (0, 800));
        assert_eq!(h, 450);
        assert_eq!(y, 75);
    }

    #[test]
    fn fit_rect_pillarboxes_tall_source() {
        // Portrait into landscape: full height, bars left and right.
        let (x, y, w, h) = fit_rect(1080, 1920, 800, 600);
        assert_eq!((y, h), (0, 600));
        assert_eq!(w, 338);
        assert_eq!(x, 231);
    }

    #[test]
    fn fit_rect_same_aspect_fills() {
        assert_eq!(fit_rect(640, 360, 1280, 720), (0, 0, 1280, 720));
    }

    #[test]
    fn fit_rect_is_centred_and_inside() {
        // 1000x400 (2.5:1) into 500x500 -> 500x200 centred vertically.
        let (x, y, w, h) = fit_rect(1000, 400, 500, 500);
        assert_eq!((x, y, w, h), (0, 150, 500, 200));
        assert!(x + w <= 500 && y + h <= 500);
    }

    #[test]
    fn scale_same_size_is_identity() {
        let mut img = RgbaImage::black(2, 2);
        img.px[0..4].copy_from_slice(&[10, 20, 30, 255]);
        assert_eq!(scale_bilinear(&img, 2, 2), img);
    }

    #[test]
    fn scale_solid_colour_stays_solid() {
        let mut img = RgbaImage::black(4, 4);
        for p in img.px.chunks_exact_mut(4) {
            p.copy_from_slice(&[200, 100, 50, 255]);
        }
        let out = scale_bilinear(&img, 7, 3);
        assert_eq!((out.w, out.h), (7, 3));
        for p in out.px.chunks_exact(4) {
            assert_eq!(p, &[200, 100, 50, 255]);
        }
    }

    #[test]
    fn letterbox_puts_source_inside_and_blacks_the_bars() {
        let mut src = RgbaImage::black(4, 4);
        for p in src.px.chunks_exact_mut(4) {
            p.copy_from_slice(&[255, 0, 0, 255]);
        }
        // 4:4 into 8:4 -> 4x4 centred: bars at x<2 and x>=6
        let canvas = letterbox_compose_to(&src, 8, 4);
        assert_eq!((canvas.w, canvas.h), (8, 4));
        let at = |x: usize, y: usize| canvas.pixel(x, y);
        assert_eq!(at(0, 0), [0, 0, 0, 255], "left bar is black");
        assert_eq!(at(2, 0), [255, 0, 0, 255], "picture starts at x=2");
        assert_eq!(at(5, 0), [255, 0, 0, 255]);
        assert_eq!(at(6, 0), [0, 0, 0, 255], "right bar is black");
    }

    #[test]
    fn window_words_are_0x00rrggbb() {
        let img = RgbaImage {
            w: 1,
            h: 1,
            px: vec![0x12, 0x34, 0x56, 0xff],
        };
        assert_eq!(to_window_words(&img), vec![0x0012_3456]);
    }

    #[test]
    fn empty_inputs_do_not_panic() {
        let src = RgbaImage::black(0, 0);
        assert_eq!(scale_bilinear(&src, 4, 4).w, 4);
        assert_eq!(letterbox_compose_to(&src, 4, 4).w, 4);
        assert_eq!(fit_rect(0, 0, 4, 4), (0, 0, 4, 4));
    }
}
