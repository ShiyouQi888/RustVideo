//! A headless player: ties the frame scheduler and the playback clock together.
//!
//! The caller drives it with `tick(now, audio)` once per refresh, supplies an optional audio
//! clock source, and receives the frame to display through [`Player::current_frame`]. There is no
//! window, no `egui`, no project model: the player consumes a single [`SharedSource`] and can be
//! embedded in any renderer, CLI or automation interface.

use std::sync::Arc;

use rv_frame::VideoFrame;
use rv_media::SharedSource;
use rv_media::cancel::Context;
use rv_time::{FrameRate, Tick};

use crate::clock::{AUDIO_RETRY_S, AudioOutput, ClockSource, PlaybackClock};
use crate::scheduler::{FrameKey, FrameScheduler, PREROLL_FRAMES, PREROLL_TIMEOUT_S};

/// Transport state reported to the caller after each tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TickOutcome {
    /// Still in preroll; the clock has not started and the caller should keep the previous frame.
    Preroll,
    /// Playing; a new playhead is available.
    Playing,
    /// Reached the out point and stopped (or looped back to the in point).
    Stopped,
}

/// Loop range, in frames. `None` means no loop.
#[derive(Clone, Copy, Debug)]
pub struct LoopRange {
    pub in_frame: i64,
    pub out_frame: i64,
}

/// A headless player over one media source.
pub struct Player {
    source: SharedSource,
    rate: FrameRate,
    /// Total number of frames in the media (used for preroll and the default out point).
    frame_count: i64,
    scheduler: FrameScheduler,
    clock: PlaybackClock,
    loop_range: Option<LoopRange>,
    /// Optional stop point in ticks; playback stops when the playhead reaches it going forward.
    stop_at: Option<Tick>,
    /// The last frame the caller fetched via `current_frame`.
    last_key: Option<FrameKey>,
    /// Whether an audio device will drive the clock once preroll ends.
    has_audio: bool,
    /// Optional real audio output, started when the preroll ends.
    audio: Option<Box<dyn AudioOutput>>,
    /// Whether the attached audio output is currently running and driving the clock.
    audio_running: bool,
}

impl Player {
    pub fn new(source: SharedSource, workers: usize, cache_budget: usize) -> Self {
        let info = source.info();
        let rate = info.frame_rate();
        let frame_count = info
            .video
            .as_ref()
            .map(|_| {
                let d = info.duration.seconds() * rate.as_f64();
                d.round().max(0.0) as i64
            })
            .unwrap_or(0);
        Self {
            source,
            rate,
            frame_count,
            scheduler: FrameScheduler::new(workers, cache_budget),
            clock: PlaybackClock::default(),
            loop_range: None,
            stop_at: None,
            last_key: None,
            has_audio: false,
            audio: None,
            audio_running: false,
        }
    }

    /// Attach a real audio output. The player starts it when preroll ends and then reads its
    /// played-frames clock instead of the external `audio` argument of `tick`.
    pub fn attach_audio(&mut self, mut audio: Box<dyn AudioOutput>) {
        audio.stop();
        self.audio = Some(audio);
        self.audio_running = false;
    }

    pub fn has_audio_output(&self) -> bool {
        self.audio.is_some()
    }

    pub fn set_audio_volume(&mut self, volume: f32) -> bool {
        let Some(audio) = self.audio.as_mut() else {
            return false;
        };
        audio.set_volume(volume.clamp(0.0, 1.0));
        true
    }

    pub fn frame_rate(&self) -> FrameRate {
        self.rate
    }
    pub fn frame_count(&self) -> i64 {
        self.frame_count
    }
    pub fn clock(&self) -> &PlaybackClock {
        &self.clock
    }
    pub fn clock_mut(&mut self) -> &mut PlaybackClock {
        &mut self.clock
    }
    pub fn scheduler(&self) -> &FrameScheduler {
        &self.scheduler
    }
    pub fn is_playing(&self) -> bool {
        self.clock.playing
    }

    pub fn set_loop(&mut self, range: Option<LoopRange>) {
        self.loop_range = range;
    }
    pub fn set_stop_at(&mut self, at: Option<Tick>) {
        self.stop_at = at;
    }

