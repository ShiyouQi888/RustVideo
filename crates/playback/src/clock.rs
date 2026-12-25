//! Playback clock: wall time, an audio-device clock, and graceful degradation.
//!
//! The playhead is driven by the
//! samples an audio device has actually consumed when one is available (video follows audio),
//! and falls back to wall time when there is no device, it loses its clock, or it stalls. The
//! drawn playhead is smoothed between frame boundaries so it glides at the display refresh rate
//! instead of stepping a whole frame at a time.

use rv_time::Tick;

/// How long a device may report no progress before it is considered stalled (seconds).
pub const AUDIO_STALL_S: f64 = 0.5;
/// How long to wait before retrying an audio output that failed to open (seconds).
pub const AUDIO_RETRY_S: f64 = 1.0;

/// A source of the audio clock. Implement this over a real output device (samples actually
/// played) or over a simulated one for tests. `None` from `played_frames` means "no clock".
///
/// Not `Send`: a real device may own a thread-affine stream (cpal's `Stream` is `!Send`).
pub trait ClockSource {
    fn played_frames(&self) -> Option<u64>;
    fn sample_rate(&self) -> u32;
}

/// An audio output that can drive the playback clock. The player starts it when the preroll
/// ends so the device begins at the same playhead the clock anchors to, stops it when playback
/// stops or its clock is lost, and restarts it after a seek while playing.
pub trait AudioOutput: ClockSource {
    /// Start playing from `start_tick`; returns the device sample rate the clock counts at.
    fn start_at(&mut self, start_tick: Tick) -> Result<u32, String>;
    fn stop(&mut self);
    /// Set linear output gain in the range 0.0–1.0. Implementations without gain control may
    /// keep the default no-op behavior.
    fn set_volume(&mut self, _volume: f32) {}
}

/// A clock backed by a fixed sample counter — useful for tests and headless playback where an
/// external clock is advanced by the caller.
pub struct SampleClock {
    pub frames: u64,
    pub sample_rate: u32,
}
impl SampleClock {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            frames: 0,
            sample_rate,
        }
    }
    pub fn advance(&mut self, frames: u64) {
        self.frames += frames;
    }
}
impl ClockSource for SampleClock {
    fn played_frames(&self) -> Option<u64> {
        Some(self.frames)
    }
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }
}

/// The transport clock state. Feed it `advance()` once per UI/tick pass; it owns preroll
/// completion, audio-clock anchoring, retry and the fallback to wall time.
#[derive(Debug, Clone)]
pub struct PlaybackClock {
    pub playing: bool,
    pub speed: f64,
    /// Tick at which the current timing run started.
    pub anchor_tick: Tick,
    /// Wall-clock time at which the current timing run started (seconds).
    pub anchor_time: f64,
    /// Whether the audio device is currently the clock.
    pub audio_clock: bool,
    /// When to retry opening a failed audio output (seconds, absolute).
    pub audio_retry_at: f64,
    /// (last observed played frames, wall time it was observed).
    pub audio_seen: (u64, f64),
    /// Preroll start time; `None` when the clock is running.
    pub preroll: Option<f64>,
    pub preroll_ready: bool,
    /// Smoothed playhead for display: (tick, wall time it was drawn).
    pub smooth_playhead: Option<(Tick, f64)>,
}

impl Default for PlaybackClock {
    fn default() -> Self {
        Self {
            playing: false,
            speed: 1.0,
            anchor_tick: Tick::ZERO,
            anchor_time: 0.0,
            audio_clock: false,
            audio_retry_at: 0.0,
            audio_seen: (0, 0.0),
            preroll: None,
            preroll_ready: false,
            smooth_playhead: None,
        }
    }
}

impl PlaybackClock {
    /// Start playing from `playhead` at `speed`. The clock does not actually start until
    /// [`end_preroll`] is called (once the first frames are ready or the preroll times out).
    pub fn play(&mut self, playhead: Tick, speed: f64) {
        self.playing = true;
        self.speed = speed;
        self.anchor_tick = playhead;
        self.anchor_time = -1.0;
        self.smooth_playhead = None;
        self.preroll = Some(-1.0);
        self.preroll_ready = false;
        self.audio_clock = false;
        self.audio_retry_at = 0.0;
    }

    pub fn stop(&mut self) {
        self.playing = false;
        self.preroll = None;
        self.smooth_playhead = None;
        self.audio_clock = false;
        self.audio_retry_at = 0.0;
    }

