//! The export audio path: read the source's audio at the output sample rate and fold it to the
//! output channel layout, in one-second chunks so memory stays flat however long the export is.
//!
//! Unlike the upstream editor export there is no timeline mix, loudness measurement or look-ahead
//! limiter here: RustVideo exports the audio of one [`rv_media::MediaSource`]. If loudness
//! normalization is requested, [`AudioOut::new`] reports [`ExportError::Unsupported`] rather than
//! silently ignoring it.

use rv_media::{MediaError, SharedSource};
use rv_time::TimeRange;

use crate::{ExportError, ExportSettings, Result};

pub(crate) struct AudioOut {
    source: SharedSource,
    pub sr: u32,
    pub channels: usize,
    /// Next sample to hand out.
    pub out: i64,
    /// End of the range in samples (input past it is silence).
    end: i64,
}

impl AudioOut {
    pub fn new(source: SharedSource, settings: &ExportSettings, range: TimeRange, sr: u32) -> Result<Self> {
        if settings.effects.loudness.enabled {
            return Err(ExportError::Unsupported(
                "loudness normalization is not available in RustVideo export".into(),
            ));
        }
        let channels = settings.audio.channels.clamp(1, 6) as usize;
        let start = range.start.to_units_floor(sr.max(1) as i64);
        let end = range.end().to_units_floor(sr.max(1) as i64);
        Ok(AudioOut {
            source,
            sr: sr.max(1),
            channels,
            out: start,
            end,
        })
    }

    /// Mix `n` samples from `pos`, folded to the output channels (silence past the range end).
    fn mix(&self, pos: i64, n: usize) -> Vec<Vec<f32>> {
        let real = (self.end - pos).clamp(0, n as i64) as usize;
        let decoded = if real > 0 {
            match self.source.audio(pos, real, self.sr) {
                Ok(buf) => buf.channels,
                Err(MediaError::NoStream(_)) => Vec::new(),
                Err(e) => {
                    log::debug!("export audio decode failed at sample {pos}: {e}");
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        };
        fold_channels(decoded, self.channels, n)
    }

    /// Output samples up to `until` (exclusive), planar; None when there is nothing new.
    pub fn pull(&mut self, until: i64) -> Option<Vec<Vec<f32>>> {
        let until = until.min(self.end);
        if until <= self.out {
            return None;
        }
        let n = (until - self.out) as usize;
        let buf = self.mix(self.out, n);
        self.out = until;
        Some(buf)
    }

    /// Output samples still to come (per channel).
    pub fn remaining(&self) -> u64 {
        u64::try_from(self.end.saturating_sub(self.out)).unwrap_or(0)
    }

    /// Everything still to come (to the end of the range).
    pub fn rest(&mut self) -> Option<Vec<Vec<f32>>> {
        let end = self.end;
        self.pull(end)
    }
}

/// Map a decoded planar buffer onto `out_ch` output channels, padded/truncated to `n` frames.
/// Channel order for 5.1 is L, R, C, LFE, Ls, Rs.
pub(crate) fn fold_channels(src: Vec<Vec<f32>>, out_ch: usize, n: usize) -> Vec<Vec<f32>> {
    let in_ch = src.len();
    let get = |c: usize, i: usize| src.get(c).and_then(|ch| ch.get(i)).copied().unwrap_or(0.0);
    let mut out = vec![vec![0.0; n]; out_ch];
    for i in 0..n {
        for c in 0..out_ch {
            out[c][i] = match (in_ch, out_ch) {
                (0, _) => 0.0,
                (1, 1) => get(0, i),
                (1, _) => get(0, i), // mono spreads to every channel
                (_, 1) => {
                    let mut sum = 0.0;
                    for s in 0..in_ch {
                        sum += get(s, i);
                    }
                    sum / in_ch as f32
                }
                (6, 2) => {
                    // ITU-R BS.775 front/rear downmix
                    let k = std::f32::consts::FRAC_1_SQRT_2;
                    if c == 0 {
                        get(0, i) + k * get(2, i) + k * get(4, i)
                    } else {
                        get(1, i) + k * get(2, i) + k * get(5, i)
                    }
                }
                (2, 6) => get(c.min(1), i),
                _ => get(c % in_ch, i),
            };
        }
    }
    out
}

/// Interleave planar samples.
pub(crate) fn interleave(planar: &[Vec<f32>]) -> Vec<f32> {
    let n = planar.first().map_or(0, Vec::len);
    let mut out = Vec::with_capacity(n * planar.len());
    for i in 0..n {
        for c in planar {
            out.push(c.get(i).copied().unwrap_or(0.0));
        }
    }
    out
}

#[cfg(test)]
mod bounds_tests {
    use super::*;

    #[test]
    fn ragged_audio_planes_keep_channel_positions_without_panicking() {
        assert_eq!(interleave(&[vec![1.0, 2.0], vec![3.0]]), vec![1.0, 3.0, 2.0, 0.0]);
        assert!(interleave(&[]).is_empty());
    }

    #[test]
    fn mono_spreads_and_stereo_folds_to_mono() {
        let mono = fold_channels(vec![vec![0.25, 0.5]], 2, 2);
        assert_eq!(mono, vec![vec![0.25, 0.5], vec![0.25, 0.5]]);
        let folded = fold_channels(vec![vec![0.2, 0.4], vec![0.6, 0.8]], 1, 2);
        assert_eq!(folded, vec![vec![0.4, 0.6]]);
    }
}
