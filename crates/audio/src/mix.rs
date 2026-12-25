//! Mixes a [`MediaSource`]'s audio stream for the device, and wraps a cpal output as the
//! playback engine's [`AudioOutput`].
//!
//! The mixer is the same shape as upstream's `playback_mix`: `mix(cursor, buf, channels)` fills
//! interleaved `f32` frames starting at output sample `cursor` (at the device rate). The source
//! resamples and maps channels; this module only interleaves and fills unmatched channels.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use rv_media::SharedSource;
use rv_playback::AudioOutput;
use rv_playback::clock::ClockSource;
use rv_time::Tick;

use crate::cpal_out::CpalOut;
use crate::play_ahead::{self, AudioStats};

/// Build the mixer for `source` at device sample rate `rate`. The returned closure takes the
/// output cursor (samples at `rate`) and fills the interleaved buffer; a source with no audio
/// stream, or a decode error, produces silence for that block.
pub fn source_mix(
    source: SharedSource,
    rate: u32,
) -> impl FnMut(i64, &mut [f32], usize) + Send + 'static {
    let has_audio = source.info().has_audio();
    move |cursor: i64, buf: &mut [f32], ch: usize| {
        let ch = ch.max(1);
        let frames = buf.len() / ch;
        if frames == 0 {
            return;
        }
        buf.fill(0.0);
        if !has_audio {
            return;
        }
        match source.audio(cursor, frames, rate) {
            Ok(ab) => {
                let src_ch = ab.channels.len();
                let n = ab.frames().min(frames);
                if src_ch == 1 && ch > 1 {
                    // Mono source plays on every device channel.
                    for i in 0..n {
                        let v = ab.channels[0][i];
                        for c in 0..ch {
                            buf[i * ch + c] = v;
                        }
                    }
                } else {
                    for i in 0..n {
                        for c in 0..ch.min(src_ch) {
                            buf[i * ch + c] = ab.channels[c][i];
                        }
                    }
                }
            }
            Err(e) => log::debug!("audio decode failed at sample {cursor}: {e}"),
        }
    }
}

/// A real audio output playing one media source's audio. Implements [`AudioOutput`] so a
/// [`rv_playback::Player`] can start it at preroll end and read its played-frames [`ClockSource`].
pub struct MediaAudio {
    source: SharedSource,
    out: CpalOut,
    stats: Arc<AudioStats>,
    volume: Arc<AtomicU32>,
}

impl MediaAudio {
    /// Open the default output device. Fails when the media has no audio stream, or no device
    /// can be opened (the caller then plays silently on the wall clock).
    pub fn new(source: SharedSource) -> Result<Self, String> {
        if !source.info().has_audio() {
            return Err("media has no audio stream".into());
        }
        let out = CpalOut::new()?;
        Ok(Self {
            source,
            out,
            stats: Arc::new(AudioStats::default()),
            volume: Arc::new(AtomicU32::new(1.0f32.to_bits())),
        })
    }

    pub fn output(&self) -> &CpalOut {
        &self.out
    }

    pub fn stats(&self) -> &Arc<AudioStats> {
        &self.stats
    }

    pub fn set_volume(&self, volume: f32) {
        let volume = if volume.is_finite() {
            volume.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.volume.store(volume.to_bits(), Ordering::Relaxed);
    }

    pub fn volume(&self) -> f32 {
        f32::from_bits(self.volume.load(Ordering::Relaxed))
    }
}

impl ClockSource for MediaAudio {
    fn played_frames(&self) -> Option<u64> {
        self.out.played_frames()
    }
    fn sample_rate(&self) -> u32 {
        self.out.sample_rate()
    }
}

impl AudioOutput for MediaAudio {
    fn start_at(&mut self, start_tick: Tick) -> Result<u32, String> {
        let rate = self.out.sample_rate();
        let channels = self.out.channels();
        let start = start_tick.to_units_floor(i64::from(rate));
        let mut mix = source_mix(self.source.clone(), rate);
        let volume = self.volume.clone();
        let fill_mix = move |cursor: i64, buf: &mut [f32], channels: usize| {
            mix(cursor, buf, channels);
            let gain = f32::from_bits(volume.load(Ordering::Relaxed));
            if gain != 1.0 {
                for sample in buf {
                    *sample *= gain;
                }
            }
        };
        let fill = play_ahead::spawn(fill_mix, start, rate, channels, self.stats.clone());
        self.out.start(fill)
    }

