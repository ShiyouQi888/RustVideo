//! The per-frame picture pipeline shared by every export format: fetch the decoded frame at the
//! output time, fit it into the output frame (scale to fit / fill / stretch) and convert it to
//! straight sRGB RGBA8 for the encoder.

use rv_media::{FrameRequest, SharedSource};
use rv_render::{RgbaImage, fit_rect, scale_bilinear};
use rv_time::FrameRate;
use rayon::prelude::*;

use crate::settings::Scaling;
use crate::{ExportError, ExportSettings, Result, validate_frame_size};

/// The immutable part of an export: everything needed to produce one output frame.
pub(crate) struct Pipeline {
    source: SharedSource,
    /// Output frame rate (frame `f` is at `rate.tick_of(f)`).
    pub rate: FrameRate,
    pub w: u32,
    pub h: u32,
    scaling: Scaling,
    alpha: bool,
    limiter: Option<(f32, f32)>,
}

impl Pipeline {
    pub fn new(source: SharedSource, settings: &ExportSettings) -> Result<Self> {
        let info = source.info();
        let src_w = info.video.as_ref().map(|v| v.width).unwrap_or(0);
        let src_h = info.video.as_ref().map(|v| v.height).unwrap_or(0);
        let resolved = settings.resolve(src_w, src_h, info.frame_rate(), settings.audio.sample_rate.unwrap_or(48_000));
        validate_frame_size(resolved.width, resolved.height).map_err(ExportError::Unsupported)?;
        Ok(Pipeline {
            source,
            rate: resolved.rate,
            w: resolved.width,
            h: resolved.height,
            scaling: settings.scaling,
            alpha: settings.keeps_alpha(),
            limiter: settings.effects.video_limiter.enabled.then_some((
                settings.effects.video_limiter.min_percent,
                settings.effects.video_limiter.max_percent,
            )),
        })
    }

    pub fn source_info(&self) -> &rv_media::MediaInfo {
        self.source.info()
    }

    /// Output frame `f` as straight sRGB RGBA8 at the output size.
    pub fn frame(&self, f: i64) -> Result<(Vec<u8>, Vec<f32>)> {
        let t = self.rate.tick_of(f);
        let frame = self
            .source
            .video_frame(FrameRequest::full(t))
            .map_err(|e| ExportError::Encode(format!("decode at {:.3}s: {e}", t.seconds())))?;
        let src = RgbaImage::from_frame(&frame);
        let mut rgba = self.place(&src).px;
        if !self.alpha {
            for p in rgba.as_chunks_mut::<4>().0 {
                p[3] = 255;
            }
        }
        if let Some((lo, hi)) = self.limiter {
            limit_rgba8(&mut rgba, lo, hi);
        }
        Ok((rgba, Vec::new()))
    }

    /// Fit `src` into the `w × h` output frame according to [`Scaling`].
    fn place(&self, src: &RgbaImage) -> RgbaImage {
        let (w, h) = (self.w as usize, self.h as usize);
        if src.w == w && src.h == h {
            return src.clone();
        }
        let (x, y, sw, sh) = match self.scaling {
            Scaling::StretchToFill => (0, 0, w, h),
            Scaling::ScaleToFit => fit_rect(src.w, src.h, w, h),
            Scaling::ScaleToFill => {
                // Crop the source to the output aspect ratio around its centre, then scale.
                let src_aspect = src.w as f64 / src.h.max(1) as f64;
                let dst_aspect = w as f64 / h.max(1) as f64;
                let (cx, cy, cw, ch) = if src_aspect > dst_aspect {
                    let cw = ((src.h as f64 * dst_aspect).round() as usize).clamp(1, src.w);
                    ((src.w - cw) / 2, 0, cw, src.h)
                } else {
                    let ch = ((src.w as f64 / dst_aspect).round() as usize).clamp(1, src.h);
                    (0, (src.h - ch) / 2, src.w, ch)
                };
                let cropped = RgbaImage {
                    w: cw,
                    h: ch,
                    px: (0..ch)
                        .flat_map(|row| {
                            let off = ((cy + row) * src.w + cx) * 4;
                            src.px[off..off + cw * 4].iter().copied()
                        })
                        .collect(),
                };
                return scale_bilinear(&cropped, w, h);
            }
        };
        let scaled = scale_bilinear(src, sw, sh);
        let mut canvas = if self.alpha {
            RgbaImage { w, h, px: vec![0; w * h * 4] }
        } else {
            RgbaImage::black(w, h)
        };
        for row in 0..sh {
            let dst = ((y + row) * w + x) * 4;
            let src_off = row * sw * 4;
            canvas.px[dst..dst + sw * 4].copy_from_slice(&scaled.px[src_off..src_off + sw * 4]);
        }
        canvas
    }
}

/// Keep BT.709 luma of display-encoded RGBA8 inside [min, max] percent: above the ceiling the
/// pixel is scaled down, below the floor it is lifted (hue kept), then channels are clipped.
pub fn limit_rgba8(rgba: &mut [u8], min_percent: f32, max_percent: f32) {
    let (lo, hi) = (min_percent.clamp(0.0, 100.0) / 100.0, max_percent.clamp(0.0, 100.0) / 100.0);
    rgba.par_chunks_mut(4 * 1024).for_each(|chunk| {
        for p in chunk.as_chunks_mut::<4>().0 {
            let mut c = [p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0];
            limit_px(&mut c, lo, hi);
            for i in 0..3 {
                p[i] = (c[i] * 255.0).floor().clamp(0.0, 255.0) as u8;
            }
        }
    });
}

fn limit_px(c: &mut [f32; 3], lo: f32, hi: f32) {
    let y = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    if y > hi && y > 0.0 {
        let k = hi / y;
        c.iter_mut().for_each(|v| *v *= k);
    } else if y < lo {
        let d = lo - y;
        c.iter_mut().for_each(|v| *v += d);
    }
    c.iter_mut().for_each(|v| *v = v.clamp(0.0, hi.max(lo)));
}