    /// Start playback from `playhead` at `speed` (1.0 = real time, negative = reverse).
    pub fn play(&mut self, playhead: Tick, speed: f64, has_audio: bool) {
        if let Some(a) = self.audio.as_mut() {
            a.stop();
        }
        self.audio_running = false;
        self.clock.play(playhead, speed);
        self.clock.anchor_tick = self.rate.snap(playhead);
        // Audio starts once preroll ends; `has_audio` is remembered in end_preroll.
        self.has_audio = has_audio;
    }

    pub fn stop(&mut self) {
        self.clock.stop();
        self.scheduler.stop_prefetch();
        if let Some(a) = self.audio.as_mut() {
            a.stop();
        }
        self.audio_running = false;
    }

    /// Seek: move the playhead and request the exact frame at the new position. While stopped
    /// this fills the cache so the first frame shows immediately; while playing the clock is
    /// re-anchored so video follows the new position.
    pub fn seek(&mut self, time: Tick) {
        let t = self.rate.snap(time);
        self.clock.anchor_tick = t;
        self.clock.smooth_playhead = None;
        let frame = (t.seconds() * self.rate.as_f64()).round() as i64;
        let key = FrameKey::new(frame, 1.0);
        self.last_key = Some(key);
        self.scheduler.request(
            key,
            self.source.clone(),
            t,
            0,
            false,
            None,
            Context::current(),
        );
        // Playing on the audio clock: the device must restart at the new position, or the clock
        // would keep counting samples from the old cursor. On failure the clock falls back to
        // wall time (audio_clock false), which `tick` already handles.
        if self.clock.playing && self.clock.audio_clock && self.audio.is_some() {
            let started = match self.audio.as_mut().map(|a| a.start_at(t)) {
                Some(Ok(_)) => {
                    self.audio_running = true;
                    // The device restarted its counter: resync the stall watch on the next reading.
                    self.clock.audio_seen = (u64::MAX, 0.0);
                    true
                }
                Some(Err(e)) => {
                    log::warn!("audio restart after seek failed: {e}");
                    if let Some(a) = self.audio.as_mut() {
                        a.stop();
                    }
                    self.audio_running = false;
                    false
                }
                None => false,
            };
            self.clock.audio_clock = started;
        }
    }

