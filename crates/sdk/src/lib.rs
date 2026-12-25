//! Unified, host-friendly API for opening media and driving RustVideo playback.
//!
//! [`Sdk`] owns process-wide decoder registration and configuration. [`MediaHandle`] keeps a
//! source alive and provides metadata and exact frame/audio reads. [`PlaybackSession`] owns its
//! scheduler and optional audio device; call [`PlaybackSession::close`] (or drop it) to stop work
//! and release those resources.
//!
//! Playback sessions are driven by the host UI loop with [`PlaybackSession::tick`]. The session
//! and its audio output stay on the thread that created them; media handles and decoded frames can
//! be shared across threads.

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

use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

pub use rv_export::{
    ExportError, ExportPreset, ExportSettings, Format as ExportFormat, Progress as ExportProgress, Report as ExportReport, available as export_available,
    builtin_presets as export_presets,
};
pub use rv_frame::{AudioBuffer, VideoFrame};
pub use rv_media::{
    AudioStreamInfo, FrameRequest, MediaError, MediaInfo, MediaKind, MediaSource, SharedReader,
    SharedSource, VideoStreamInfo,
};
pub use rv_platform::Availability as HardwareAvailability;
pub use rv_playback::{LoopRange, TickOutcome};
pub use rv_time::{FrameRate, Tick, TimeRange};

#[derive(Debug, thiserror::Error)]
pub enum SdkError {
    #[error(transparent)]
    Media(#[from] MediaError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("audio output: {0}")]
    Audio(String),
    #[error("playback session is closed")]
    Closed,
    #[error("playback speed must be finite and non-zero")]
    InvalidSpeed,
    #[error("audio volume must be finite")]
    InvalidVolume,
    #[error(transparent)]
    Export(#[from] ExportError),
}

pub type Result<T> = std::result::Result<T, SdkError>;

/// Runtime defaults applied to every playback session created by an [`Sdk`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SdkConfig {
    /// Number of frame-prefetch workers per playback session.
    pub playback_workers: usize,
    /// Maximum decoded-frame cache size for each playback session.
    pub playback_cache_bytes: usize,
    /// Maximum file size read wholly into memory for formats without a random-access reader.
    pub max_fallback_read_bytes: u64,
}

impl Default for SdkConfig {
    fn default() -> Self {
        Self {
            playback_workers: 4,
            playback_cache_bytes: 256 << 20,
            max_fallback_read_bytes: 512 << 20,
        }
    }
}

/// Process-level RustVideo SDK facade.
#[derive(Clone, Debug)]
pub struct Sdk {
    config: SdkConfig,
    hardware: HardwareAvailability,
}

impl Default for Sdk {
    fn default() -> Self {
        Self::new()
    }
}

impl Sdk {
    /// Initialize platform decoding once and use the default playback budgets.
    pub fn new() -> Self {
        Self::with_config(SdkConfig::default())
    }

    /// Initialize platform decoding once with caller-provided playback budgets.
    pub fn with_config(config: SdkConfig) -> Self {
        static HARDWARE: OnceLock<HardwareAvailability> = OnceLock::new();
        let hardware = *HARDWARE.get_or_init(rv_platform::register);
        Self { config, hardware }
    }

    pub fn config(&self) -> SdkConfig {
        self.config
    }

    /// Hardware decoder availability detected during SDK initialization.
    pub fn hardware_availability(&self) -> HardwareAvailability {
        self.hardware
    }

    /// Open media from a path using random-access file reads where the container supports them.
    /// Large MP4/MOV and Matroska files are indexed without first loading the whole file.
    #[cfg(any(unix, windows))]
    pub fn open_path(&self, path: impl AsRef<Path>) -> Result<MediaHandle> {
        let path = path.as_ref();
        let reader = Arc::new(rv_media::reader::FileReader::open(path)?);
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        self.open_reader(name, reader)
    }

