//! Audio output for RustVideo.
//!
//! - [`play_ahead`]: a mixing thread feeding an SPSC ring buffer, so the device callback never
//!   decodes.
//! - [`cpal_out`]: `CpalOut`, a cpal 0.16 output stream whose played-frames counter is the
//!   playback master clock ([`rv_playback::clock::ClockSource`]).
//! - [`mix`]: `source_mix`, which renders a `MediaSource`'s audio stream to interleaved device
//!   frames, and `MediaAudio`, which wires the ring + device + clock as a player `AudioOutput`.
//!
//! Attach a `MediaAudio` to a `rv_playback::Player` and the playhead follows the sound card;
//! without a device (or on failure) the player degrades to wall time silently.

pub mod cpal_out;
pub mod mix;
pub mod play_ahead;

pub use cpal_out::CpalOut;
pub use mix::{MediaAudio, source_mix};
pub use play_ahead::{AudioStats, BLOCK_FRAMES, LEAD_S, spawn as spawn_ahead};