    /// Start the clock: anchor it to `now` and mark the audio source as the clock if one is
    /// available. Returns whether audio is now driving the clock.
    pub fn end_preroll(&mut self, now: f64, has_audio: bool) -> bool {
        self.preroll = None;
        self.anchor_time = now;
        self.audio_seen = (0, now);
        self.audio_clock = has_audio;
        self.audio_retry_at = 0.0;
        self.audio_clock
    }

    /// The playhead position for display: the smoothed value while playing, else the plain one.
    pub fn shown_playhead(&self) -> Tick {
        match self.smooth_playhead {
            Some((t, _)) if self.playing => t,
            _ => self.anchor_tick,
        }
    }

    /// The drawn playhead for a clock at `clock`: last drawn + elapsed wall time, plus a tenth
    /// of the error. Never steps back against the direction of play; jumps over a quarter second
    /// are taken at once (loop / seek).
    pub fn smooth(&self, clock: Tick, now: f64) -> Tick {
        let Some((drawn, at)) = self.smooth_playhead else {
            return clock;
        };
        let speed = self.speed;
        let predicted = drawn.seconds() + (now - at).max(0.0) * speed;
        let error = clock.seconds() - predicted;
        if !predicted.is_finite() || error.abs() > 0.25 {
            return clock;
        }
        let next = predicted + error * 0.1;
        let next = if speed >= 0.0 {
            next.max(drawn.seconds())
        } else {
            next.min(drawn.seconds())
        };
        Tick::from_seconds_f64(next)
    }

