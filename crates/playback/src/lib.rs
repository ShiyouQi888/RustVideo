//! Headless playback engine for RustVideo.
//!
//! This crate provides the two pieces of playback logic that are pure scheduling
//! and depend on neither `egui` nor the project model:
//!
//! - [`scheduler`]: a prioritised worker pool that fetches the frame due now first, prefetches
//!   the frames coming next, adapts to slow decoding by dropping evenly, and caches decoded
//!   frames under a byte budget. From `ui-egui/src/frames.rs`.
//! - [`clock`]: an audio-clock-driven playhead with a wall-time fallback and graceful handling
//!   of device loss and stalls. From `ui-egui/src/app/playback.rs`.
//!
//! [`player`] ties them into a [`Player`] you can drive from any renderer, CLI or automation
//! interface. Decoding and pixel production stay in `rv-codecs` / `rv-media`; compositing and
//! display are deliberately left to the caller.

pub mod clock;
pub mod player;
pub mod scheduler;

pub use clock::{
    AUDIO_RETRY_S, AUDIO_STALL_S, AudioOutput, ClockSource, PlaybackClock, SampleClock,
};
pub use player::{LoopRange, Player, TickOutcome};
pub use scheduler::{
    BACKGROUND_PRIO, FrameKey, FrameScheduler, PREROLL_FRAMES, PREROLL_TIMEOUT_S, Stats,
    draft_playback, playback_plan, prefetch_depth,
};
