//! End-to-end encode + mux + decode round trips using a synthetic MediaSource (no ffmpeg needed).

use std::sync::Arc;

use rv_color::ColorInfo;
use rv_export::{AudioCodec, ExportError, ExportSettings, Format, Multiplexer, Progress, TimeRange, export};
use rv_frame::{AudioBuffer, VideoFrame};
use rv_media::{AudioStreamInfo, FrameRequest, MediaError, MediaInfo, MediaKind, MediaSource, SharedSource, VideoStreamInfo};
use rv_time::{FrameRate, Tick};

struct TestSource {
    info: MediaInfo,
    frames: usize,
}

impl TestSource {
    fn new(w: u32, h: u32, rate: FrameRate, frames: usize, audio: bool) -> Self {
        Self {
            info: MediaInfo {
                name: "synthetic".into(),
                kind: MediaKind::Movie,
                duration: rate.tick_of(frames as i64),
                video: Some(VideoStreamInfo {
                    width: w,
                    height: h,
                    frame_rate: rate,
                    par: (1, 1),
                    codec: "raw".into(),
                    pixel_format: "rgba8".into(),
                    color: ColorInfo::SRGB_FULL,
                    has_alpha: false,
                    bitrate: None,
                    hdr: None,
                    color_assumed: None,
                }),
                audio_streams: if audio {
                    vec![AudioStreamInfo {
                        sample_rate: 48_000,
                        channels: 1,
                        codec: "pcm".into(),
                        bits_per_sample: Some(16),
                    }]
                } else {
                    Vec::new()
                },
                container: "synthetic".into(),
                start_timecode: None,
                file_size: None,
            },
            frames,
        }
    }

    fn shared(self) -> SharedSource {
        Arc::new(self)
    }
}

impl MediaSource for TestSource {
    fn info(&self) -> &MediaInfo {
        &self.info
    }

    fn video_frame(&self, req: FrameRequest) -> Result<Arc<VideoFrame>, MediaError> {
        let i = self.info.frame_rate().frame_at(req.time).clamp(0, self.frames as i64 - 1);
        let (w, h) = (self.info.video.as_ref().map(|v| v.width).unwrap_or(64), self.info.video.as_ref().map(|v| v.height).unwrap_or(48));
        let mut px = vec![0u8; w as usize * h as usize * 4];
        // A coloured moving bar: deterministic and visually distinct across frames.
        let bar = (i as usize * 4) % w as usize;
        for y in 0..h as usize {
            for x in 0..w as usize {
                let o = (y * w as usize + x) * 4;
                px[o] = if x < bar { 220 } else { 24 };
                px[o + 1] = ((y * 5 + i as usize * 7) % 256) as u8;
                px[o + 2] = 60;
                px[o + 3] = 255;
            }
        }
        let mut f = VideoFrame::rgba8(w, h, px);
        f.pts = req.time;
        Ok(Arc::new(f))
    }

    fn audio(&self, start: i64, frames: usize, sample_rate: u32) -> Result<AudioBuffer, MediaError> {
        let mut ch = vec![0.0; frames];
        for (i, s) in ch.iter_mut().enumerate() {
            let t = (start + i as i64) as f64 / sample_rate as f64;
            *s = 0.25 * (2.0 * std::f64::consts::PI * 440.0 * t).sin() as f32;
        }
        Ok(AudioBuffer {
            sample_rate,
            channels: vec![ch],
        })
    }
}

fn temp_path(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("rv-export-{}-{name}", std::process::id()))
}

fn decode_bytes(path: &std::path::Path) -> SharedSource {
    let bytes = std::fs::read(path).expect("export wrote a file");
    let name = path.file_name().expect("file name").to_string_lossy().into_owned();
    rv_codecs::open_bytes(&name, Arc::from(bytes)).expect("exported media opens with the codec hub")
}