    /// Open a caller-owned byte reader. Useful for app-managed files, archives, and custom IO.
    pub fn open_reader(&self, name: impl AsRef<str>, reader: SharedReader) -> Result<MediaHandle> {
        let source = rv_media::reader::open_reader_within(
            name.as_ref(),
            reader,
            &rv_codecs::reader_openers(),
            &rv_codecs::openers(),
            self.config.max_fallback_read_bytes,
        )?;
        Ok(MediaHandle::new(source))
    }

    /// Open media bytes already held by the host.
    pub fn open_bytes(&self, name: impl AsRef<str>, bytes: Arc<[u8]>) -> Result<MediaHandle> {
        let source = rv_codecs::open_bytes(name.as_ref(), bytes)?;
        Ok(MediaHandle::new(source))
    }

    /// Wrap an application-provided source in the SDK handle API.
    pub fn from_source(&self, source: SharedSource) -> MediaHandle {
        MediaHandle::new(source)
    }

    /// Create a playback session with this SDK's worker and cache settings.
    pub fn create_playback(&self, media: &MediaHandle) -> PlaybackSession {
        PlaybackSession::new(media.clone(), self.config)
    }

    /// Encode and mux `media` to `settings.path` (blocking; call from a worker thread).
    /// Supports the built-in video codecs (H.264, ProRes, DNxHR, APV, Motion-JPEG), audio codecs
    /// (AAC, FLAC, MP3, PCM), MP4/MOV/MXF/WAV/AIFF, image sequences and GIF.
    pub fn export(&self, media: &MediaHandle, settings: &ExportSettings) -> Result<ExportReport> {
        self.export_with_progress(media, settings, &Arc::new(ExportProgress::default()))
    }

    /// [`Self::export`] with a shared [`ExportProgress`] the host can poll or cancel.
    pub fn export_with_progress(
        &self,
        media: &MediaHandle,
        settings: &ExportSettings,
        progress: &Arc<ExportProgress>,
    ) -> Result<ExportReport> {
        Ok(rv_export::export(media.source(), settings, progress)?)
    }
}

/// A reference-counted open media source. Dropping the last handle and playback session releases
/// its reader, decoder state, and source caches.
#[derive(Clone)]
pub struct MediaHandle {
    source: SharedSource,
    info: Arc<MediaInfo>,
}

impl std::fmt::Debug for MediaHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MediaHandle")
            .field("info", &self.info)
            .finish()
    }
}

impl MediaHandle {
    fn new(source: SharedSource) -> Self {
        let info = Arc::new(source.info().clone());
        Self { source, info }
    }

    pub fn info(&self) -> &MediaInfo {
        &self.info
    }

    /// Read a frame synchronously at media time. For UI playback, prefer a
    /// [`PlaybackSession`] so decoding happens on its scheduler workers.
    pub fn frame_at(&self, time: Tick) -> Result<Arc<VideoFrame>> {
        Ok(self.source.video_frame(FrameRequest::full(time))?)
    }

    pub fn frame(&self, request: FrameRequest) -> Result<Arc<VideoFrame>> {
        Ok(self.source.video_frame(request)?)
    }

    pub fn audio_at(
        &self,
        stream: usize,
        start_sample: i64,
        frames: usize,
        sample_rate: u32,
    ) -> Result<AudioBuffer> {
        Ok(self
            .source
            .audio_stream(stream, start_sample, frames, sample_rate)?)
    }