    /// Advance the playhead. `now` is wall time in seconds, `source` is the optional audio
    /// clock, `rate` is the sequence frame rate (used only by callers for frame snapping).
    ///
    /// Returns the new playhead. Handles audio-clock loss, stalls and retry; the caller owns
    /// loop/stop-at decisions and may overwrite the playhead (e.g. jump on loop).
    pub fn advance(&mut self, now: f64, source: Option<&dyn ClockSource>) -> Tick {
        if !self.playing {
            self.smooth_playhead = None;
            return self.anchor_tick;
        }
        if self.anchor_time < 0.0 {
            self.anchor_time = now;
        }
        // Retry a device that failed to open.
        if !self.audio_clock && self.audio_retry_at > 0.0 && now >= self.audio_retry_at {
            self.audio_retry_at = now + AUDIO_RETRY_S;
            self.anchor_time = now;
            self.audio_seen = (0, now);
            self.audio_clock = source.is_some();
        }
        let mut reading = if self.audio_clock {
            source.and_then(|s| s.played_frames().map(|f| (f, s.sample_rate())))
        } else {
            None
        };
        if self.audio_clock && reading.is_none() {
            // Device error: relinquish the clock immediately and resume from the displayed frame.
            self.anchor_tick = self.shown_playhead();
            self.anchor_time = now;
            self.audio_clock = false;
            self.audio_retry_at = now + AUDIO_RETRY_S;
            reading = None;
        }
        let mut audio_delta = None;
        if let Some((f, sr)) = reading {
            if f != self.audio_seen.0 {
                audio_delta = Some(f.saturating_sub(self.audio_seen.0));
                self.audio_seen = (f, now);
            } else if now - self.audio_seen.1 >= AUDIO_STALL_S {
                // Device stopped consuming samples: continue from the current playhead on the
                // wall clock, without sound. The rolling anchor_tick already includes everything
                // the audio device reported, so only re-anchor the wall time here.
                let _ = sr; // sample rate is not needed once the audio position is in the anchor
                self.anchor_time = now;
                self.audio_clock = false;
                reading = None;
            }
        }
        let elapsed = match reading {
            Some((_, sr)) if self.audio_clock && sr > 0 => {
                audio_delta.unwrap_or(0) as f64 / sr as f64
            }
            _ => now - self.anchor_time,
        };
        let t = self.anchor_tick + Tick::from_seconds_f64(elapsed * self.speed);
        // Rolling anchor: advance the origin to the new playhead and the new wall time so the
        // next pass measures only the elapsed time since this one.
        self.anchor_tick = t;
        self.anchor_time = now;
        self.smooth_playhead = Some((self.smooth(t, now), now));
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(t: Tick) -> f64 {
        t.seconds()
    }

    #[test]
    fn wall_clock_drives_at_speed() {
        let mut c = PlaybackClock::default();
        c.play(Tick::ZERO, 1.0);
        c.end_preroll(0.0, false);
        let t = c.advance(2.0, None);
        assert!((secs(t) - 2.0).abs() < 1e-6, "got {}", secs(t));
    }

    #[test]
    fn reverse_playback_moves_backwards() {
        let mut c = PlaybackClock::default();
        c.play(Tick::from_seconds_f64(10.0), -1.0);
        c.end_preroll(0.0, false);
        let t = c.advance(3.0, None);
        assert!((secs(t) - 7.0).abs() < 1e-6, "got {}", secs(t));
    }

    #[test]
    fn audio_clock_drives_over_wall_time() {
        let mut c = PlaybackClock::default();
        c.play(Tick::ZERO, 1.0);
        c.end_preroll(0.0, true);
        let mut audio = SampleClock::new(48_000);
        audio.advance(48_000); // one second of samples
        let t = c.advance(5.0, Some(&audio)); // wall time says 5s, audio says 1s
        assert!((secs(t) - 1.0).abs() < 1e-6, "audio must win: {}", secs(t));
    }

    #[test]
    fn audio_clock_advances_by_sample_delta_across_ticks() {
        let mut c = PlaybackClock::default();
        c.play(Tick::ZERO, 1.0);
        c.end_preroll(0.0, true);
        let mut audio = SampleClock::new(48_000);

        audio.advance(12_000);
        let first = c.advance(0.25, Some(&audio));
        assert!(
            (secs(first) - 0.25).abs() < 1e-6,
            "first tick: {}",
            secs(first)
        );

        let unchanged = c.advance(0.3, Some(&audio));
        assert_eq!(
            unchanged, first,
            "unchanged audio samples must not advance the clock"
        );

        audio.advance(12_000);
        let second = c.advance(0.5, Some(&audio));
        assert!(
            (secs(second) - 0.5).abs() < 1e-6,
            "second tick: {}",
            secs(second)
        );
    }

    #[test]
    fn losing_audio_falls_back_to_displayed_frame() {
        let mut c = PlaybackClock::default();
        c.play(Tick::ZERO, 1.0);
        c.end_preroll(0.0, true);
        let audio = SampleClock::new(48_000);
        c.advance(1.0, Some(&audio));
        // Device disappears (None) while audio_clock is true.
        let t = c.advance(1.5, None);
        assert!(!c.audio_clock, "relinquished the clock");
        assert_eq!(t, c.anchor_tick, "resumed from the displayed frame");
    }

    #[test]
    fn stalled_audio_degrades_to_wall_clock() {
        let mut c = PlaybackClock::default();
        c.play(Tick::ZERO, 1.0);
        c.end_preroll(0.0, true);
        let mut audio = SampleClock::new(48_000);
        audio.advance(48_000);
        c.advance(0.0, Some(&audio));
        // No new samples for over AUDIO_STALL_S.
        let t = c.advance(0.0 + AUDIO_STALL_S + 0.1, Some(&audio));
        assert!(!c.audio_clock, "stall relinquished the clock");
        assert!(
            (secs(t) - 1.0).abs() < 0.2,
            "kept roughly the audio position: {}",
            secs(t)
        );
    }

    #[test]
    fn smoothed_playhead_never_steps_back() {
        let mut c = PlaybackClock::default();
        c.play(Tick::ZERO, 1.0);
        c.end_preroll(0.0, false);
        let mut last = 0.0;
        for frame in 0..120 {
            let now = frame as f64 / 60.0;
            c.advance(now, None);
            let drawn = secs(c.shown_playhead());
            assert!(
                drawn + 1e-9 >= last,
                "stepped back at {frame}: {last} -> {drawn}"
            );
            last = drawn;
        }
    }

    #[test]
    fn big_jump_is_taken_at_once() {
        let mut c = PlaybackClock::default();
        c.play(Tick::ZERO, 1.0);
        c.end_preroll(0.0, false);
        c.advance(0.0, None);
        c.advance(1.0, None); // smooth state at 1s
        let jumped = c.advance(2.0, None);
        // A >0.25s correction from the smoothed 1s is taken immediately.
        assert!((secs(jumped) - 2.0).abs() < 1e-6, "got {}", secs(jumped));
    }
}