#[test]
fn h264_mp4_with_aac_roundtrip() {
    let src = TestSource::new(64, 48, FrameRate::FPS_24, 18, true).shared();
    let out = temp_path("h264.mp4");
    let settings = ExportSettings {
        path: out.to_string_lossy().into_owned(),
        format: Format::H264,
        crf: 18.0,
        ..Default::default()
    };
    let report = export(src, &settings, &Progress::default()).expect("H.264 export");
    assert_eq!(report.frames, 18);
    assert!(report.bytes > 1000);

    let decoded = decode_bytes(&out);
    let info = decoded.info();
    assert_eq!(info.video.as_ref().map(|v| (v.width, v.height)), Some((64, 48)));
    assert!(!info.audio_streams.is_empty(), "AAC track is present");
    let frame = decoded
        .video_frame(FrameRequest::full(FrameRate::FPS_24.tick_of(3)))
        .expect("decoded frame");
    assert_eq!((frame.width, frame.height), (64, 48));
    assert!(frame.to_rgba8().iter().any(|&v| v > 100), "picture is not blank");
    let audio = decoded.audio(0, 1024, 48_000).expect("decoded audio");
    assert!(audio.channels.iter().flatten().any(|s| s.abs() > 0.01), "audio is not silent");
    let _ = std::fs::remove_file(&out);
}

#[test]
fn prores_mov_with_pcm_roundtrip() {
    let src = TestSource::new(64, 48, FrameRate::FPS_24, 8, true).shared();
    let out = temp_path("prores.mov");
    let settings = ExportSettings {
        path: out.to_string_lossy().into_owned(),
        format: Format::ProRes,
        ..Default::default()
    };
    let report = export(src, &settings, &Progress::default()).expect("ProRes export");
    assert_eq!(report.frames, 8);
    let decoded = decode_bytes(&out);
    assert_eq!(decoded.info().video.as_ref().map(|v| (v.width, v.height)), Some((64, 48)));
    assert!(!decoded.info().audio_streams.is_empty(), "PCM track is present");
    let _ = std::fs::remove_file(&out);
}

#[test]
fn wav_audio_only_roundtrip() {
    let src = TestSource::new(64, 48, FrameRate::FPS_24, 24, true).shared();
    let out = temp_path("audio.wav");
    let settings = ExportSettings {
        path: out.to_string_lossy().into_owned(),
        format: Format::Wav,
        range: Some(TimeRange::new(Tick::ZERO, Tick::from_seconds_f64(0.5))),
        ..Default::default()
    };
    let report = export(src, &settings, &Progress::default()).expect("WAV export");
    assert_eq!(report.frames, 24_000, "0.5 s at 48 kHz = 24000 samples per channel");
    let bytes = std::fs::read(&out).expect("WAV written");
    assert_eq!(&bytes[..4], b"RIFF");
    assert_eq!(&bytes[8..12], b"WAVE");
    let _ = std::fs::remove_file(&out);
}

#[test]
fn cancellation_and_unsupported_effects_are_reported() {
    let src = TestSource::new(64, 48, FrameRate::FPS_24, 12, false).shared();
    let out = temp_path("cancelled.mp4");
    let progress = Progress::default();
    progress.cancel();
    let settings = ExportSettings {
        path: out.to_string_lossy().into_owned(),
        format: Format::H264,
        ..Default::default()
    };
    assert!(matches!(export(src, &settings, &progress), Err(ExportError::Cancelled)));

    let src = TestSource::new(64, 48, FrameRate::FPS_24, 4, true).shared();
    let mut loud = ExportSettings {
        path: out.to_string_lossy().into_owned(),
        format: Format::H264,
        ..Default::default()
    };
    loud.effects.loudness.enabled = true;
    let err = export(src, &loud, &Progress::default()).expect_err("loudness is unsupported");
    assert!(err.to_string().contains("loudness"), "{err}");
    let _ = std::fs::remove_file(&out);
}

#[test]
fn mov_multiplexer_and_explicit_audio_codec() {
    let src = TestSource::new(64, 48, FrameRate::FPS_24, 8, true).shared();
    let out = temp_path("h264-flac.mov");
    let settings = ExportSettings {
        path: out.to_string_lossy().into_owned(),
        format: Format::H264,
        multiplexer: Multiplexer::Mov,
        audio: rv_export::AudioSettings {
            codec: AudioCodec::Flac,
            ..Default::default()
        },
        ..Default::default()
    };
    let report = export(src, &settings, &Progress::default()).expect("MOV+FLAC export");
    assert_eq!(report.frames, 8);
    let decoded = decode_bytes(&out);
    assert!(!decoded.info().audio_streams.is_empty());
    let _ = std::fs::remove_file(&out);
}