    pub fn source(&self) -> SharedSource {
        self.source.clone()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionState {
    Stopped,
    Playing,
    Paused,
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioOutputInfo {
    pub sample_rate: u32,
    pub channels: usize,
}

/// State returned to the host after one playback tick.
#[derive(Clone, Debug)]
pub struct PlaybackUpdate {
    pub state: SessionState,
    pub outcome: TickOutcome,
    pub playhead: Tick,
    pub frame: Option<Arc<VideoFrame>>,
    pub audio_clock_used: bool,
}

/// One host-driven playback session. It owns the scheduler, cache, and optional audio output.
pub struct PlaybackSession {
    media: Option<MediaHandle>,
    player: Option<rv_playback::Player>,
    state: SessionState,
    position: Tick,
    speed: f64,
    epoch: Instant,
    last_tick: Duration,
    audio_attached: bool,
    audio_info: Option<AudioOutputInfo>,
    audio_volume: f32,
}

impl PlaybackSession {
    fn new(media: MediaHandle, config: SdkConfig) -> Self {
        let player = rv_playback::Player::new(
            media.source(),
            config.playback_workers,
            config.playback_cache_bytes,
        );
        Self {
            media: Some(media),
            player: Some(player),
            state: SessionState::Stopped,
            position: Tick::ZERO,
            speed: 1.0,
            epoch: Instant::now(),
            last_tick: Duration::ZERO,
            audio_attached: false,
            audio_info: None,
            audio_volume: 1.0,
        }
    }

    pub fn state(&self) -> SessionState {
        self.state
    }

    pub fn media_info(&self) -> Option<&MediaInfo> {
        self.media.as_ref().map(MediaHandle::info)
    }

    pub fn position(&self) -> Tick {
        self.position
    }

    pub fn is_playing(&self) -> bool {
        self.state == SessionState::Playing
    }

    /// Attach the default audio device. Call before starting playback. Failure leaves the
    /// session usable with a wall-clock video playback.
    pub fn enable_default_audio(&mut self) -> Result<AudioOutputInfo> {
        self.ensure_open()?;
        if self.state == SessionState::Playing {
            return Err(SdkError::Audio(
                "attach audio before starting playback".into(),
            ));
        }
        if self.audio_attached {
            return self.audio_info.ok_or_else(|| {
                SdkError::Audio("audio output is attached without device information".into())
            });
        }
        let source = self.media.as_ref().ok_or(SdkError::Closed)?.source();
        let audio = rv_audio::MediaAudio::new(source).map_err(SdkError::Audio)?;
        audio.set_volume(self.audio_volume);
        let info = AudioOutputInfo {
            sample_rate: audio.output().sample_rate(),
            channels: audio.output().channels(),
        };
        self.player
            .as_mut()
            .ok_or(SdkError::Closed)?
            .attach_audio(Box::new(audio));
        self.audio_attached = true;
        self.audio_info = Some(info);
        Ok(info)
    }

    pub fn audio_output_info(&self) -> Option<AudioOutputInfo> {
        self.audio_info
    }

    pub fn audio_volume(&self) -> f32 {
        self.audio_volume
    }

    /// Set linear audio output gain from silence (0.0) to full level (1.0). The value is retained
    /// if the output device has not been attached yet.
    pub fn set_audio_volume(&mut self, volume: f32) -> Result<()> {
        self.ensure_open()?;
        if !volume.is_finite() {
            return Err(SdkError::InvalidVolume);
        }
        self.audio_volume = volume.clamp(0.0, 1.0);
        if let Some(player) = self.player.as_mut() {
            player.set_audio_volume(self.audio_volume);
        }
        Ok(())
    }

    /// Begin at `time` with the requested speed. Negative speed requests reverse playback.
    pub fn play_from(&mut self, time: Tick, speed: f64) -> Result<()> {
        self.ensure_open()?;
        if !speed.is_finite() || speed == 0.0 {
            return Err(SdkError::InvalidSpeed);
        }
        self.position = time;
        self.speed = speed;
        self.player
            .as_mut()
            .ok_or(SdkError::Closed)?
            .play(time, speed, false);
        self.state = SessionState::Playing;
        Ok(())
    }

    pub fn play(&mut self) -> Result<()> {
        self.play_from(self.position, self.speed)
    }

    pub fn pause(&mut self) -> Result<()> {
        self.ensure_open()?;
        if self.state == SessionState::Playing {
            let player = self.player.as_mut().ok_or(SdkError::Closed)?;
            self.position = player.clock().shown_playhead();
            player.stop();
            self.state = SessionState::Paused;
        }
        Ok(())
    }

    pub fn resume(&mut self) -> Result<()> {
        self.ensure_open()?;
        if self.state == SessionState::Paused {
            self.play_from(self.position, self.speed)?;
        }
        Ok(())
    }

    /// Stop at the current media position. Use [`Self::close`] to cancel work and release the
    /// session; use [`Self::play_from`] to start again from a chosen point.
    pub fn stop(&mut self) -> Result<()> {
        self.ensure_open()?;
        if let Some(player) = self.player.as_mut() {
            self.position = player.clock().shown_playhead();
            player.stop();
        }
        self.state = SessionState::Stopped;
        Ok(())
    }

    pub fn seek(&mut self, time: Tick) -> Result<()> {
        self.ensure_open()?;
        let player = self.player.as_mut().ok_or(SdkError::Closed)?;
        player.seek(time);
        self.position = player.clock().anchor_tick;
        Ok(())
    }

    pub fn set_loop(&mut self, range: Option<LoopRange>) -> Result<()> {
        self.ensure_open()?;
        self.player
            .as_mut()
            .ok_or(SdkError::Closed)?
            .set_loop(range);
        Ok(())
    }

    /// Advance playback from the host UI loop using an internal monotonic clock.
    pub fn tick(&mut self) -> Result<PlaybackUpdate> {
        let now = self.epoch.elapsed();
        self.tick_at(now)
    }

    /// Advance playback with a caller-provided monotonic timestamp, useful when the host already
    /// has a frame clock. Timestamps that move backwards are clamped to the last tick.
    pub fn tick_at(&mut self, now: Duration) -> Result<PlaybackUpdate> {
        self.ensure_open()?;
        let now = now.max(self.last_tick);
        self.last_tick = now;
        let player = self.player.as_mut().ok_or(SdkError::Closed)?;
        let outcome = player.tick(now.as_secs_f64(), None);
        if self.state == SessionState::Playing && outcome == TickOutcome::Stopped {
            self.position = player.clock().anchor_tick;
            self.state = SessionState::Stopped;
        } else if self.state == SessionState::Playing {
            self.position = player.clock().shown_playhead();
        }
        Ok(PlaybackUpdate {
            state: self.state,
            outcome,
            playhead: self.position,
            frame: player.current_frame(),
            audio_clock_used: player.clock().audio_clock,
        })
    }

    pub fn current_frame(&self) -> Option<Arc<VideoFrame>> {
        self.player
            .as_ref()
            .and_then(rv_playback::Player::current_frame)
    }

    pub fn scheduler_stats(&self) -> Option<(u64, u64, u64, u64, u64, u64)> {
        self.player.as_ref().map(|p| p.scheduler().stats())
    }

    /// Stop playback, cancel queued prefetch work, and release the session's media and audio
    /// resources. Safe to call more than once.
    pub fn close(&mut self) {
        if let Some(mut player) = self.player.take() {
            player.stop();
            player.scheduler().shutdown();
            drop(player);
        }
        self.media.take();
        self.audio_attached = false;
        self.audio_info = None;
        self.state = SessionState::Closed;
    }

    /// Cancel work and wait until decoder workers have exited before returning. This can block
    /// while an active decoder request unwinds; use [`Self::close`] from a latency-sensitive UI.
    pub fn close_and_wait(&mut self) {
        if let Some(mut player) = self.player.take() {
            player.stop();
            player.scheduler().shutdown_and_wait();
            drop(player);
        }
        self.media.take();
        self.audio_attached = false;
        self.audio_info = None;
        self.state = SessionState::Closed;
    }

    fn ensure_open(&self) -> Result<()> {
        if self.state == SessionState::Closed {
            Err(SdkError::Closed)
        } else {
            Ok(())
        }
    }
}

impl Drop for PlaybackSession {
    fn drop(&mut self) {
        self.close();
    }
}
