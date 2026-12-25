//! Export: encode and mux a [`rv_media::SharedSource`] to a file.
//!
//! Frames are decoded in parallel batches, then encoded and muxed in order; audio is pulled from
//! the source's audio stream and interleaved. Progress and cancel are shared atomics so a host UI
//! can observe and cancel jobs.
//!
//! Video encoders implement [`VideoEncoder`]; built in are H.264, Apple ProRes, Avid DNxHR, APV
//! and Motion-JPEG (MP4/MOV/MXF). Audio encoders implement [`AudioEncoder`]; built in are AAC,
//! FLAC, MP3 and PCM (WAV / AIFF). Still image sequences (PNG, TIFF, BMP, JPEG, Targa, DPX,
//! OpenEXR) and GIF are also available.
//!
//! [`ExportSettings`] carries every export setting (frame size, rate, bitrate, audio format,
//! multiplexer, metadata); [`presets`] defines the built-in presets.

#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::unimplemented,
        clippy::todo,
        clippy::unreachable
    )
)]

use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use rayon::prelude::*;
use rv_isobmff::SampleEntry;
pub use rv_time::{FrameRate, Tick, TimeRange};
use serde::{Deserialize, Serialize};

mod aac_out;
mod audio_out;
mod convert;
mod encoders;
mod format;
mod job;
mod mp3_out;
mod mxf_out;
mod output;
mod pace;
mod pcm;
mod pipeline;
mod presets;
mod raster;
mod registry;
mod run;
mod stats;
mod still_encode;

pub mod settings;

pub use convert::{
    Matrix, Planes444, rgba_to_yuv420_8, rgba_to_yuv420_10, rgba_to_yuv422_10, rgbf_to_yuv420_8, rgbf_to_yuv420_10, rgbf_to_yuv422_10, to_yuv444_10,
};
pub(crate) use encoders::FlacAudio;
pub use encoders::{apv_profile, dnx_profile, prores_profile};
pub(crate) use format::validate_frame_size;
pub use format::{ColorSignal, DEFAULT_CRF, ExportSettings, Format, H264Pass};
pub use job::{Exporter, Step, stepped};
pub(crate) use output::Out;
pub use output::{OutputSink, path_is_file};
pub use pcm::{image_sequence_path, write_aiff, write_wav};
pub use pipeline::limit_rgba8;
pub use presets::{ExportPreset, builtin_presets, find_builtin, preset_key};
pub use registry::{
    AudioEncoder, AudioEncoderFactory, EncodedPacket, EncoderFactory, EncoderFrame, PrepareAhead, VideoEncoder, available, encoder_registered,
    hdr_available, register_audio_encoder, register_encoder, register_format_probe, register_hdr_probe,
};
use registry::{audio_factories, video_factories};
pub use run::{export, export_range, frame_span, validate_range};
pub use settings::*;
pub use stats::{HwEncodeStats, Stage, hw_encode_stats, note_hw_encode_declined, note_hw_encode_declined_by, note_hw_encode_frame, note_hw_encode_session, note_stage, stage_times, timed};
pub(crate) use stats::take_hw_encode_decline;
pub use still_encode::{encode_png, encode_still, encode_still_with, encode_still_with_quality};

#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("I/O: {0}")]
    Io(String),
    #[error("encode: {0}")]
    Encode(String),
    #[error("cancelled")]
    Cancelled,
}

pub type Result<T> = std::result::Result<T, ExportError>;

/// Shared progress/cancel state of an export job.
#[derive(Default)]
pub struct Progress {
    pub done: AtomicU64,
    pub total: AtomicU64,
    pub cancel: AtomicBool,
    pub finished: AtomicBool,
    pub status: Mutex<String>,
    pub error: Mutex<Option<String>>,
    /// Readings of `done` over time, for [`Progress::eta`].
    pace: Mutex<pace::Pace>,
}

impl Progress {
    pub fn fraction(&self) -> f32 {
        let t = self.total.load(Ordering::Relaxed).max(1);
        self.done.load(Ordering::Relaxed) as f32 / t as f32
    }

    /// Estimated time left from the job's speed over the last 15 seconds.
    pub fn eta(&self) -> Option<std::time::Duration> {
        self.eta_at(web_time::Instant::now())
    }

    /// [`Progress::eta`] at a given time (tests, and hosts with a clock of their own).
    pub fn eta_at(&self, now: web_time::Instant) -> Option<std::time::Duration> {
        let (done, total) = (self.done.load(Ordering::Relaxed), self.total.load(Ordering::Relaxed));
        let mut pace = self.pace.lock().unwrap_or_else(PoisonError::into_inner);
        pace.observe(now, done);
        if self.finished.load(Ordering::Relaxed) || done >= total {
            return None;
        }
        pace.eta(total - done)
    }

    pub fn set_status(&self, s: impl Into<String>) {
        *self.status.lock().unwrap_or_else(PoisonError::into_inner) = s.into();
    }

    pub fn status(&self) -> String {
        self.status.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct Report {
    pub path: String,
    pub frames: u64,
    pub seconds: f64,
    pub bytes: u64,
    pub render_fps: f64,
    /// Further files written besides `path` (MXF OP-Atom audio files).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub extra_files: Vec<String>,
    /// The video encoder that ran ("software" for the built-in encoders). `None` for exports
    /// without one (audio, image sequences, GIF).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encoder: Option<String>,
    /// Warnings about how the export ran (e.g. a hardware encoder declining the job).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}