    /// Advance one pass. `now` is wall time in seconds (monotonic), `audio` the optional device
    /// clock. Returns what happened and updates the playhead.
    pub fn tick(&mut self, now: f64, audio: Option<&dyn ClockSource>) -> TickOutcome {
        // Preroll: request the gate frames and wait until they are ready (or timeout). The clock
        // stays anchored so the first frames are not due before a decoder produced them.
        if let Some(since) = self.clock.preroll {
            let since = if since < 0.0 { now } else { since };
            self.clock.preroll = Some(since);
            self.schedule(now, true);
            let ready = self.clock.preroll_ready || now - since >= PREROLL_TIMEOUT_S;
            if ready {
                // Preroll is done: start the attached audio device at the anchored playhead, so
                // the sound card is the clock from the very first advance.
                let started = match self.audio.as_mut() {
                    Some(a) => match a.start_at(self.clock.anchor_tick) {
                        Ok(_) => {
                            self.audio_running = true;
                            true
                        }
                        Err(e) => {
                            log::warn!("audio output failed to start: {e}");
                            self.audio_running = false;
                            false
                        }
                    },
                    None => self.has_audio,
                };
                self.clock.end_preroll(now, started);
            } else {
                return TickOutcome::Preroll;
            }
        }
        if !self.clock.playing {
            return TickOutcome::Stopped;
        }
        self.schedule(now, false);

        // Retry a device that failed or stalled while playing; the clock scheduled the retry.
        if !self.clock.audio_clock
            && self.clock.audio_retry_at > 0.0
            && now >= self.clock.audio_retry_at
            && self.audio.is_some()
        {
            self.clock.audio_retry_at = now + AUDIO_RETRY_S;
            if let Some(a) = self.audio.as_mut() {
                match a.start_at(self.clock.anchor_tick) {
                    Ok(_) => {
                        self.audio_running = true;
                        self.clock.audio_clock = true;
                        self.clock.audio_seen = (0, now);
                        self.clock.anchor_time = now;
                    }
                    Err(e) => log::debug!("audio output retry failed: {e}"),
                }
            }
        }

        let playhead = {
            let clock_src: Option<&dyn ClockSource> =
                if self.audio_running && self.clock.audio_clock {
                    self.audio.as_deref().map(|a| a as &dyn ClockSource)
                } else {
                    audio
                };
            self.clock.advance(now, clock_src)
        };
        if self.audio_running && !self.clock.audio_clock {
            // The device lost its clock (error or stall): stop it; the clock already fell back
            // to wall time and set the retry deadline.
            if let Some(a) = self.audio.as_mut() {
                a.stop();
            }
            self.audio_running = false;
        }
        let dur = self.rate.tick_of(self.frame_count.max(0));
        let (lo, hi) = match self.loop_range {
            Some(r) => (
                self.rate.tick_of(r.in_frame),
                self.rate.tick_of(r.out_frame + 1),
            ),
            None => (Tick::ZERO, dur),
        };
        let speed = self.clock.speed;
        if let Some(stop) = self.stop_at.filter(|e| speed > 0.0 && playhead >= *e) {
            self.clock.anchor_tick = stop;
            self.stop();
            return TickOutcome::Stopped;
        }
        if playhead >= hi && speed > 0.0 {
            if self.loop_range.is_some() {
                self.clock.anchor_tick = lo;
                self.clock.anchor_time = now;
                self.clock.smooth_playhead = None;
                // The clock restarted from `lo`: restart audio at `lo` so it stays in sync.
                if let Some(a) = self.audio.as_mut() {
                    match a.start_at(lo) {
                        Ok(_) => {
                            self.audio_running = true;
                            self.clock.audio_clock = true;
                            self.clock.audio_seen = (0, now);
                        }
                        Err(e) => {
                            log::warn!("audio restart on loop failed: {e}");
                            a.stop();
                            self.audio_running = false;
                            self.clock.audio_clock = false;
                        }
                    }
                }
            } else {
                self.clock.anchor_tick = hi - self.rate.frame_duration();
                self.stop();
                return TickOutcome::Stopped;
            }
        } else if playhead <= Tick::ZERO && speed < 0.0 {
            self.clock.anchor_tick = Tick::ZERO;
            self.stop();
            return TickOutcome::Stopped;
        }
        TickOutcome::Playing
    }

    fn schedule(&mut self, now: f64, preroll: bool) {
        let playhead = self.clock.anchor_tick;
        let frame = (playhead.seconds() * self.rate.as_f64()).round() as i64;
        let key = FrameKey::new(frame, 1.0);
        let context = Context::current();
        self.scheduler.schedule_playback(
            key,
            self.source.clone(),
            self.rate,
            self.clock.speed,
            preroll,
            context,
        );
        self.last_key = Some(key);
        let _ = now;
    }

    /// The frame to display now: the exact decoded frame if ready, otherwise the nearest one the
    /// scheduler already has (so playback never flashes empty). `dir` picks older frames going
    /// forward, newer ones going backward.
    pub fn current_frame(&self) -> Option<Arc<VideoFrame>> {
        let key = self.last_key?;
        if let Some(f) = self.scheduler.cached(key) {
            return Some(f);
        }
        let dir = if self.clock.speed < 0.0 { -1 } else { 1 };
        for back in 1..=PREROLL_FRAMES {
            let f = key.frame - back * dir;
            if f < 0 {
                break;
            }
            if let Some(frame) = self.scheduler.cached(FrameKey { frame: f, ..key }) {
                return Some(frame);
            }
        }
        None
    }