    fn stop(&mut self) {
        self.out.stop();
    }

    fn set_volume(&mut self, volume: f32) {
        MediaAudio::set_volume(self, volume);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rv_frame::{AudioBuffer, VideoFrame};
    use rv_media::{AudioStreamInfo, FrameRequest, MediaInfo, MediaKind, MediaSource};
    use std::sync::Arc as StdArc;

    struct ToneSource {
        info: MediaInfo,
        mono: bool,
    }

    impl MediaSource for ToneSource {
        fn info(&self) -> &MediaInfo {
            &self.info
        }
        fn video_frame(&self, _: FrameRequest) -> rv_media::Result<StdArc<VideoFrame>> {
            Err(rv_media::MediaError::NoStream("video"))
        }
        fn audio(
            &self,
            start: i64,
            frames: usize,
            sample_rate: u32,
        ) -> rv_media::Result<AudioBuffer> {
            let ch = if self.mono { 1 } else { 2 };
            let data: Vec<Vec<f32>> = (0..ch)
                .map(|c| {
                    (0..frames)
                        .map(|i| (start as usize + i + c * 10_000) as f32 * 0.001)
                        .collect()
                })
                .collect();
            Ok(AudioBuffer {
                sample_rate,
                channels: data,
            })
        }
    }

    fn source(mono: bool) -> SharedSource {
        let info = MediaInfo {
            name: "tone".into(),
            kind: MediaKind::AudioOnly,
            duration: Tick::from_seconds_f64(2.0),
            video: None,
            audio_streams: vec![AudioStreamInfo {
                sample_rate: 48_000,
                channels: if mono { 1 } else { 2 },
                codec: "pcm".into(),
                bits_per_sample: None,
            }],
            container: "test".into(),
            start_timecode: None,
            file_size: None,
        };
        StdArc::new(ToneSource { info, mono })
    }

    #[test]
    fn stereo_source_interleaves_into_the_device_buffer() {
        let src = source(false);
        let mut mix = source_mix(src, 48_000);
        let mut buf = [0.0f32; 8]; // 4 frames stereo
        mix(100, &mut buf, 2);
        // frame 0: L = 100*0.001, R = 10100*0.001
        assert!((buf[0] - 0.100).abs() < 1e-6, "{buf:?}");
        assert!((buf[1] - 10.100).abs() < 1e-6, "{buf:?}");
        assert!((buf[2] - 0.101).abs() < 1e-6, "{buf:?}");
    }

    #[test]
    fn mono_source_spreads_to_all_device_channels() {
        let src = source(true);
        let mut mix = source_mix(src, 48_000);
        let mut buf = [0.0f32; 8]; // 4 frames stereo
        mix(10, &mut buf, 2);
        assert!((buf[0] - 0.010).abs() < 1e-6);
        assert_eq!(buf[0], buf[1], "mono plays on both channels");
    }

    #[test]
    fn source_without_audio_fills_silence() {
        let info = MediaInfo {
            name: "video-only".into(),
            kind: MediaKind::Movie,
            duration: Tick::from_seconds_f64(1.0),
            video: None,
            audio_streams: vec![],
            container: "test".into(),
            start_timecode: None,
            file_size: None,
        };
        struct NoAudio(MediaInfo);
        impl MediaSource for NoAudio {
            fn info(&self) -> &MediaInfo {
                &self.0
            }
            fn video_frame(&self, _: FrameRequest) -> rv_media::Result<StdArc<VideoFrame>> {
                Err(rv_media::MediaError::NoStream("video"))
            }
            fn audio(&self, _: i64, _: usize, _: u32) -> rv_media::Result<AudioBuffer> {
                Err(rv_media::MediaError::NoStream("audio"))
            }
        }
        let src: SharedSource = StdArc::new(NoAudio(info));
        let mut mix = source_mix(src, 48_000);
        let mut buf = [9.0f32; 4];
        mix(0, &mut buf, 2);
        assert_eq!(buf, [0.0; 4]);
    }

    #[test]
    fn start_sample_is_tick_converted_at_device_rate() {
        let t = Tick::from_seconds_f64(1.5);
        assert_eq!(t.to_units_floor(48_000), 72_000);
    }
}