    /// Mark the next `PREROLL_FRAMES` gate frames as ready from outside (e.g. a caller that
    /// pre-decoded them). Normally the scheduler fills these; this is a test hook.
    pub fn preroll_gate_ready(&mut self) {
        self.clock.preroll_ready = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rv_frame::AudioBuffer;
    use rv_media::{FrameRequest, MediaInfo, MediaKind, MediaSource};
    use rv_time::FrameRate;
    use std::sync::Arc as StdArc;

    fn info() -> MediaInfo {
        MediaInfo {
            name: "test".into(),
            kind: MediaKind::Movie,
            duration: Tick::from_seconds_f64(4.0),
            video: Some(rv_media::VideoStreamInfo {
                width: 16,
                height: 16,
                frame_rate: FrameRate::new(30, 1),
                par: (1, 1),
                codec: "test".into(),
                pixel_format: "rgba8".into(),
                color: rv_color::ColorInfo::SRGB_FULL,
                has_alpha: false,
                bitrate: None,
                hdr: None,
                color_assumed: None,
            }),
            audio_streams: vec![],
            container: "test".into(),
            start_timecode: None,
            file_size: None,
        }
    }

    struct FakeSource(MediaInfo);
    impl MediaSource for FakeSource {
        fn info(&self) -> &MediaInfo {
            &self.0
        }
        fn video_frame(&self, req: FrameRequest) -> rv_media::Result<StdArc<VideoFrame>> {
            Ok(StdArc::new(
                VideoFrame::rgba8(16, 16, vec![0; 16 * 16 * 4]).with_pts(req.time),
            ))
        }
        fn audio(&self, _s: i64, f: usize, sr: u32) -> rv_media::Result<AudioBuffer> {
            Ok(AudioBuffer::silence(sr, 2, f))
        }
    }

    #[test]
    fn player_prerolls_then_plays() {
        let src: SharedSource = StdArc::new(FakeSource(info()));
        let mut p = Player::new(src, 2, 64 << 20);
        p.play(Tick::ZERO, 1.0, false);
        assert_eq!(p.tick(0.0, None), TickOutcome::Preroll);
        // Timeout starts the clock.
        assert_eq!(p.tick(PREROLL_TIMEOUT_S + 0.01, None), TickOutcome::Playing);
        assert!(p.is_playing());
    }

    #[test]
    fn player_stops_at_end() {
        let src: SharedSource = StdArc::new(FakeSource(info()));
        let mut p = Player::new(src, 2, 64 << 20);
        p.play(Tick::from_seconds_f64(3.5), 1.0, false);
        p.preroll_gate_ready();
        assert_eq!(p.tick(0.0, None), TickOutcome::Playing); // gate ready starts the clock at once
        assert_eq!(p.tick(1.0, None), TickOutcome::Stopped); // 3.5s + 1s > 4s duration
        assert!(!p.is_playing());
    }

    #[test]
    fn player_loops_back_to_in_point() {
        let src: SharedSource = StdArc::new(FakeSource(info()));
        let mut p = Player::new(src, 2, 64 << 20);
        p.set_loop(Some(LoopRange {
            in_frame: 0,
            out_frame: 30,
        }));
        p.play(Tick::from_seconds_f64(0.9), 1.0, false);
        p.preroll_gate_ready();
        p.tick(0.0, None);
        p.tick(0.5, None); // past 1s out point
        assert!(p.is_playing(), "loop keeps playing");
        let head = p.clock().anchor_tick.seconds();
        assert!(head < 0.5, "looped back near the in point: {head}");
    }

    // --- audio output integration (a fake device drives the clock) ---

    #[derive(Default)]
    struct FakeAudioState {
        played: u64,
        start_tick: f64,
        start_calls: u32,
        stop_calls: u32,
        fail_start: bool,
        fail_clock: bool,
        started: bool,
        rate: u32,
    }

    struct FakeAudio(StdArc<std::sync::Mutex<FakeAudioState>>);

    impl FakeAudio {
        fn new() -> (Self, StdArc<std::sync::Mutex<FakeAudioState>>) {
            let state = StdArc::new(std::sync::Mutex::new(FakeAudioState {
                rate: 48_000,
                ..Default::default()
            }));
            (Self(state.clone()), state)
        }
    }

    impl ClockSource for FakeAudio {
        fn played_frames(&self) -> Option<u64> {
            let s = self.0.lock().unwrap();
            if s.fail_clock { None } else { Some(s.played) }
        }
        fn sample_rate(&self) -> u32 {
            self.0.lock().unwrap().rate
        }
    }

    impl AudioOutput for FakeAudio {
        fn start_at(&mut self, start_tick: Tick) -> Result<u32, String> {
            let mut s = self.0.lock().unwrap();
            s.start_calls += 1;
            if s.fail_start {
                return Err("simulated: no device".into());
            }
            s.start_tick = start_tick.seconds();
            s.played = 0;
            s.started = true;
            Ok(s.rate)
        }
        fn stop(&mut self) {
            let mut s = self.0.lock().unwrap();
            s.stop_calls += 1;
            s.started = false;
        }
    }

    #[test]
    fn attached_audio_starts_at_preroll_end_and_drives_the_clock() {
        let src: SharedSource = StdArc::new(FakeSource(info()));
        let mut p = Player::new(src, 2, 64 << 20);
        let (audio, state) = FakeAudio::new();
        p.attach_audio(Box::new(audio));
        p.play(Tick::ZERO, 1.0, false);
        p.preroll_gate_ready();
        assert_eq!(p.tick(0.0, None), TickOutcome::Playing);
        {
            let s = state.lock().unwrap();
            assert_eq!(s.start_calls, 1, "device started when preroll ended");
            assert!(s.started);
            assert!((s.start_tick).abs() < 1e-9);
        }
        assert!(p.clock().audio_clock, "the device is the clock");
        // The device reports one second of samples consumed; the playhead follows it.
        state.lock().unwrap().played = 48_000;
        p.tick(0.01, None);
        let head = p.clock().anchor_tick.seconds();
        assert!(
            (head - 1.0).abs() < 1e-6,
            "playhead follows played frames: {head}"
        );
        p.stop();
        assert!(!state.lock().unwrap().started, "stop stopped the device");
    }

    #[test]
    fn audio_start_failure_falls_back_to_wall_time() {
        let src: SharedSource = StdArc::new(FakeSource(info()));
        let mut p = Player::new(src, 2, 64 << 20);
        let (audio, state) = FakeAudio::new();
        state.lock().unwrap().fail_start = true;
        p.attach_audio(Box::new(audio));
        p.play(Tick::ZERO, 1.0, false);
        p.preroll_gate_ready();
        assert_eq!(p.tick(0.0, None), TickOutcome::Playing);
        assert!(!p.clock().audio_clock, "no device clock: wall fallback");
        p.tick(1.0, None);
        let head = p.clock().anchor_tick.seconds();
        assert!(
            (head - 1.0).abs() < 1e-6,
            "wall time drove the playhead: {head}"
        );
    }

    #[test]
    fn seek_while_playing_restarts_the_device_at_the_new_position() {
        let src: SharedSource = StdArc::new(FakeSource(info()));
        let mut p = Player::new(src, 2, 64 << 20);
        let (audio, state) = FakeAudio::new();
        p.attach_audio(Box::new(audio));
        p.play(Tick::ZERO, 1.0, false);
        p.preroll_gate_ready();
        p.tick(0.0, None);
        p.seek(Tick::from_seconds_f64(2.0));
        let s = state.lock().unwrap();
        assert_eq!(s.start_calls, 2, "seek restarted the device");
        assert!(
            (s.start_tick - 2.0).abs() < 1e-6,
            "from the new playhead: {}",
            s.start_tick
        );
        assert!(p.clock().audio_clock);
    }

    #[test]
    fn lost_device_clock_falls_back_and_stops_the_audio() {
        let src: SharedSource = StdArc::new(FakeSource(info()));
        let mut p = Player::new(src, 2, 64 << 20);
        let (audio, state) = FakeAudio::new();
        p.attach_audio(Box::new(audio));
        p.play(Tick::ZERO, 1.0, false);
        p.preroll_gate_ready();
        p.tick(0.0, None);
        assert!(p.clock().audio_clock);
        state.lock().unwrap().fail_clock = true;
        p.tick(0.05, None);
        assert!(!p.clock().audio_clock, "fell back to wall time");
        assert!(
            !state.lock().unwrap().started,
            "device without a clock was stopped"
        );
    }
}
